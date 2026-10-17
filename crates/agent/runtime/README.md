# hearth-agent-runtime

Surface-neutral session API over `hearth-agent-core`.

It owns the mechanics every supported embedder must share: prompt acceptance,
ordered event observation, cancellation that drains through a terminal event,
and agreement between the driver-owned terminal and typed turn result.

It does not own providers, tools, context, memory, persistence, governance,
tenancy, credentials, stores, HTTP, or product policy. Those concerns remain in
the executor and composition layers supplied by each embedder.
