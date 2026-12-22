#!/usr/bin/env bash
# Install or upgrade the CCTV service. Run scripts/build.sh first.
set -euo pipefail
export PATH=$PATH:/usr/sbin:/sbin
usage() { cat <<'U'
Usage: sudo deploy/systemd/install.sh --data-dir DIR [options]
       sudo deploy/systemd/install.sh --uninstall

  --data-dir DIR   where recordings and snapshots go (required on first install)
  --camera DEV     camera device; found automatically when exactly one is attached
  --listen ADDR    API address:port (default 127.0.0.1:8080)
  --bind ADDR      HAProxy address:port, what users reach (default 127.0.0.1:8000)
  --web-port PORT  Next.js port on 127.0.0.1 (default 3000)
  --public-url URL address users open (default http://localhost:<bind port>)
  --database URL   PostgreSQL URL (default: create role and database "cctv" on the
                   local server, over its Unix socket, without a password)
  --prefix DIR     program location (default /usr/local)
  --config FILE    configuration file (default /etc/cctv/config.toml)
  --models DIR     directory with the ONNX models (default <repo>/models)
  --no-start       install without starting
  --uninstall      remove the service and program; footage, config and key stay

An existing configuration file is kept; its data_dir then applies.
U
}
die() { echo "error: $*" >&2; exit 1; }
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
data_dir= camera= listen=127.0.0.1:8080 prefix=/usr/local config=/etc/cctv/config.toml
models=$root/models web_port=3000 bind=127.0.0.1:8000 public_url= database= start=1 uninstall=0
while [ $# -gt 0 ]; do
  case $1 in
    --data-dir|--camera|--listen|--bind|--database|--web-port|--public-url|--prefix|--config|--models)
      [ $# -ge 2 ] || die "$1 needs a value"
      v=${1#--}; printf -v "${v//-/_}" %s "$2"; shift 2 ;;
    --no-start) start=0; shift ;;
    --uninstall) uninstall=1; shift ;;
    -h|--help) usage; exit 0 ;;
    *) usage >&2; die "unknown option $1" ;;
  esac
done
[ "$EUID" -eq 0 ] || die "run with sudo"
command -v systemctl >/dev/null || die "systemd is required"
unit=/etc/systemd/system/cctv.service
web_unit=/etc/systemd/system/cctv-web.service
proxy_unit=/etc/systemd/system/cctv-haproxy.service

if [ "$uninstall" = 1 ]; then
  systemctl disable --now cctv-haproxy.service cctv-web.service cctv.service 2>/dev/null || true
  rm -f "$unit" "$web_unit" "$proxy_unit" "$prefix/bin/cctv-server"
  rm -rf "$prefix/share/cctv"
  systemctl daemon-reload
  echo "Removed. Left in place: $config, /var/lib/cctv (encryption key), the PostgreSQL database, and the footage directory."
  exit 0
fi

# These end up in TOML, sed and a unit file, so keep them plain.
plain() { [[ $2 =~ ^/[A-Za-z0-9._/:+@-]+$ && $2 != *..* ]] || die "$1 must be an absolute path without spaces or special characters: $2"; }
bin=$root/target/release/cctv-server
[ -x "$bin" ] || die "$bin not found; run scripts/build.sh first"
[ -f "$root/web/.next/standalone/server.js" ] && [ -d "$root/web/.next/standalone/.next/static" ] || die "web build not found; run scripts/build.sh first"
ls "$models"/*.onnx >/dev/null 2>&1 || die "no models in $models; run scripts/build.sh first"
command -v ffmpeg >/dev/null || die "ffmpeg is not installed (apt install ffmpeg mesa-va-drivers)"
node=$(command -v node) || die "node is not installed"
[[ $web_port =~ ^[0-9]+$ ]] || die "--web-port must be a number"
haproxy=$(command -v haproxy) || die "HAProxy is not installed (apt install haproxy)"
[[ $bind =~ ^[][0-9a-fA-F.:]+:[0-9]+$ ]] || die "--bind must be address:port"
public_url=${public_url:-http://localhost:${bind##*:}}
[[ $public_url =~ ^https?://[A-Za-z0-9.-]+(:[0-9]+)?$ ]] || die "--public-url must look like https://host.name"
secure_cookie=false; [[ $public_url != https://* ]] || secure_cookie=true
plain --prefix "$prefix"; plain --config "$config"

if [ -e "$config" ]; then
  existing=$(sed -nE 's/^[[:space:]]*data_dir[[:space:]]*=[[:space:]]*"([^"]+)".*/\1/p' "$config" | head -1)
  [ -n "$existing" ] || die "cannot read data_dir from $config"
  [ -z "$data_dir" ] || [ "$data_dir" = "$existing" ] || die "$config already uses $existing; edit it to move the footage"
  data_dir=$existing
