#!/usr/bin/env bash
# The systemd installation. Run scripts/build.sh first. On a fresh host this
# starts the web front and the installer, which asks the rest in the browser
# and calls this script again, step by step. Every step can be repeated.
set -euo pipefail
export PATH=$PATH:/usr/sbin:/sbin
usage() { cat <<'U'
Usage: sudo deploy/systemd/install.sh [options]
       sudo deploy/systemd/install.sh --uninstall

Without options: installs the programs; a fresh host continues in the browser,
an installed one is updated and restarted.

  --bind ADDR         address HAProxy listens at (default: all, IPv4 and IPv6); which
                      networks reach it is up to the firewall
  --https-port PORT   what users reach (default 443)
  --http-port PORT    only leads to HTTPS (default 80)
  --web-port PORT     Next.js port on 127.0.0.1 (default 3000)
  --prefix DIR        program location (default /usr/local)
  --models DIR        directory with the ONNX models (default <repo>/models)
  --uninstall         remove services and programs; footage, database, config and key stay

Without the browser (the first administrator is then created in the console):
  --unattended        do everything now
  --storage DIR       directory for footage, owned by the service; repeatable
  --database-dir DIR  where PostgreSQL keeps its files, as a cluster of its own
  --database URL      or: use this PostgreSQL database
                      (default: database "cctv" in the local server's main cluster)
  --listen ADDR       API address:port (default 127.0.0.1:8080)
  --public-url URL    https address users open (default: the name of the certificate)

The certificate is Tailscale's for this machine, if tailscaled runs and is
logged in, else self-signed. For one of your own put cert.pem (with its chain)
and key.pem into /etc/cctv/tls and run: systemctl start cctv-cert

Values already in /etc/cctv/config.toml stay, unless given here.
U
}
die() { echo "error: $*" >&2; exit 1; }
here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
root=$(cd "$here/../.." && pwd)
config=/etc/cctv/config.toml state=/var/lib/cctv-installer units=/etc/systemd/system
settings=/etc/cctv/install.conf   # addresses, ports and prefix: kept for updates
certs=/var/lib/cctv-tls
storage=() origins=() bind= https_port=443 http_port=80 web_port=3000 prefix=/usr/local
if [ -f "$settings" ]; then
  while IFS='=' read -r k v; do case $k in bind|https_port|http_port|web_port|prefix) printf -v "$k" %s "$v" ;; esac; done < "$settings"
  # Of a version without HTTPS, where it was address:port on loopback.
  grep -q ^https_port= "$settings" || bind=
fi
models=$root/models listen= public_url= database= database_dir= step= unattended=0 uninstall=0
while [ $# -gt 0 ]; do
  case $1 in
    --listen|--bind|--https-port|--http-port|--database|--database-dir|--web-port|--public-url|--prefix|--models|--step)
      [ $# -ge 2 ] || die "$1 needs a value"
      v=${1#--}; printf -v "${v//-/_}" %s "$2"; shift 2 ;;
    --storage) [ $# -ge 2 ] || die "$1 needs a value"; storage+=("$2"); shift 2 ;;
    --origin) [ $# -ge 2 ] || die "$1 needs a value"; origins+=("$2"); shift 2 ;;
    --unattended) unattended=1; shift ;;
    --uninstall) uninstall=1; shift ;;
    -h|--help) usage; exit 0 ;;
    *) usage >&2; die "unknown option $1" ;;
  esac
done
[ "$EUID" -eq 0 ] || die "run with sudo"
command -v systemctl >/dev/null || die "systemd is required"

