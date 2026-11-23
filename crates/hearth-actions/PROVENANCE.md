# Provenance

This crate is a Rust implementation of the protocol in GitHub's Go client,
[`actions/scaleset`](https://github.com/actions/scaleset) (MIT), read at commit
`258f2c7be665e8648fa68a3f41d0afc0d2f03963`. GitHub calls that client a public
preview, and it is the protocol's reference. Update the commit here and in
`conformance/go.mod` together when re-reading it.

## Deliberate differences from the Go client

| Go client | This crate | Why |
| --- | --- | --- |
| App, custom JWT signer or personal access token | App key only | Hearth does not hold personal tokens |
| Enterprise scope | Refused | GitHub Apps cannot be used at enterprise level |
| Job messages grouped by type | One ordered list of events | Keeps the order GitHub sent |
| `Retry-After` as seconds or an HTTP date | Seconds only; a date falls back to backoff | GitHub's documented form is seconds |
| Certificate errors are not retried | Retried like other transport errors | Costs a short wait and no wrong outcome |
| Caller-tunable retry hooks, rate limit rules, HTTP client | One fixed policy | Nothing in Hearth needs them yet |

Go's `encoding/json` matches field names case-insensitively and treats `null` as
absent. Serde does neither, so responses go through `wire::decode`, which keeps
that behaviour. Without it, a casing difference on GitHub's side would fail here
and not in the reference client.

## Conformance

`conformance/main.go` runs the Go client against a local stand-in and records each
request it sends, in `tests/fixtures/go-wire.jsonl`. `tests/conformance.rs` makes
the Rust client send the same requests. To re-record:

```sh
bash crates/hearth-actions/conformance/record.sh
```
