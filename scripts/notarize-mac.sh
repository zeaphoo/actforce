#!/usr/bin/env bash
# 对 Tauri 构建出的 ActForce.app 做代码签名、Apple 公证与钉票，并生成已公证的 DMG。
#
# 只在 CI（macOS runner）里由 scripts/package-desktop.sh 调用；本地没有证书时
# package-desktop.sh 会直接产出未签名的 dmg。
#
# 需要的环境变量：
#   MAC_SIGN_IDENTITY             Developer ID Application 身份（证书需已在 keychain）
#   MAC_NOTARY_API_KEY_ID         App Store Connect API key id
#   MAC_NOTARY_API_ISSUER_ID      App Store Connect issuer id
#   MAC_NOTARY_API_KEY_P8_BASE64  .p8 私钥（base64）或 MAC_NOTARY_API_KEY_P8=已解码路径
#
# 产物：$DIST_DIR/actforce-desktop_<version>_<arch>.dmg
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
VERSION="$("$ROOT/scripts/check-desktop-version.sh")"
DIST_DIR="${DIST_DIR:-$ROOT/dist/desktop}"
APP_NAME="ActForce"
APP="$ROOT/app/target/release/bundle/macos/$APP_NAME.app"
TIMEOUT="${NOTARY_TIMEOUT:-30m}"
STAPLER_RETRIES="${STAPLER_RETRIES:-4}"
STAPLER_RETRY_DELAY="${STAPLER_RETRY_DELAY:-20}"
DMG_CREATE_ATTEMPTS="${DMG_CREATE_ATTEMPTS:-5}"
DMG_CREATE_DELAY="${DMG_CREATE_DELAY:-5}"

fail() { echo "$*" >&2; exit 1; }

[[ "$(uname -s)" == "Darwin" ]] || fail "notarize-mac.sh 仅支持 macOS"
for command in xcrun ditto hdiutil spctl codesign plutil security file base64; do
    command -v "$command" >/dev/null 2>&1 || fail "缺少命令: $command"
done
[[ -d "$APP" ]] || fail "缺少 .app：$APP（先执行 cargo tauri build --bundles app）"

case "$(uname -m)" in
    arm64) MAC_ARCH=aarch64 ;;
    x86_64) MAC_ARCH=x64 ;;
    *) fail "不支持的 macOS 架构: $(uname -m)" ;;
esac

# ---------------------------------------------------------------- 签名
identity="${MAC_SIGN_IDENTITY:-}"
if [[ -z "$identity" ]]; then
    # 没有显式身份时退而求其次：keychain 里恰好只有一个 Developer ID Application。
    candidates="$(security find-identity -v -p codesigning 2>/dev/null |
        sed -n 's/.*"\(Developer ID Application[^"]*\)".*/\1/p')"
    if [[ "$(printf '%s\n' "$candidates" | grep -c .)" -eq 1 ]]; then
        identity="$candidates"
    fi
fi
[[ -n "$identity" ]] || fail "未找到 Developer ID Application 签名身份（设置 MAC_SIGN_IDENTITY 或导入证书）"
security find-identity -v -p codesigning 2>/dev/null | grep -qF "\"$identity\"" ||
    fail "keychain 里没有签名身份：$identity"
echo "签名身份：$identity"

main_exec="$(plutil -extract CFBundleExecutable raw -o - "$APP/Contents/Info.plist")"
signed=0
while IFS= read -r -d '' candidate; do
    [[ "$candidate" == "$APP/Contents/MacOS/$main_exec" ]] && continue
    if file -b "$candidate" 2>/dev/null | grep -q 'Mach-O'; then
        codesign --force --options runtime --timestamp -s "$identity" "$candidate" </dev/null
        signed=$((signed + 1))
    fi
done < <(find "$APP/Contents" -type f -print0)
echo "内层签名完成：$signed 个 Mach-O"

codesign --force --options runtime --timestamp -s "$identity" "$APP" </dev/null
codesign --verify --deep --strict "$APP"
info="$(codesign -dv --verbose=2 "$APP" 2>&1)"
grep -q 'Authority=Developer ID Application' <<<"$info" || { echo "$info" >&2; fail "签名不是 Developer ID Application"; }
grep -q 'flags=.*runtime' <<<"$info" || fail "缺少 hardened runtime"
echo "签名校验通过"

# ---------------------------------------------------------------- 公证凭据
missing=()
[[ -n "${MAC_NOTARY_API_KEY_ID:-}" ]] || missing+=("MAC_NOTARY_API_KEY_ID")
[[ -n "${MAC_NOTARY_API_ISSUER_ID:-}" ]] || missing+=("MAC_NOTARY_API_ISSUER_ID")
if [[ -z "${MAC_NOTARY_API_KEY_P8:-}" && -z "${MAC_NOTARY_API_KEY_P8_BASE64:-}" ]]; then
    missing+=("MAC_NOTARY_API_KEY_P8_BASE64")
