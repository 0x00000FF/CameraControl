#!/usr/bin/env bash
# Build everything install.sh needs. Run as a normal user, not root.
set -euo pipefail
cd "$(dirname "$0")/.."
[ "$EUID" -ne 0 ] || { echo "Run the build as a normal user; only install.sh needs root." >&2; exit 1; }
for c in cargo npm cmake clang curl; do
  command -v "$c" >/dev/null || { echo "missing build tool: $c" >&2; exit 1; }
done
cargo build --release --locked -p cctv-server
(cd web && npm ci && npm run build
  # Next leaves static files out of the standalone server.
  rm -rf .next/standalone/.next/static .next/standalone/public
  cp -r .next/static .next/standalone/.next/static
  if [ -d public ]; then cp -r public .next/standalone/public; fi)
scripts/fetch-models.sh "${MODELS_DIR:-$PWD/models}"
echo "Built. Next: sudo deploy/systemd/install.sh --data-dir <directory for footage>"
