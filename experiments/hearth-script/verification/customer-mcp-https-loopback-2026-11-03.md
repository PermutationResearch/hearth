# Customer MCP flow over loopback HTTPS — 2026-11-03

The `customer_script_approves_and_calls_mcp_over_verified_https` test passed
against a local MCP fixture behind a TLS proxy. It used an ephemeral test CA,
the scoped MCP gateway, a synthetic model, the test runner surrogate and a
disposable PostgreSQL database. The server saw no tool call before approval,
one call after approval, and a journaled result; the bearer token was absent
from the recorded events. This is not a production MCP server or guest image.

The companion HTTPS transport test rejected an untrusted certificate and a
hostname mismatch before the HTTP fixture received a request, then completed
discovery and a tool call when explicitly given the temporary CA. Certificate
and hostname verification remained enabled. The additional test CA is only
exposed by the `synthetic-provider` feature; production configuration still
uses the platform trust store. All 13 local MCP transport tests passed.

SHA-256 identities:

- Transport source: `ceafb4ac7cacbba8bac7c5799156c1bb3d203f866f8b0b35324764d0cde8da20`
- Transport test source: `6668ff4762c1d503afadbb9feb2c225c08e7ac6e9db6046efc3bbfe643881b74`
- Customer test source: `539329e9451de18dff48ce0eafe6982404345aad1f71dd3613f82d4a19c493b0`
- TLS fixture source: `3e903916ee4db87e015a7f53dacbf5624d88cb06eb88075119d9dcdefdbe98fd`
- TLS proxy source: `ef583e6aedfadbaea9be28aeea10b19fbfafee482cd52037dc9bab54e73d0732`
- Customer test binary: `78597e617256c23122c997efcd95ec8ff1cee420f81410cf304262610ecbb702`
- Transport test binary: `1a4a765f819ce580f7431cbd533ab3ddabc297a0f7add4b74d6dc41c07b6b541`

An offline Nix dry run of the opt-in ARM64 image reported 2,580 derivations to
build. This Mac reported no configured Linux builder and approximately 2.3 GiB
free. No image build or boot was performed. The dry-run input used a previously
built runner and does not establish the identity of a future image. A real
HTTPS service, production guest image and physical-host qualification remain
outstanding.
