#!/usr/bin/env bash
# 构建 ActForce 桌面应用：Tauri 壳（app/）+ actforce 服务 + 前端产物 + 随包二进制。
#
# 产物（按平台）：
#   Linux   deb / AppImage
#   macOS   .app / dmg
#   Windows NSIS 安装包 / MSI
#
# 常用环境变量：
#   SKIP_UI_BUILD=1     复用已有的 web/dist
#   SKIP_SERVER_BUILD=1 复用已有的 target/<profile>/actforce
#   PROFILE=release     服务端构建 profile（默认 release）
#   DIST_DIR=...        产物输出目录（默认 dist/desktop）
#   TAURI_BUNDLES=deb   只构建部分安装包
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
VERSION="$("$ROOT/scripts/check-desktop-version.sh")"
PROFILE="${PROFILE:-release}"
DIST_DIR="${DIST_DIR:-$ROOT/dist/desktop}"
STAGE_DIR="$ROOT/app/.bundle-stage"
INJECT_CONFIG="$ROOT/app/.bundle-resources.json"

cleanup() {
    rm -rf "$STAGE_DIR" "$INJECT_CONFIG"
}
trap cleanup EXIT

for command in cargo node pnpm; do
    if ! command -v "$command" >/dev/null 2>&1; then
        echo "缺少命令: $command" >&2
        exit 1
    fi
done
if ! cargo tauri --version >/dev/null 2>&1; then
    echo "缺少 tauri-cli；请执行: cargo install tauri-cli --locked" >&2
    exit 1
fi

# ---------------------------------------------------------------- 前端产物
if [[ "${SKIP_UI_BUILD:-0}" != "1" ]]; then
    if [[ ! -d "$ROOT/web/node_modules" ]]; then
        (cd "$ROOT/web" && pnpm install --frozen-lockfile)
    fi
    (cd "$ROOT/web" && pnpm build)
fi
[[ -f "$ROOT/web/dist/index.html" ]] || {
    echo "缺少 web/dist/index.html；先在 web/ 执行 pnpm build" >&2
    exit 1
}

# ---------------------------------------------------------------- 服务端
target_dir() {
    (cd "$ROOT" && cargo metadata --no-deps --format-version 1 |
        node -e 'let s="";process.stdin.on("data",d=>s+=d).on("end",()=>console.log(JSON.parse(s).target_directory))')
}
TARGET_DIR="$(target_dir)"
BIN_SUFFIX=""
[[ "${OS:-$(uname -s)}" == *"Windows"* || "${OS:-}" == "Windows_NT" ]] && BIN_SUFFIX=".exe"

# 随包的二进制。服务端和自己的 agent 工具都按名字从 PATH 调用，桌面壳把
# <resources>/bin 前置到 PATH，所以这里改了名字/增删，壳那边不用动。
#   actforce     服务端
#   agent-doc    文档抽取/转换（也是 agent 的工具）
#   aupage       AuPage 导出（服务端 which("aupage")）
#   tansearch    全文索引/检索（服务端 which("tansearch")）
#   agent-image  图片/PDF/OFD 转换（agent 工具）
#   agent-gui    桌面自动化（agent 工具）
BUNDLED_BINS=(actforce agent-doc aupage tansearch agent-image agent-gui)

if [[ "${SKIP_SERVER_BUILD:-0}" != "1" ]]; then
    for pkg in "${BUNDLED_BINS[@]}"; do
        if ! (cd "$ROOT" && cargo build --profile "$PROFILE" -p "$pkg"); then
            echo "警告：$pkg 构建失败，桌面端对应功能不可用" >&2
        fi
    done
fi

# ---------------------------------------------------------------- 暂存随包资源
mkdir -p "$STAGE_DIR/bin"
# 用字符串而不是数组拼缺失列表：macOS 自带 bash 3.2 在 set -u 下展开空数组会报错。
# fodelta (optional, per-turn checkpoints): use FODELTA_BIN, the sibling
# fodelta repo release build, or pi-star's bundled binary when available.
FODELTA_SOURCE="${FODELTA_BIN:-}"
if [[ -z "$FODELTA_SOURCE" ]]; then
    for candidate in \
        "$ROOT/../fodelta/target/release/fodelta$BIN_SUFFIX" \
        "$ROOT/../fodelta/target/debug/fodelta$BIN_SUFFIX" \
        "$ROOT/../pi-star/pi-star/app/pi-runtime/bin/fodelta$BIN_SUFFIX"; do
        if [[ -f "$candidate" ]]; then FODELTA_SOURCE="$candidate"; break; fi
    done
