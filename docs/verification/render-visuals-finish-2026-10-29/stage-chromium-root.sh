#!/usr/bin/env bash
# Stage Node and a private Chromium root in ~/visuals-stage (fcnest), as the
# 10-28 render runs did: Debian debs checked against Debian's Packages index,
# missing libraries from Ubuntu's archive with apt-get download, everything
# unpacked with dpkg-deb -x. Installs nothing system-wide.
set -euo pipefail
S=~/visuals-stage
mkdir -p "$S/debs" "$S/idx"
cd "$S"
log() { printf '%s\n' "$*" | tee -a "$S/stage.log"; }

# Node, same version as the Mac.
NODE=v24.22.1
if [ ! -x "$S/node/bin/node" ]; then
  curl -fsSLO "https://nodejs.org/dist/$NODE/node-$NODE-linux-arm64.tar.xz"
  curl -fsSL "https://nodejs.org/dist/$NODE/SHASUMS256.txt" -o node-SHASUMS256.txt
  grep " node-$NODE-linux-arm64.tar.xz\$" node-SHASUMS256.txt | sha256sum -c - | tee -a stage.log
  mkdir -p node && tar -xJf "node-$NODE-linux-arm64.tar.xz" -C node --strip-components=1
fi
log "node: $("$S/node/bin/node" --version)"

# Debian packages, each checked against its index.
fetch_deb() { # index-url package
  local idx="idx/$(echo "$1" | md5sum | cut -c1-8)"
  [ -f "$idx" ] || curl -fsSL "$1" | xz -d > "$idx"
  local stanza file sum ver
  stanza=$(awk -v p="$2" 'BEGIN{RS="";FS="\n"} {for(i=1;i<=NF;i++) if($i=="Package: " p){print; exit}}' "$idx")
  file=$(sed -n 's/^Filename: //p' <<<"$stanza"); sum=$(sed -n 's/^SHA256: //p' <<<"$stanza")
  ver=$(sed -n 's/^Version: //p' <<<"$stanza")
  [ -n "$file" ] && [ -n "$sum" ] || { echo "no $2 in $1" >&2; exit 1; }
  local base=${1%%/dists/*}
  curl -fsSL "$base/$file" -o "debs/$2.deb"
  echo "$sum  debs/$2.deb" | sha256sum -c - | tee -a stage.log
  log "$2 $ver ($(stat -c %s "debs/$2.deb") bytes)"
}
SEC=https://security.debian.org/debian-security/dists/trixie-security/main/binary-arm64/Packages.xz
MAIN=https://deb.debian.org/debian/dists/trixie/main/binary-arm64/Packages.xz
fetch_deb "$SEC" chromium-headless-shell
fetch_deb "$SEC" chromium-common
fetch_deb "$MAIN" libjpeg62-turbo

rm -rf root && mkdir root
for d in debs/*.deb; do dpkg-deb -x "$d" root; done

# Libraries Ubuntu has and the guest lacks.
CH=root/usr/lib/chromium/chromium-headless-shell
libpath() { echo "$S/root/usr/lib/aarch64-linux-gnu:$S/root/usr/lib/aarch64-linux-gnu/pulseaudio:$S/root/usr/lib/chromium"; }
missing=$(LD_LIBRARY_PATH=$(libpath) ldd "$CH" | awk '/not found/{print $1}' | sort -u)
log "missing before Ubuntu libs: ${missing:-none}"
if [ -n "$missing" ]; then
  # The Chromium packages' own Depends, and everything those pull in, less
  # what the guest already has; Debian trixie and Ubuntu share these names.
  direct=$(for d in debs/chromium-headless-shell.deb debs/chromium-common.deb; do dpkg-deb -f "$d" Depends; done |
    tr ',|' '\n\n' | sed -E 's/\(.*\)//; s/:any//; s/^ +| +$//g' | grep -v -E '^$|^chromium' | sort -u)
  all=$(apt-cache depends --recurse --no-recommends --no-suggests --no-conflicts --no-breaks \
    --no-replaces --no-enhances $direct 2>/dev/null | grep -E '^[a-z0-9]' | sort -u)
  pkgs=$(for p in $all; do dpkg -s "$p" >/dev/null 2>&1 || echo "$p"; done)
  log "ubuntu packages: $(echo $pkgs)"
  mkdir -p debs/ubuntu
  (cd debs/ubuntu && apt-get download $pkgs 2>&1 | tail -3)
  for d in debs/ubuntu/*.deb; do dpkg-deb -x "$d" root; done
  # Sonames newer than Ubuntu 24.04 ships: Debian trixie's, checked as above.
  # Sonames, or symbols, newer than Ubuntu 24.04 has.
  for p in libflac14 libopenh264-8 libharfbuzz0b libharfbuzz-subset0 ${EXTRA_DEBIAN:-}; do
    fetch_deb "$MAIN" "$p"
    dpkg-deb -x "debs/$p.deb" root
  done
fi
left=$(LD_LIBRARY_PATH=$(libpath) ldd "$CH" | grep -c 'not found' || true)
log "missing libs: $left"
log "chromium: $(LD_LIBRARY_PATH=$(libpath) "$CH" --version 2>&1 | head -1)"
du -sh root | tee -a stage.log
