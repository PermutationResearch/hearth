#!/usr/bin/env bash
# Runs in fcnest: baseline listing (new defect + diag), both defects against the
# committed test, then the Heartbox suites on the fix.
set -u
R=~/reach-budget-verify/src; P=~/reach-budget-verify/patches/diag.patch
NEW=$R/tests/mutations/reach-reads-heartbox-bindings-once/defect.patch
OLD=$R/tests/mutations/reach-stays-within-its-query-budget/defect.patch
SEL="--test otel_traces -- --exact reaching_a_machine_stays_within_its_query_budget --test-threads=1"
step() { echo "== STEP $1 $(date +%T)"; }
step D-baseline-listing
bash ~/reach.sh apply "$P" && echo diag-applied
bash ~/reach.sh apply "$NEW" && bash ~/reach.sh test $SEL --nocapture; echo "== exit $?"
bash ~/reach.sh revert "$P"
step C-new-defect
bash ~/reach.sh test $SEL; echo "== exit $?"
bash ~/reach.sh revert "$NEW"
step B-fix
bash ~/reach.sh test $SEL; echo "== exit $?"
step E-old-defect
bash ~/reach.sh apply "$OLD" && bash ~/reach.sh test $SEL; echo "== exit $?"
bash ~/reach.sh revert "$OLD"
step F-heartbox-suites
bash ~/reach.sh test --no-fail-fast --test heartbox_native --test heartbox_runtime --test otel_traces; echo "== exit $?"
cd $R && git -c safe.directory='*' status --short 2>/dev/null | head; grep -c "SELECT (SELECT epoch FROM heartbox_sessions" crates/hearth-control/src/service/heartbox.rs
step done
