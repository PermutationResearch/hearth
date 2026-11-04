# Piece 0: one real job through the Rust client

This proves what the stand-in cannot: that GitHub itself answers the way
`tests/fixtures/go-wire.jsonl` assumes. It needs no sudo, no KVM and no Hearth
machine. The runner is a plain process in a scratch directory, so run it only
against a private repository you control.

## What the owner sets up

1. **A private test repository**, on an account whose Actions are not
   billing-locked, such as `hearth-ci-test`. Actions must be enabled for it.
2. **A GitHub App** under that account (Settings, Developer settings, GitHub
   Apps, New):
   - Webhook: off.
   - Repository permissions: Administration read and write, and Actions
     read-only (to ask whether a quiet job's run is over). Metadata read-only is
     added automatically.
   - Installable on this account only.
3. **Install the App** on the test repository only.
4. **Generate a private key** on the App's page, and keep the downloaded file
   outside any repository, mode `0600`. It never goes in chat.
5. **Note two values:** the App's client ID (on its page), and the installation
   ID (the number at the end of the installation's settings URL). Neither is a
   secret.

## The workflow in the test repository

`.github/workflows/spike.yml`:

```yaml
on: workflow_dispatch
jobs:
  spike:
    runs-on: hearth-spike
    steps:
      - run: echo "ran on $RUNNER_NAME, which is $(uname -sm)"
```

## Running it

Fetch GitHub's runner, checked against its published checksum. These values are
for the Mac; other platforms are on the
[release page](https://github.com/actions/runner/releases/tag/v2.338.1).

```sh
mkdir actions-runner && cd actions-runner
curl -fsSLO https://github.com/actions/runner/releases/download/v2.338.1/actions-runner-osx-arm64-2.338.1.tar.gz
echo "52c3fb801b931fbd454979bae5ec3443ea3da2c4a1b4c44fa546fb630d61a0a9  actions-runner-osx-arm64-2.338.1.tar.gz" | shasum -a 256 -c
tar xzf actions-runner-osx-arm64-2.338.1.tar.gz
```

Then start the example, and dispatch the workflow once it says it is waiting:

```sh
HEARTH_ACTIONS_TARGET=https://github.com/OWNER/hearth-ci-test \
HEARTH_ACTIONS_CLIENT_ID=Iv1.xxxx \
HEARTH_ACTIONS_INSTALLATION=123 \
HEARTH_ACTIONS_KEY_FILE=/path/to/key.pem \
HEARTH_ACTIONS_LABEL=hearth-spike \
HEARTH_ACTIONS_RUNNER_DIR=/path/to/actions-runner \
cargo run -p hearth-actions --example one_job
```

## What counts as done

- The job goes green in GitHub's Actions tab, and the example exits 0.
- A job dispatched and cancelled before a runner takes it is handled without
  an error.
- Answers that differ from the fixture's shape are recorded as a change to the
  stand-in script, so the conformance test covers what GitHub really sends.

Decide O-1 in `docs/plans/github-actions-runner.md` from this. Record the result
in the plan, including anything that did not work.
