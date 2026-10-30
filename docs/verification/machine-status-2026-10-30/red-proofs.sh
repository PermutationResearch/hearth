#!/usr/bin/env bash
# In hearthtest's ~/hearth copy: each mutation's check passes clean, fails with its defect.
set -u
cd ~/hearth
names="machine-status-runs-unasked-in-ask machine-status-refuses-arguments machine-status-old-pool-figure-is-unknown machine-status-disk-trouble-nudges-bash usage-keeps-last-pool-figure host-usage-reports-pool-free-space"
for n in $names; do
  if bash tests/mutations/$n/check > /tmp/base-$n.log 2>&1; then echo "baseline $n: PASS"; else echo "baseline $n: FAIL (see /tmp/base-$n.log)"; fi
done
for n in $names; do
  patch -s -p1 < tests/mutations/$n/defect.patch || { echo "$n: PATCH FAILED"; continue; }
  bash tests/mutations/$n/check > /tmp/red-$n.log 2>&1; st=$?
  patch -s -R -p1 < tests/mutations/$n/defect.patch
  if [ $st -ne 0 ] && grep -Eq "$(cat tests/mutations/$n/expect)" /tmp/red-$n.log; then
    echo "$n: CAUGHT (exit $st) :: $(grep -m1 -E 'panicked at' -A1 /tmp/red-$n.log | tail -1 | cut -c1-160)"
  else
    echo "$n: NOT CAUGHT (exit $st)"; tail -5 /tmp/red-$n.log
  fi
done