fi
(( ${#missing[@]} == 0 )) || fail "缺少公证凭据：${missing[*]}"

WORK="$(mktemp -d "${TMPDIR:-/tmp}/actforce-notarize.XXXXXX")"
MOUNT="$WORK/mnt"
cleanup() {
    hdiutil detach "$MOUNT" >/dev/null 2>&1 || true
    rmdir "$MOUNT" 2>/dev/null || true
    rm -rf "$WORK"
}
trap cleanup EXIT
mkdir -p "$MOUNT"

KEY_FILE="${MAC_NOTARY_API_KEY_P8:-}"
if [[ -z "$KEY_FILE" ]]; then
    KEY_FILE="$WORK/notary-key.p8"
    (umask 077; printf '%s' "$MAC_NOTARY_API_KEY_P8_BASE64" | base64 -D > "$KEY_FILE")
fi
[[ -s "$KEY_FILE" ]] || fail "公证密钥不存在或为空：$KEY_FILE"
grep -q 'BEGIN PRIVATE KEY' "$KEY_FILE" || fail "公证密钥不是 .p8 PEM"

notary_args=(--key "$KEY_FILE" --key-id "$MAC_NOTARY_API_KEY_ID" --issuer "$MAC_NOTARY_API_ISSUER_ID")

# stapler 要访问 Apple CloudKit 取票；公证已通过但网络上偶发 Error 65/68 很常见。
stapler_retryable() {
    local rc="$1" output="$2"
    [[ "$rc" -eq 65 || "$rc" -eq 68 ]] && return 0
    grep -qiE 'NSURLError|connection (was )?lost|-1005|timed out|network|CloudKit' <<<"$output"
}

stapler_retry() {
    local action="$1" target="$2" attempt=1 rc=0 output=""
    while (( attempt <= STAPLER_RETRIES )); do
        rc=0
        output="$(xcrun stapler "$action" "$target" 2>&1)" || rc=$?
        if (( rc == 0 )); then
            [[ -z "$output" ]] || printf '%s\n' "$output"
            return 0
        fi
        printf 'stapler %s 失败（第 %d/%d 次，rc=%d）：%s\n' \
            "$action" "$attempt" "$STAPLER_RETRIES" "$rc" "$output" >&2
        if ! stapler_retryable "$rc" "$output" || (( attempt == STAPLER_RETRIES )); then
            return "$rc"
        fi
        printf 'CloudKit/网络瞬时错误，%s 秒后重试…\n' "$STAPLER_RETRY_DELAY" >&2
        sleep "$STAPLER_RETRY_DELAY"
        attempt=$((attempt + 1))
    done
    return "$rc"
}

notarize() {
    local artifact="$1" label="$2"
    echo "提交公证：$label"
    xcrun notarytool submit "$artifact" "${notary_args[@]}" --wait --timeout "$TIMEOUT" ||
        fail "公证失败或超时：$label"
    echo "公证通过：$label"
}

ZIP="$WORK/$APP_NAME.zip"
ditto -c -k --keepParent "$APP" "$ZIP"
notarize "$ZIP" "app zip"
stapler_retry staple "$APP"
stapler_retry validate "$APP"

# .app 钉票后重建 DMG：dmg 有独立校验和，必须单独公证并钉票。
mkdir -p "$DIST_DIR"
STAGE="$WORK/dmg"
mkdir -p "$STAGE"
ditto "$APP" "$STAGE/$APP_NAME.app"
ln -s /Applications "$STAGE/Applications"
DMG="$DIST_DIR/actforce-desktop_${VERSION}_${MAC_ARCH}.dmg"

# hdiutil 在忙碌的 CI runner 上会因为 Spotlight 索引而报 "Resource busy"；
# -nospotlight 提前避开，失败则换个干净路径重试。
dmg_flags=()
if hdiutil create 2>&1 | grep -q -- "-nospotlight"; then
    dmg_flags+=("-nospotlight")
fi
detach_volumes() {
    local volume
    for volume in "/Volumes/ActForce" "/Volumes/ActForce 1" "/Volumes/ActForce 2"; do
        [[ -d "$volume" ]] && hdiutil detach "$volume" -force >/dev/null 2>&1 || true
    done
}
temporary="$(dirname "$DMG")/.$(basename "$DMG").partial.dmg"
created=0
for ((attempt = 1; attempt <= DMG_CREATE_ATTEMPTS; attempt++)); do
    detach_volumes
    rm -f "$temporary"
    if hdiutil create -volname "ActForce" -srcfolder "$STAGE" -ov \
        ${dmg_flags[@]+"${dmg_flags[@]}"} -format UDZO "$temporary" >/dev/null; then
        mv -f "$temporary" "$DMG"
        created=1
        break
    fi
    echo "WARN: hdiutil create 第 $attempt/$DMG_CREATE_ATTEMPTS 次失败，${DMG_CREATE_DELAY}s 后重试" >&2
    sleep "$DMG_CREATE_DELAY"
done
if (( created == 0 )); then
    rm -f "$temporary"
    detach_volumes
    fail "hdiutil 连续 ${DMG_CREATE_ATTEMPTS} 次未能生成 DMG"
fi

notarize "$DMG" "dmg"
stapler_retry staple "$DMG"
stapler_retry validate "$DMG"

# 最终用 Gatekeeper 验收：未公证的应用在这里会被拒绝。
hdiutil attach -nobrowse -readonly -mountpoint "$MOUNT" "$DMG" >/dev/null
codesign --verify --deep --strict "$MOUNT/$APP_NAME.app"
stapler_retry validate "$MOUNT/$APP_NAME.app"
output="$(spctl -a -vv "$MOUNT/$APP_NAME.app" 2>&1 || true)"
grep -q 'accepted' <<<"$output" && grep -q 'Notarized Developer ID' <<<"$output" || {
    echo "$output" >&2
    fail "spctl 验收失败"
}
hdiutil detach "$MOUNT" >/dev/null
rmdir "$MOUNT" 2>/dev/null || true
trap - EXIT
rm -rf "$WORK"

echo "公证与验收完成："
echo "  $APP"
echo "  $DMG"
