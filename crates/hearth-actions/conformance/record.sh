#!/usr/bin/env bash
# Records what GitHub's Go client sends, against a local stand-in. No network
# is used beyond fetching the pinned module, and no credentials are involved.
set -euo pipefail
cd "$(dirname "$0")"
out=../tests/fixtures/go-wire.jsonl
tmp=$(mktemp)
trap 'rm -f "$tmp"' EXIT
GOFLAGS=-mod=readonly go run . >"$tmp"
mv "$tmp" "$out"
trap - EXIT
wc -l "$out"
