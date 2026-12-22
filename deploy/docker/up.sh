#!/usr/bin/env bash
# Build and start everything as the calling user.
set -euo pipefail
cd "$(dirname "$0")"
gid() { getent group "$1" | cut -d: -f3 | grep . || { echo "group $1 not found" >&2; exit 1; }; }
export CCTV_UID=$(id -u) CCTV_GID=$(id -g)
VIDEO_GID=$(gid video); RENDER_GID=$(gid render)
HOST_TZ=$(realpath /etc/localtime 2>/dev/null | sed -n 's|.*/zoneinfo/||p'); HOST_TZ=${HOST_TZ:-UTC}
export VIDEO_GID RENDER_GID HOST_TZ
[ "$CCTV_UID" -ne 0 ] || { echo "run as a normal user in the docker group" >&2; exit 1; }
if [ $# -eq 0 ]; then set -- up -d --build; fi
exec docker compose "$@"
