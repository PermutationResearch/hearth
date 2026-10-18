# Slice 3, piece 0: redacted protocol fixtures

Captured with Claude Code 2.1.302 and Codex 0.163.0 on real nested Firecracker aarch64 guests, using a scripted Python gateway and OTLP sink. See [the findings](../../plans/slice-3-piece-0-findings.md) for outcomes and limits. These are data for the later gateway/receiver tests, not production gateway code or a replacement for end-to-end smoke tests.

- `requests.json`: selected actual CLI requests, original sequence/length/SHA256, redacted JSON, and scripted SSE/error replies where the responder captured them. CLI system/context text, descriptions, schemas and vendor device identity were removed. **Redacted JSON is not the original byte stream**; original lengths/digests describe the raw recording. The scripted response usage is synthetic.
- `otlp-events.json`: one example per observed event/content variant, with OTLP envelope/value types preserved. Vendor user/device identity and host names were removed; synthetic session/turn identifiers remain so joins can be checked. These are capture examples before the production receiver's allow-list, not a recommendation to store every field.
- `otlp-metrics.json`: one sample metrics envelope with vendor user/device identity removed.
- `probes.json` and `probe-outputs.json`: execution metadata and outputs. Early piped commands can report wrapper exit 0 despite a child failure; inspect the captured output. OAuth authorization URLs/state/challenges were removed. The OAuth token string in one probe is deliberately fake.
- `synthetic-fixtures.json`: small direct requests to exercise Anthropic budget rejection, unsupported count_tokens and a zstd Responses body. **The compressed request is not from Codex.** Its hex bytes can be decoded with zstd.
- `vsock-results.json`: Firecracker configuration statuses, both transport directions, and the loopback HTTP round trip.
- `nixos-versions.out`, the loader wrapper, and config examples: compatibility/configuration provenance. Configs are spike variants, not production defaults.
- `harness/`: throwaway responder, config writers, helper stand-in and probe scripts used during the run. They intentionally do not enforce authentication or real metering. The manual vsock driver assumes the named disposable machine/pool and must not be pointed at a production disk. `nixos-run.sh` uses a longer nested-VM boot timeout and a bounded SSH retry.
- `harness-build-fixtures.py`: extraction/redaction procedure; reads a preserved `~/spike-s3` recording tree. `validate-fixtures.py` checks the saved evidence without starting a VM or contacting a provider. It requires Python 3 and `zstd` on PATH.

Run from the repository root:

```sh
python3 docs/fixtures/slice-3-piece-0/validate-fixtures.py docs/fixtures/slice-3-piece-0
```

The full raw recordings remain at `fcnest:~/spike-s3/rec-ubuntu`, outside the destroyed spike pool. `rec-ubuntu` also contains the later NixOS probe rows; each row names its probe. CLI downloads were previously checksum-verified, but the Codex sigstore bundle was not cryptographically verified. No provider keys, real subscription credentials, live model calls or new downloads were used in this continuation.
