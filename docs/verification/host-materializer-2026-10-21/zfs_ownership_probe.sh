#!/usr/bin/env bash
# The ZFS commands an import's ownership rests on, against a real (scratch,
# file-backed) pool: create a volume tagged hearth:import, read the tag back,
# read it for an untagged dataset and a missing one (the error the code
# matches on), check a clone does not carry it, and destroy the volume.
# Run as a user with passwordless sudo, on a host with ZFS. Leaves nothing.
set -euo pipefail

work=$(mktemp -d)
pool="hearthprobe$$"
tag=0123456789abcdef0123456789abcdef
truncate -s 256M "$work/pool.img"
sudo zpool create -f "$pool" "$work/pool.img"
cleanup() {
  sudo zpool destroy "$pool" 2>/dev/null || true
  rm -rf "$work"
}
trap cleanup EXIT

get() { sudo zfs get -H -o value hearth:import "$1"; }

sudo zfs create -p "$pool/images"
sudo zfs create -s -V 64M -o "hearth:import=$tag" "$pool/images/probe"
sudo zfs snapshot "$pool/images/probe@base"
echo "tagged volume:      $(get "$pool/images/probe")"
echo "untagged dataset:   $(get "$pool/images")"
sudo zfs create -p "$pool/machines"
sudo zfs clone "$pool/images/probe@base" "$pool/machines/m"
echo "clone of its @base: $(get "$pool/machines/m")"
sudo zfs destroy "$pool/machines/m"
set +e
missing=$(get "$pool/images/missing" 2>&1)
status=$?
set -e
echo "missing dataset:    exit $status: $missing"
sudo zfs destroy -r "$pool/images/probe"
set +e
gone=$(get "$pool/images/probe" 2>&1)
status=$?
set -e
echo "after destroy -r:   exit $status: $gone"