fi
[ -n "$data_dir" ] || { usage >&2; die "--data-dir is required"; }
plain --data-dir "$data_dir"
data_dir=$(realpath -m "$data_dir")
case $data_dir in
  /|/bin|/boot|/dev|/etc|/home|/lib|/media|/mnt|/opt|/proc|/root|/run|/sbin|/srv|/sys|/tmp|/usr|/var|/etc/*|/usr/*|/proc/*|/sys/*|/dev/*|/boot/*|/run/*)
    die "refusing to use $data_dir for footage; choose a dedicated directory" ;;
esac

getent group cctv >/dev/null || groupadd --system cctv
id cctv >/dev/null 2>&1 || useradd --system --gid cctv --no-create-home --home-dir /var/lib/cctv --shell /usr/sbin/nologin cctv
for g in video render; do getent group "$g" >/dev/null || groupadd --system "$g"; done

# Only the directory itself changes owner, never what is already in it.
install -d -o cctv -g cctv -m 0750 "$data_dir"
runuser -u cctv -- test -w "$data_dir" || die "user cctv cannot reach $data_dir; check the parent directories' permissions"
install -d -o cctv -g cctv -m 0700 /var/lib/cctv

if [ ! -e "$config" ]; then
  if [ -z "$database" ]; then
    command -v psql >/dev/null || die "PostgreSQL is not installed (apt install postgresql), or give --database"
    pg() { runuser -u postgres -- psql -XtAq -v ON_ERROR_STOP=1 "$@"; }
    systemctl start postgresql
    [ "$(pg -c "select 1 from pg_roles where rolname='cctv'")" = 1 ] || pg -c "create role cctv login"
    [ "$(pg -c "select 1 from pg_database where datname='cctv'")" = 1 ] || pg -c "create database cctv owner cctv"
    database="postgresql:///cctv?host=/var/run/postgresql"
  fi
  [[ $database =~ ^postgres(ql)?://[^[:space:]\"\|\\]+$ ]] || die "--database must be a PostgreSQL URL"
  database_sed=${database//&/\\&}
  if [ -z "$camera" ]; then
    shopt -s nullglob
    cams=(/dev/v4l/by-id/*-video-index0)
    [ ${#cams[@]} -eq 1 ] || { printf '  %s\n' "${cams[@]}" >&2; die "found ${#cams[@]} cameras; pick one with --camera"; }
    camera=${cams[0]}
  fi
  plain --camera "$camera"
  [ -c "$camera" ] || die "$camera is not a camera device"
  [[ $listen =~ ^[][0-9a-fA-F.:]+:[0-9]+$ ]] || die "--listen must be address:port"
  install -d -m 0755 "$(dirname "$config")"
  tmp=$(mktemp)
  sed -E \
    -e "s|^data_dir = .*|data_dir = \"$data_dir\"|" \
    -e "s|^url = .*|url = \"$database_sed\"|" \
    -e "s|^key_file = .*|key_file = \"/var/lib/cctv/face.key\"|" \
    -e "s|^dir = .*|dir = \"$prefix/share/cctv/models\"|" \
    -e "s|^listen = .*|listen = \"$listen\"|" \
    -e "s|^public_url = .*|public_url = \"$public_url\"|" \
    -e "s|^secure_cookie = [a-z]+|secure_cookie = $secure_cookie|" \
    -e "s|^device = .*|device = \"$camera\"|" \
    "$root/deploy/config.example.toml" > "$tmp"
  install -o root -g cctv -m 0640 "$tmp" "$config"; rm -f "$tmp"
fi

systemctl stop cctv-haproxy.service cctv-web.service cctv.service 2>/dev/null || true
install -D -m 0755 "$bin" "$prefix/bin/cctv-server"
rm -rf "$prefix/share/cctv/web"
install -d "$prefix/share/cctv/web" "$prefix/share/cctv/models"
cp -r "$root/web/.next/standalone/." "$prefix/share/cctv/web/"
install -m 0644 "$models"/*.onnx "$prefix/share/cctv/models/"
chmod -R u=rwX,go=rX "$prefix/share/cctv"

protect_home=yes
case $data_dir in /home/*|/root/*) protect_home=no ;; esac
sed -e "s|@DATA_DIR@|$data_dir|g" -e "s|@PREFIX@|$prefix|g" -e "s|@CONFIG@|$config|g" \
    -e "s|@PROTECT_HOME@|$protect_home|g" "$root/deploy/systemd/cctv.service.in" > "$unit"
api=$(sed -nE 's/^listen[[:space:]]*=[[:space:]]*"([^"]+)".*/\1/p' "$config" | head -1)
api=${api:-127.0.0.1:8080}; api=${api/#0.0.0.0:/127.0.0.1:}
sed -e "s|@PREFIX@|$prefix|g" -e "s|@NODE@|$node|g" -e "s|@WEB_PORT@|$web_port|g" \
    "$root/deploy/systemd/cctv-web.service.in" > "$web_unit"
install -m 0644 "$root/deploy/haproxy.cfg" "$prefix/share/cctv/haproxy.cfg"
sed -e "s|@PREFIX@|$prefix|g" -e "s|@HAPROXY@|$haproxy|g" -e "s|@WEB_PORT@|$web_port|g" -e "s|@API@|$api|g" -e "s|@BIND@|$bind|g" \
    "$root/deploy/systemd/cctv-haproxy.service.in" > "$proxy_unit"
chmod 0644 "$unit" "$web_unit" "$proxy_unit"
systemctl daemon-reload
runuser -u cctv -- "$prefix/bin/cctv-server" --config "$config" --check-config

if [ "$start" = 1 ]; then
  systemctl enable cctv.service cctv-web.service cctv-haproxy.service
  systemctl restart cctv.service cctv-web.service cctv-haproxy.service
  systemctl --no-pager --lines=0 status cctv.service cctv-web.service cctv-haproxy.service || true
fi
cat <<M

Installed.
  open     $public_url
  config   $config
  footage  $data_dir
  key      /var/lib/cctv/face.key   (back it up; without it registered faces are unreadable)
  logs     journalctl -u cctv -f    (the first-run setup token is printed here)
M
