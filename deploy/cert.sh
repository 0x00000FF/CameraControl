#!/bin/sh
# Keeps the certificate of HAProxy, in this order: the administrator's own
# files, Tailscale's for this machine's name, a self-signed one. Usage:
#   cert.sh watch    first makes sure there is one, then looks every minute
#   cert.sh once     the same, one time; for the systemd timer
# From the environment:
#   CCTV_CERTS    where cctv.pem (certificate and key) and `info` are kept
#   CCTV_OWN      directory that may hold cert.pem and key.pem
#   CCTV_ADMIN    HAProxy's runtime socket, to load a new one in place
#   CCTV_RELOAD   or a command that reloads HAProxy
#   CCTV_OWNER    user who may read cctv.pem, if not this one
#   CCTV_HOSTNAME file with the host's name
set -eu
umask 077
dir=${CCTV_CERTS:-/certs} own=${CCTV_OWN:-/own} socket=${CCTV_TAILSCALE:-/var/run/tailscale/tailscaled.sock}
pem=$dir/cctv.pem info=$dir/info new=$dir/.new
renew=2592000 # 30 days before it expires
# Another user's program (HAProxy, the installer) reads what lies here.
mkdir -p "$dir"; chmod 755 "$dir"; mkdir -p "$new"

say() { echo "$*" >&2; }
field() { [ ! -f "$info" ] || sed -n "s/^$1=//p" "$info"; }
now() { date +%s; }
lasts() { openssl x509 -in "$1" -noout -checkend "$2" >/dev/null 2>&1; }
mark() { cat "$own/cert.pem" "$own/key.pem" 2>/dev/null | sha256sum | cut -d' ' -f1; }

# Asks tailscaled over its socket, as root, which it accepts without an operator.
ask() { curl -sf --max-time "$1" --unix-socket "$socket" "http://local-tailscaled.sock/localapi/v0/$2"; }
tailscale_name() {
  [ -S "$socket" ] || return 0
  s=$(ask 5 'status?peers=false' | tr -d '\n\t ') || return 0
  case $s in *'"BackendState":"Running"'*) ;; *) return 0 ;; esac
  echo "$s" | sed -n 's/.*"CertDomains":\["\([A-Za-z0-9.-]*\)".*/\1/p'
}

# Takes $new/pem over if the key belongs to the certificate.
use() { # source name
  c=$(openssl x509 -in "$new/pem" -noout -pubkey 2>/dev/null) && k=$(openssl pkey -in "$new/pem" -pubout 2>/dev/null) && [ "$c" = "$k" ] || return 1
  # The runtime API ends its input at an empty line.
  grep -v '^[[:space:]]*$' "$new/pem" > "$new/cctv.pem"
  sum=$(openssl x509 -in "$new/pem" -noout -fingerprint -sha256 | cut -d= -f2)
  until=$(openssl x509 -in "$new/pem" -noout -enddate | cut -d= -f2)
  printf 'source=%s\nname=%s\nsha256=%s\nexpires=%s\n' "$1" "$2" "$sum" "$until" > "$new/info"
  [ "$1" != own ] || echo "mark=$(mark)" >> "$new/info"
  chmod 644 "$new/info"
  [ -z "${CCTV_OWNER:-}" ] || chown "$CCTV_OWNER" "$new/cctv.pem"
  mv "$new/cctv.pem" "$pem"; mv "$new/info" "$info"; rm -f "$new/pem"
  say "certificate: $1, ${2:-no name}, valid until $until, SHA-256 $sum"
  load
}

# Open connections stay as they are.
load() {
  if [ -n "${CCTV_ADMIN:-}" ]; then
    [ -S "$CCTV_ADMIN" ] || return 0
    { printf 'set ssl cert %s <<\n' "$pem"; cat "$pem"; echo; } | socat -t 10 - "UNIX-CONNECT:$CCTV_ADMIN" >&2 || return 0
    echo "commit ssl cert $pem" | socat -t 10 - "UNIX-CONNECT:$CCTV_ADMIN" >&2 || return 0
  elif [ -n "${CCTV_RELOAD:-}" ]; then
    $CCTV_RELOAD || say "HAProxy could not be reloaded"
  fi
}

own_files() {
  [ -s "$own/cert.pem" ] && [ -s "$own/key.pem" ] || return 1
  [ "$(field source)" != own ] || [ "$(field mark)" != "$(mark)" ] || return 0
  { cat "$own/cert.pem"; echo; cat "$own/key.pem"; } > "$new/pem"
  n=$(openssl x509 -in "$new/pem" -noout -subject -nameopt multiline 2>/dev/null | sed -n 's/.*commonName *= //p')
  use own "$n" && return 0
  [ "${told:-}" = "$(mark)" ] || say "$own: key.pem does not belong to cert.pem, or one is unreadable; not used"
  told=$(mark)
  # Perhaps one of the two is still to be replaced.
  [ "$(field source)" = own ]
}

from_tailscale() {
  name=$(tailscale_name); [ -n "$name" ] || return 1
  mine=0; [ "$(field source)" != tailscale ] || [ "$(field name)" != "$name" ] || mine=1
  # After a failure an hour passes: the issuer limits how often one may ask.
  if [ $mine = 1 ] || [ "$(cat "$dir/tried" 2>/dev/null)" = "$name" ]; then
    [ "$(now)" -ge "$(cat "$dir/next" 2>/dev/null || echo 0)" ] || { [ $mine = 1 ]; return; }
  fi
  echo "$name" > "$dir/tried"; echo $(($(now) + 3600)) > "$dir/next"
  if [ $mine = 1 ] && lasts "$pem" $renew; then rm -f "$dir/tried"; echo $(($(now) + 86400)) > "$dir/next"; return 0; fi
  say "asking Tailscale for the certificate of $name"
  if ask 150 "cert/$name?type=pair&min_validity=720h" > "$new/pem" && use tailscale "$name"; then
    # Not `tried` any more: after own files are gone it may be asked at once.
    rm -f "$dir/tried"; echo $(($(now) + 86400)) > "$dir/next"; return 0
  fi
  say "Tailscale gave no certificate for $name; next attempt in an hour"
  [ $mine = 1 ]
}

self_signed() {
  # A certificate from elsewhere serves until it expires.
  if [ -s "$pem" ]; then
    case $(field source) in self-signed) lasts "$pem" $renew && return 0 ;; own) ;; *) lasts "$pem" 0 && return 0 ;; esac
  fi
  h=$(tr -cd 'A-Za-z0-9.-' < "${CCTV_HOSTNAME:-/etc/hostname}" | cut -c1-60); h=${h:-localhost}
  openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -days 825 -subj "/CN=$h" \
    -addext "subjectAltName=DNS:$h,DNS:$h.local,DNS:localhost,IP:127.0.0.1,IP:::1" -addext "extendedKeyUsage=serverAuth" \
    -keyout "$new/key" -out "$new/crt" 2>/dev/null
  cat "$new/crt" "$new/key" > "$new/pem"; rm -f "$new/key" "$new/crt"
  use self-signed "$h"
}

look() { own_files || from_tailscale || self_signed; }

case ${1:-once} in
  once) look ;;
  watch)
    trap 'exit 0' TERM INT
    # HAProxy may have started with this file, or with an older one.
    while :; do look || say "no certificate could be made"; sleep 60 & wait $!; done ;;
  *) say "usage: cert.sh watch|once"; exit 2 ;;
esac
