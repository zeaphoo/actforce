#!/usr/bin/env bash
# Vendor the QuickPI agent engine from pi-star into ActForce.
#
# Usage:
#   scripts/vendor-quickpi.sh [PATH_TO_PI_STAR]
#
# PATH_TO_PI_STAR defaults to $PI_STAR_SRC or ../pi-star/pi-star.
#
# The engine crates (pi-star-ai, pi-star-agent, pi-star-tools, pi-star-harness)
# are copied verbatim and then renamed to quickpi-*. Only package names, crate
# idents and dependency pins are rewritten; behaviour is not touched.
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
UPSTREAM="${1:-${PI_STAR_SRC:-$REPO_ROOT/../pi-star/pi-star}}"
CRATES_DIR="$REPO_ROOT/crates"

if [[ ! -f "$UPSTREAM/Cargo.toml" ]]; then
  echo "error: pi-star checkout not found at $UPSTREAM" >&2
  echo "usage: $0 /path/to/pi-star" >&2
  exit 1
fi

if [[ -d "$UPSTREAM/.git" ]]; then
  UPSTREAM_COMMIT="$(git -C "$UPSTREAM" rev-parse --short HEAD)"
else
  UPSTREAM_COMMIT="unknown"
fi

copy_crate() {
  local src="$1" dst="$2"
  rm -rf "$CRATES_DIR/$dst"
  mkdir -p "$CRATES_DIR/$dst"
  cp -a "$UPSTREAM/crates/$src/Cargo.toml" "$CRATES_DIR/$dst/Cargo.toml"
  cp -a "$UPSTREAM/crates/$src/src" "$CRATES_DIR/$dst/src"
}

copy_crate pi-star-ai      quickpi-ai
copy_crate pi-star-agent   quickpi-agent
copy_crate pi-star-tools   quickpi-tools
copy_crate pi-star-harness quickpi-harness

# 1. package names
sed -i \
  -e 's/pi-star-ai/quickpi-ai/g' \
  -e 's/pi-star-agent/quickpi-agent/g' \
  -e 's/pi-star-tools/quickpi-tools/g' \
  -e 's/pi-star-harness/quickpi-harness/g' \
  "$CRATES_DIR"/quickpi-*/Cargo.toml

# 2. crate identifiers
grep -rl 'pi_star_' "$CRATES_DIR"/quickpi-*/src \
  | xargs -r sed -i \
      -e 's/pi_star_ai/quickpi_ai/g' \
      -e 's/pi_star_agent/quickpi_agent/g' \
      -e 's/pi_star_tools/quickpi_tools/g' \
      -e 's/pi_star_harness/quickpi_harness/g'

# 3. dependency pins that differ from the upstream workspace
python3 - "$CRATES_DIR" <<'PY'
import pathlib, sys
crates = pathlib.Path(sys.argv[1])
for manifest in crates.glob("quickpi-*/Cargo.toml"):
    text = manifest.read_text()
    text = text.replace("license.workspace = true", 'license = "MIT OR Apache-2.0"')
    text = text.replace("thiserror = { workspace = true }", 'thiserror = "2"')
    text = text.replace(
        "tokio = { workspace = true }",
        'tokio = { workspace = true, features = ["full"] }',
    )
    if manifest.parent.name == "quickpi-ai":
        text = text.replace(
            "reqwest = { workspace = true, optional = true }",
            'reqwest = { workspace = true, features = ["stream"], optional = true }',
        )
    manifest.write_text(text)
PY

echo "vendored quickpi-{ai,agent,tools,harness} from pi-star @ ${UPSTREAM_COMMIT}"
echo "remember to update crates/quickpi/NOTICE if the commit changed"
