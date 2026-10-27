#!/usr/bin/env bash
set -euo pipefail
export PATH=/Users/cno/.rustup/toolchains/stable-aarch64-apple-darwin/bin:/Users/cno/.cargo/bin:/opt/homebrew/bin:$PATH
export RUSTC_WORKSPACE_WRAPPER= RUSTC_WRAPPER=
export CARGO_TARGET_DIR=/private/tmp/hearth-feedback-target
export CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_BUILD_JOBS=1
export HSM_BUILD_QUEUE_TIMEOUT_SECS=300
bash /Users/cno/hyper-stigmergic-morphogenesisII/scripts/build-queue.sh run -- env DYLD_LIBRARY_PATH=/Users/cno/.rustup/toolchains/stable-aarch64-apple-darwin/lib cargo "$@"
