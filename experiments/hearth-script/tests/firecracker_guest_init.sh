#!/bin/sh
/bin/busybox mount -t proc proc /proc
printf '%s' '{"op":"start","cell_id":7,"fuel":100,"source":"return 42;"}' | /hearth-script 134217728 > /result
code=$?
echo "HEARTH_FC_RUNNER_EXIT=$code"
/bin/busybox cat /result
echo
if [ "$code" = 0 ] && /bin/busybox grep -q '"status":"done"' /result && /bin/busybox grep -q '"result":42' /result; then echo HEARTH_FC_RUNNER_PASS; else echo HEARTH_FC_RUNNER_FAIL; fi
if /sandbox-probe; then echo HEARTH_FC_SANDBOX_PASS; else echo HEARTH_FC_SANDBOX_FAIL; fi
/bin/busybox sync
/bin/busybox poweroff -f