# These end up in TOML, sed and unit files, so keep them plain.
plain() { [[ $2 =~ ^/[A-Za-z0-9._/:+@-]+$ && $2 != *..* ]] || die "$1 must be an absolute path without spaces or special characters: $2"; }
plain --prefix "$prefix"
for v in "$web_port" "$https_port" "$http_port"; do [[ $v =~ ^[0-9]+$ ]] || die "ports must be numbers: $v"; done
[[ $bind =~ ^[0-9a-fA-F.:]*$ ]] || die "--bind must be an IP address"
[[ -z $listen || $listen =~ ^[][0-9a-fA-F.:]+:[0-9]+$ ]] || die "--listen must be address:port"
for v in ${public_url:+"$public_url"} "${origins[@]}"; do [[ $v =~ ^https://[][A-Za-z0-9.:-]+$ ]] || die "an address must look like https://host.name: $v"; done
for d in "${storage[@]}" ${database_dir:+"$database_dir"}; do
  plain directory "$d"
  case $(realpath -m "$d") in
    /|/bin|/boot|/dev|/etc|/home|/lib|/media|/mnt|/opt|/proc|/root|/run|/sbin|/srv|/sys|/tmp|/usr|/var|/var/lib|/etc/*|/usr/*|/proc/*|/sys/*|/dev/*|/boot/*|/run/*|/home/*|/root/*|/tmp/*)
      die "refusing to use $d; choose a dedicated directory" ;;
  esac
done
share=$prefix/share/cctv server=$prefix/bin/cctv-server
template() { if [ -f "$here/$1" ]; then echo "$here/$1"; else echo "$here/../$1"; fi; }
value() { [ ! -f "$config" ] || sed -nE "s/^$1[[:space:]]*=[[:space:]]*\"([^\"]+)\".*/\1/p" "$config" | head -1; }
installed() { [ -f "$config" ] && { [ ! -f "$state/install.json" ] || grep -Eq '"installed": *true' "$state/install.json"; }; }

uninstall() {
  systemctl disable --now cctv-cert.timer cctv-cert.service cctv-installer.service cctv-haproxy.service cctv-web.service cctv.service 2>/dev/null || true
  rm -f "$units"/cctv{,-web,-haproxy,-installer,-cert}.service "$units/cctv-cert.timer" "$server" "$prefix/bin/cctv-installer" "$settings"
  rm -rf "$share" "$state" "$certs"
  systemctl daemon-reload
  echo "Removed. Left in place: $config, /var/lib/cctv (encryption key), the PostgreSQL database, and the footage directory."
}

addresses() { if [ -n "$bind" ]; then echo "$bind:$1"; else echo "0.0.0.0:$1,:::$1"; fi; }
# Addresses this host is reached at, the best one first.
known_urls() {
  local suffix= name source; [ "$https_port" = 443 ] || suffix=:$https_port
  source=$(sed -n 's/^source=//p' "$certs/info"); name=$(sed -n 's/^name=//p' "$certs/info")
  if [ "$source" != self-signed ] && [[ $name =~ ^[A-Za-z0-9-]+\.[A-Za-z0-9.-]+$ ]]; then echo "https://$name$suffix"; fi
  echo "https://localhost$suffix"; echo "https://127.0.0.1$suffix"
}
certificate() {
  local p
  for p in service timer; do sed -e "s|@PREFIX@|$prefix|g" "$here/cctv-cert.$p.in" > "$units/cctv-cert.$p"; done
  install -d -m 0755 "$(dirname "$config")"; install -d -m 0700 "$(dirname "$config")/tls"
  systemctl daemon-reload
  systemctl enable --quiet cctv-cert.service cctv-cert.timer
  systemctl start cctv-cert.timer
  systemctl restart cctv-cert.service
  [ -s "$certs/cctv.pem" ] || die "no certificate; see journalctl -u cctv-cert"
}
free_ports() {
  local p
  ! systemctl is-active --quiet cctv-haproxy.service || return 0
  for p in "$https_port" "$http_port"; do
    [ -z "$(ss -ltnH "sport = :$p")" ] || die "port $p is in use: $(ss -ltnpH "sport = :$p" | head -1)"
  done
}

front_unit() {
  local api; api=$(value listen); api=${api:-127.0.0.1:8080}; api=${api/#0.0.0.0:/127.0.0.1:}
  local suffix=; [ "$https_port" = 443 ] || suffix=:$https_port
  sed -e "s|@PREFIX@|$prefix|g" -e "s|@HAPROXY@|$(command -v haproxy)|g" -e "s|@WEB_PORT@|$web_port|g" -e "s|@API@|$api|g" \
      -e "s|@HTTPS@|$(addresses "$https_port")|g" -e "s|@HTTP@|$(addresses "$http_port")|g" -e "s|@SUFFIX@|$suffix|g" \
      "$(template cctv-haproxy.service.in)" > "$units/cctv-haproxy.service"
}

programs() {
  local web=$root/web/.next/standalone node
  [ -x "$root/target/release/cctv-server" ] && [ -x "$root/target/release/cctv-installer" ] || die "programs not found; run scripts/build.sh first"
  [ -f "$web/server.js" ] && [ -d "$web/.next/static" ] || die "web build not found; run scripts/build.sh first"
  ls "$models"/*.onnx >/dev/null 2>&1 || die "no models in $models; run scripts/build.sh first"
  plain "the source directory" "$root"
  local missing=()
  command -v haproxy >/dev/null || missing+=(haproxy)
  node=$(command -v node) || missing+=(nodejs)
  command -v ffmpeg >/dev/null || missing+=(ffmpeg mesa-va-drivers)
  command -v pg_dump >/dev/null || missing+=(postgresql)
  command -v curl >/dev/null || missing+=(curl)
  command -v openssl >/dev/null || missing+=(openssl)
  [ ${#missing[@]} -eq 0 ] || die "missing programs; run: apt install ${missing[*]}"

  free_ports
  systemctl stop cctv-haproxy.service cctv-web.service cctv.service 2>/dev/null || true
  install -D -m 0755 "$root/target/release/cctv-server" "$server"
  rm -rf "$share/web" "$share/setup"
  install -d "$share/web" "$share/models" "$share/setup"
  cp -r "$web/." "$share/web/"
  install -m 0644 "$models"/*.onnx "$share/models/"
  # What the installer needs of this directory, out of reach of its owner.
  install -m 0755 "$here/install.sh" "$root/deploy/cert.sh" "$share/setup/"
  install -m 0644 "$here"/*.in "$root/deploy/config.example.toml" "$share/setup/"
  install -m 0644 "$root/deploy/haproxy.cfg" "$share/haproxy.cfg"
  chmod -R u=rwX,go=rX "$share"
  install -d -m 0755 "$(dirname "$config")"
  printf '%s=%s\n' bind "$bind" https_port "$https_port" http_port "$http_port" web_port "$web_port" prefix "$prefix" > "$settings"
  sed -e "s|@PREFIX@|$prefix|g" -e "s|@NODE@|$node|g" -e "s|@WEB_PORT@|$web_port|g" \
      "$here/cctv-web.service.in" > "$units/cctv-web.service"
  front_unit
  certificate
}

directories() {
  getent group cctv >/dev/null || groupadd --system cctv
  id cctv >/dev/null 2>&1 || useradd --system --gid cctv --no-create-home --home-dir /var/lib/cctv --shell /usr/sbin/nologin cctv
  local d g
  for g in video render; do getent group "$g" >/dev/null || groupadd --system "$g"; done
  # Only the directory itself changes owner, never what is already in it.
  for d in "${storage[@]}"; do
    install -d -o cctv -g cctv -m 0750 "$d"
    runuser -u cctv -- test -w "$d" || die "user cctv cannot reach $d; check the parent directories' permissions"
  done
  install -d -o cctv -g cctv -m 0700 /var/lib/cctv
}

# A cluster of its own named cctv, in <dir>/<version>/main. One that is there
# already is used as it is.
cluster() {
  command -v pg_createcluster >/dev/null || die "pg_createcluster is missing (apt install postgresql); or use --database"
  local dir=$1 ver old v
  ver=$(ls /usr/lib/postgresql | sort -V | tail -1)
  if [ -e "$dir/.cctv-database" ]; then
    grep -q '"kind":"systemd"' "$dir/.cctv-database" || die "$dir was made by the other installation type"
    for v in "$dir"/*/main/PG_VERSION; do [ -f "$v" ] && ver=$(cat "$v"); done
    [ -x "/usr/lib/postgresql/$ver/bin/postgres" ] || die "$dir needs PostgreSQL $ver (apt install postgresql-$ver)"
  else
    [ -z "$(ls -A "$dir" 2>/dev/null | grep -vx 'lost+found')" ] || die "$dir is not empty"
    install -d -m 0755 "$dir"
    echo "{\"product\":\"cctv\",\"kind\":\"systemd\",\"postgres\":$ver}" > "$dir/.cctv-database"
  fi
  local data=$dir/$ver/main conf=/etc/postgresql/$ver/cctv
  if [ -d "$conf" ]; then
    old=$(pg_conftool -s "$ver" cctv show data_directory || true)
    if [ "$old" != "$data" ]; then
      # Of an attempt with another directory. The data itself stays there.
      systemctl stop "postgresql@$ver-cctv" 2>/dev/null || true
      mv "$conf" "/etc/postgresql/$ver-cctv.$(date +%s).old"
    fi
  fi
  if [ ! -d "$conf" ]; then
    install -d -o postgres -g postgres -m 0700 "$dir/$ver"
    runuser -u postgres -- test -w "$dir/$ver" || die "user postgres cannot reach $dir; check the parent directories' permissions"
    if [ -d "$data" ]; then
      chown -R postgres:postgres "$data"
      # Its configuration stayed in the old system's /etc; pg_createcluster
      # moves these into the new one.
      for v in postgresql.conf pg_hba.conf pg_ident.conf; do
        [ -e "$data/$v" ] || install -o postgres -g postgres -m 0600 "/usr/share/postgresql/$ver/$v.sample" "$data/$v"
      done
    fi
    pg_createcluster --locale C.UTF-8 -e UTF8 --start-conf auto -d "$data" "$ver" cctv
  fi
  pg_conftool "$ver" cctv set listen_addresses ''
  # Only the service user, over the Unix socket, without a password.
  printf 'local all postgres peer\nlocal cctv cctv peer\n' > "$conf/pg_hba.conf"
  systemctl daemon-reload
  systemctl restart "postgresql@$ver-cctv"
  port=$(pg_conftool -s "$ver" cctv show port)
  database="postgresql:///cctv?host=/var/run/postgresql&port=$port"
}

pg() { runuser -u postgres -- psql -XtAq -v ON_ERROR_STOP=1 -p "$port" "$@"; }
make_database() {
  port=5432
  if [ -n "$database_dir" ]; then
    cluster "$(realpath -m "$database_dir")"
  else
    command -v psql >/dev/null || die "PostgreSQL is not installed (apt install postgresql), or give --database"
    systemctl start postgresql
    port=$(pg_lsclusters -h | awk '$2 == "main" { print $3; exit }'); port=${port:-5432}
    database="postgresql:///cctv?host=/var/run/postgresql&port=$port"
  fi
  local i
  for i in $(seq 60); do pg -d postgres -c "select 1" >/dev/null 2>&1 && break; sleep 0.5; done
  [ "$(pg -d postgres -c "select 1 from pg_roles where rolname='cctv'")" = 1 ] || pg -d postgres -c "create role cctv login"
  [ "$(pg -d postgres -c "select 1 from pg_database where datname='cctv'")" = 1 ] || pg -d postgres -c "create database cctv owner cctv"
}

# Drops what an interrupted restore left; the installer knows when.
empty_database() {
  port=$(value url | sed -nE 's/.*[?&]port=([0-9]+).*/\1/p'); port=${port:-5432}
  pg -d postgres -c "drop database if exists cctv with (force)" -c "create database cctv owner cctv"
}

configure() {
  local fresh=0 tmp d roots=() list s
  [ -f "$config" ] || fresh=1
  tmp=$(mktemp)
  if [ $fresh = 1 ]; then
    listen=${listen:-127.0.0.1:8080} public_url=${public_url:-$(known_urls | head -1)}
    sed -E -e "s|^key_file = .*|key_file = \"/var/lib/cctv/face.key\"|" -e "s|^dir = .*|dir = \"$share/models\"|" "$(template config.example.toml)" > "$tmp"
  else
    cp "$config" "$tmp"
    # An address of the version without HTTPS leads nowhere now.
    if [ -z "$public_url" ] && [[ $(value public_url) == http://* ]]; then public_url=$(known_urls | head -1); fi
  fi
  set_key() { grep -Eq "^#? ?$1[[:space:]]*=" "$tmp" || die "$config has no line for $1"; s=${2//&/\\&}; sed -i -E "0,/^#? ?$1[[:space:]]*=.*/s|^#? ?$1[[:space:]]*=.*|$1 = $s|" "$tmp"; }
  if [ -n "$database" ]; then
    [[ $database =~ ^postgres(ql)?://[^[:space:]\"\|\\]+$ ]] || die "--database must be a PostgreSQL URL"
    set_key url "\"$database\""
  fi
  [ -z "$listen" ] || set_key listen "\"$listen\""
  if [ -n "$public_url" ]; then
    set_key public_url "\"$public_url\""
    set_key secure_cookie true
    [ ${#origins[@]} -gt 0 ] || mapfile -t origins < <(known_urls)
    list=; for s in "${origins[@]}"; do [ "$s" = "$public_url" ] || list+="${list:+, }\"$s\""; done
    set_key allowed_origins "[$list]"
  fi
  read_roots() { mapfile -t roots < <(sed -nE 's/^storage_roots[[:space:]]*=[[:space:]]*\[([^]]*)\].*/\1/p' "$tmp" | grep -o '"[^"]*"' | tr -d '"'); }
  read_roots
  [ ${#roots[@]} -gt 0 ] || die "cannot read storage_roots from $config (keep it on one line)"
  for d in "${storage[@]}"; do
    d=$(realpath -m "$d")
    case $d in /srv/*|/mnt/*|/media/*) continue ;; esac
    [[ " ${roots[*]} " == *" $d "* ]] || roots+=("$d")
  done
  list=$(printf '"%s", ' "${roots[@]}"); set_key storage_roots "[${list%, }]"
  install -d -m 0755 "$(dirname "$config")"
  install -o root -g cctv -m 0640 "$tmp" "$config"; rm -f "$tmp"
  server_unit
  runuser -u cctv -- "$server" --config "$config" --check-config
}

server_unit() {
  # From the config, so that a kept one stays in step with the sandbox.
  local roots
  mapfile -t roots < <(sed -nE 's/^storage_roots[[:space:]]*=[[:space:]]*\[([^]]*)\].*/\1/p' "$config" | grep -o '"[^"]*"' | tr -d '"')
  # "-" lets the service start when one of them does not exist.
  sed -e "s|@STORAGE_ROOTS@|$(printf -- '-%s ' "${roots[@]}")|g" -e "s|@PREFIX@|$prefix|g" -e "s|@CONFIG@|$config|g" \
      "$(template cctv.service.in)" > "$units/cctv.service"
  systemctl daemon-reload
}

start_server() {
  local before; before=$(cat "$units/cctv-haproxy.service")
  front_unit
  systemctl daemon-reload
  systemctl enable --quiet cctv.service cctv-web.service cctv-haproxy.service
  systemctl restart cctv.service
  # Restarting cuts the installer's page off for a moment, so only if needed.
  [ "$before" = "$(cat "$units/cctv-haproxy.service")" ] || systemctl restart cctv-haproxy.service
}

if [ "$uninstall" = 1 ]; then uninstall; exit 0; fi
case $step in
  '') ;;
  directories) directories; exit 0 ;;
  # The address of the database goes into the configuration right away.
  database) make_database; storage=(); configure; exit 0 ;;
  empty-database) empty_database; exit 0 ;;
  config) configure; exit 0 ;;
  server) start_server; exit 0 ;;
  *) die "unknown step $step" ;;
esac

ready=0; if installed; then ready=1; fi
# Starting the server before old data is taken over would delete old footage.
[ $ready = 1 ] || [ $unattended = 0 ] || [ ! -f "$state/install.json" ] || die "an installation in the browser has begun; finish it there, or run --uninstall first"
programs
if [ $ready = 0 ] && [ $unattended = 0 ]; then
  [ ${#storage[@]} -eq 0 ] && [ -z "$database$database_dir$public_url" ] || die "these options need --unattended; otherwise the browser asks"
  install -m 0755 "$root/target/release/cctv-installer" "$prefix/bin/cctv-installer"
  api_port=${listen##*:}
  sed -e "s|@PREFIX@|$prefix|g" -e "s|@ROOT@|$root|g" -e "s|@HTTPS_PORT@|$https_port|g" -e "s|@API_PORT@|${api_port:-8080}|g" \
      "$here/cctv-installer.service.in" > "$units/cctv-installer.service"
  chmod 0644 "$units"/cctv*.service
  systemctl daemon-reload
  systemctl enable --quiet cctv-web.service cctv-haproxy.service cctv-installer.service
  systemctl restart cctv-web.service cctv-haproxy.service cctv-installer.service
  cat <<M

Continue in the browser: $(known_urls | head -1)
The installation token is shown by: sudo journalctl -u cctv-installer
M
  exit 0
fi

directories
if [ $ready = 0 ] || [ -n "$database_dir" ]; then [ -n "$database" ] || make_database; fi
configure
chmod 0644 "$units"/cctv*.service
start_server
systemctl restart cctv-web.service cctv-haproxy.service
cat <<M

Installed.
  open     $(value public_url)
  config   $config
  key      /var/lib/cctv/face.key   (the recovery key in the admin screen is its copy)
  logs     journalctl -u cctv -f    (without an administrator, the setup token is printed here)
M
