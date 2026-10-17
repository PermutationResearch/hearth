# hearth-agent-provider-http

Host-selectable HTTP model adapters for the provider-neutral HSM agent
transport.

The crate exposes five paths behind the same `Model` contract:

- `OpenAiCompatibleModel` for OpenAI, OpenRouter, and compatible gateways;
- `OpenAiResponsesModel` for OpenAI Responses API models such as GPT-6 Astra;
- `AnthropicModel` for the Anthropic Messages wire format;
- `LocalHttpModel` for keyless llama-server, vLLM, LM Studio, and compatible local servers;
- `GenericHttpModel<C>` for an embedder-supplied bounded JSON codec.

One shared HTTP module owns redirect refusal, request/response limits,
credential headers, idempotency keys, optional evidence journaling, and
fail-closed boundary classification. Codecs only encode and decode wire
formats. Retry authority and ambiguous-outcome reconciliation remain in
`hearth-agent-transport`.

The shared module sits above one small `StreamingHttpTransport` seam:

- `native-http` (default) uses Reqwest with rustls and ring.

Hearth builds only the native adapter (reqwest with rustls and ring). The
Company OS original also had browser Fetch and WASI adapters; they were
left out of the lift (see `crates/agent/PROVENANCE.md`).

Construction performs no network or filesystem I/O. The first socket is
opened only when the accepted turn calls the selected model.

## GPT-6 Astra

GPT-6 Astra uses the Responses API adapter rather than the legacy Chat
Completions adapter. Configure it explicitly so the request includes a
non-`none` reasoning effort and does not send unsupported sampling controls:

```rust
let config = OpenAiResponsesConfig::new(
    "https://api.openai.com/v1",
    "gpt-6-astra",
    Duration::from_secs(120),
)
.with_api_key(Some(api_key))
.with_reasoning_effort("high");
let model = OpenAiResponsesModel::new(config)?;
```

Keep existing `OpenAiCompatibleModel` callers on Chat Completions until their
provider explicitly supports the Responses wire format. The Astra adapter
maps developer/user/assistant history, function tools, function-call output,
streamed text, streamed tool arguments, and token usage into the shared agent
transport types.
