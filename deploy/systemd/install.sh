#!/usr/bin/env bash
# Install or upgrade the CCTV service. Run scripts/build.sh first.
set -euo pipefail
export PATH=$PATH:/usr/sbin:/sbin
usage() { cat <<'U'
Usage: sudo deploy/systemd/install.sh [options]
       sudo deploy/systemd/install.sh --uninstall

  --storage DIR    directory prepared for footage and owned by the service; repeatable.
                   The admin screen then offers it. Without this, only directories
                   under /srv, /mnt and /media that user cctv can write are usable.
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

Camera, storage directory and video format are chosen in the admin screen.
An existing configuration file is kept.
U
}
die() { echo "error: $*" >&2; exit 1; }
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
storage=() listen=127.0.0.1:8080 prefix=/usr/local config=/etc/cctv/config.toml
models=$root/models web_port=3000 bind=127.0.0.1:8000 public_url= database= start=1 uninstall=0
while [ $# -gt 0 ]; do
  case $1 in
    --listen|--bind|--database|--web-port|--public-url|--prefix|--config|--models)
      [ $# -ge 2 ] || die "$1 needs a value"
      v=${1#--}; printf -v "${v//-/_}" %s "$2"; shift 2 ;;
    --storage) [ $# -ge 2 ] || die "$1 needs a value"; storage+=("$2"); shift 2 ;;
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

roots=(/srv /mnt /media)
for d in "${storage[@]}"; do
  plain --storage "$d"
  d=$(realpath -m "$d")
  case $d in
    /|/bin|/boot|/dev|/etc|/home|/lib|/media|/mnt|/opt|/proc|/root|/run|/sbin|/srv|/sys|/tmp|/usr|/var|/etc/*|/usr/*|/proc/*|/sys/*|/dev/*|/boot/*|/run/*|/home/*|/root/*|/tmp/*)
      die "refusing to use $d for footage; choose a dedicated directory" ;;
    /srv/*|/mnt/*|/media/*) ;;
    *) roots+=("$d") ;;
  esac
done

getent group cctv >/dev/null || groupadd --system cctv
id cctv >/dev/null 2>&1 || useradd --system --gid cctv --no-create-home --home-dir /var/lib/cctv --shell /usr/sbin/nologin cctv
for g in video render; do getent group "$g" >/dev/null || groupadd --system "$g"; done

# Only the directory itself changes owner, never what is already in it.
for d in "${storage[@]}"; do
  install -d -o cctv -g cctv -m 0750 "$d"
  runuser -u cctv -- test -w "$d" || die "user cctv cannot reach $d; check the parent directories' permissions"
done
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
  [[ $listen =~ ^[][0-9a-fA-F.:]+:[0-9]+$ ]] || die "--listen must be address:port"
  install -d -m 0755 "$(dirname "$config")"
  tmp=$(mktemp)
  sed -E \
    -e "s|^storage_roots = .*|storage_roots = [$(printf '"%s", ' "${roots[@]}" | sed 's/, $//')]|" \
    -e "s|^url = .*|url = \"$database_sed\"|" \
    -e "s|^key_file = .*|key_file = \"/var/lib/cctv/face.key\"|" \
    -e "s|^dir = .*|dir = \"$prefix/share/cctv/models\"|" \
    -e "s|^listen = .*|listen = \"$listen\"|" \
    -e "s|^public_url = .*|public_url = \"$public_url\"|" \
    -e "s|^secure_cookie = [a-z]+|secure_cookie = $secure_cookie|" \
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

# From the config, so that a kept one stays in step with the sandbox.
mapfile -t roots < <(sed -nE 's/^storage_roots[[:space:]]*=[[:space:]]*\[([^]]*)\].*/\1/p' "$config" | grep -o '"[^"]*"' | tr -d '"')
[ ${#roots[@]} -gt 0 ] || die "cannot read storage_roots from $config (keep it on one line)"
# "-" lets the service start when one of them does not exist.
sed -e "s|@STORAGE_ROOTS@|$(printf -- '-%s ' "${roots[@]}")|g" -e "s|@PREFIX@|$prefix|g" -e "s|@CONFIG@|$config|g" \
    "$root/deploy/systemd/cctv.service.in" > "$unit"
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
  footage  choose it in the admin screen; allowed below: ${roots[*]}
  key      /var/lib/cctv/face.key   (back it up; without it registered faces are unreadable)
  logs     journalctl -u cctv -f    (the first-run setup token is printed here)
M