fi
if [[ -n "$FODELTA_SOURCE" && -f "$FODELTA_SOURCE" ]]; then
    cp -f "$FODELTA_SOURCE" "$STAGE_DIR/bin/fodelta$BIN_SUFFIX"
else
    echo "警告：未找到 fodelta 二进制，安装包将不含每轮 checkpoint 能力" >&2
fi
missing=""
for name in "${BUNDLED_BINS[@]}"; do
    source_bin="$TARGET_DIR/$PROFILE/$name$BIN_SUFFIX"
    if [[ -f "$source_bin" ]]; then
        cp -f "$source_bin" "$STAGE_DIR/bin/"
    else
        missing="$missing $name"
    fi
done
if [[ " $missing " == *" actforce "* ]]; then
    echo "缺少服务端二进制：$TARGET_DIR/$PROFILE/actforce$BIN_SUFFIX" >&2
    exit 1
fi
if [[ -n "$missing" ]]; then
    echo "警告：以下二进制没有产出，安装包将缺少对应功能：${missing# }" >&2
fi

node -e '
const fs = require("fs")
const [stage, webDist, out] = process.argv.slice(1)
fs.cpSync(webDist, `${stage}/web`, { recursive: true })
fs.writeFileSync(
  out,
  JSON.stringify({ bundle: { resources: { [`${stage}/bin`]: "bin", [`${stage}/web`]: "web" } } }, null, 2),
)
' "$STAGE_DIR" "$ROOT/web/dist" "$INJECT_CONFIG"

# ---------------------------------------------------------------- 打包
# macOS + 签名身份时由 notarize-mac.sh 负责 dmg（Tauri 的 dmg 不含签名后的 app）。
SIGN_MAC=0
case "$(uname -s)" in
    Linux*) DEFAULT_BUNDLES="deb,appimage" ;;
    Darwin*)
        if [[ -n "${MAC_SIGN_IDENTITY:-}" ]]; then
            DEFAULT_BUNDLES="app"
            SIGN_MAC=1
            for command in codesign xcrun spctl security; do
                command -v "$command" >/dev/null 2>&1 || {
                    echo "缺少 macOS 签名/公证工具: $command" >&2
                    exit 1
                }
            done
        else
            DEFAULT_BUNDLES="app,dmg"
        fi
        ;;
    *) DEFAULT_BUNDLES="nsis,msi" ;;
esac
BUNDLES="${TAURI_BUNDLES:-$DEFAULT_BUNDLES}"

(cd "$ROOT/app" && cargo tauri build --config "$INJECT_CONFIG" --bundles "$BUNDLES")

mkdir -p "$DIST_DIR"
if (( SIGN_MAC )); then
    # 签名内层 Mach-O、公证 .app、钉票、重建并公证 dmg；产物直接落到 DIST_DIR。
    "$ROOT/scripts/notarize-mac.sh"
fi

find "$ROOT/app/target/$PROFILE/bundle" -maxdepth 2 -type f \
    \( -name '*.deb' -o -name '*.AppImage' -o -name '*.dmg' -o -name '*.exe' -o -name '*.msi' \) \
    -exec cp -f {} "$DIST_DIR/" \;

# Tauri 的产物名来自 productName（ActForce_0.1.0_amd64.deb）；下载页统一用 actforce-desktop。
for file in "$DIST_DIR"/*; do
    base="$(basename "$file")"
    case "$base" in
        ActForce_*) mv -f "$file" "$DIST_DIR/actforce-desktop_${base#ActForce_}" ;;
    esac
done

echo
echo "ActForce 桌面应用 $VERSION 构建完成，产物在：$DIST_DIR"
ls -1 "$DIST_DIR"
