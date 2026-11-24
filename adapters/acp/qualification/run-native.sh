#!/bin/sh
set -eu

if [ "$(uname -s)" != Linux ]; then
    echo 'Native qualification requires Linux, sudo, unshare, ip and runuser.' >&2
    exit 1
fi
if [ "$(id -u)" -eq 0 ]; then
    echo 'Run qualification as a regular user; sudo is only for namespace setup.' >&2
    exit 1
fi
root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
node=$(command -v node)
user=$(id -un)
case "${1-}" in
    '')
        [ "$#" -eq 0 ] || exit 2
        set -- "$root/qualification/claude-settings.test.ts" "$root/qualification/native.test.ts" "$root/qualification/codex-limits-native.test.ts" \
            "$root/qualification/adapters-native.test.ts" "$root/native-process.test.ts"
        ;;
    --remaining)
        [ "$#" -eq 1 ] || exit 2
        [ -n "${HEARTH_ACP_BUNDLE:-}" ] && [ -n "${HEARTH_ACP_EXPECT_MANIFEST:-}" ] || {
            echo 'Remaining qualification requires a pinned bundle and expected manifest SHA256.' >&2
            exit 2
        }
        set -- "$root/qualification/admission-native.test.ts" "$root/qualification/claude-config-native.test.ts" "$root/qualification/remaining-native.test.ts"
        ;;
    *) echo 'Usage: sh qualification/run-native.sh [--remaining]' >&2; exit 2 ;;
esac
home=$(mktemp -d /tmp/hearth-acp-qualification-home.XXXXXXXX)
unit="hearth-acp-qual-$(id -u)-$$"
cleanup() {
    sudo systemctl stop "$unit.service" >/dev/null 2>&1 || true
    rm -rf -- "$home"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
trap 'exit 129' HUP

# Only namespace setup is privileged. Repository/vendor code starts after the
# identity drop, with an empty environment and a disposable credential-free HOME.
sudo systemd-run --quiet --wait --pipe --collect --service-type=exec --unit="$unit" \
    --property=MemoryMax=1200M --property=MemorySwapMax=0 --property=CPUQuota=150% \
    --property=TasksMax=128 --property=RuntimeMaxSec=190s --property=TimeoutStopSec=5s \
    --property=KillMode=control-group \
    /usr/bin/env PATH=/usr/sbin:/usr/bin:/sbin:/bin unshare --net -- /bin/sh -c '
    set -eu
    ip link set lo up
    user=$1; home=$2; path=$3; node=$4; bundle=$5; manifest=$6
    shift 6
    exec timeout --signal=TERM --kill-after=5s 180s runuser -u "$user" -- /usr/bin/env -i \
        HOME="$home" PATH="$path" HEARTH_ACP_BUNDLE="$bundle" HEARTH_ACP_EXPECT_MANIFEST="$manifest" \
        "$node" --test --test-concurrency=1 "$@"
' sh "$user" "$home" "$(dirname -- "$node"):/usr/bin:/bin" "$node" \
    "${HEARTH_ACP_BUNDLE:-}" "${HEARTH_ACP_EXPECT_MANIFEST:-}" "$@"
