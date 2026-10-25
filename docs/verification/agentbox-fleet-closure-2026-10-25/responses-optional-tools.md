# Optional tool parameters on Responses

A real built-in coordinator on the real Firecracker canonical machine failed to add top-level tasks. It repeatedly supplied parent 0, -1 and the minimum signed integer; Hearth correctly refused nonexistent parent tasks. The coordinator was cancelled after 14 recorded model calls with zero tasks, fleets or workers admitted. Full first-run journals remain private under `/var/lib/hearth-closure-6101aac8cbb0/first-live-*`.

Hearth sent its optional, nonnullable integer parent schema without an explicit Responses strictness setting. The [official function-calling contract](https://developers.openai.com/api/docs/guides/function-calling) says Responses can normalize omitted strictness into strict schemas, making optional properties required. An otherwise identical bounded live comparison through the owner-selected ChatGPT bridge returned parent 0 when strictness was omitted and omitted parent correctly with `strict: false`; both requests returned HTTP 200. See `live-optional-schema-ab.json`. No proposed tool was executed in that comparison.

The adapter now explicitly sends `strict: false` with the unchanged host schema. Runtime argument validation, approval, task identity and authorization continue to apply. This preserves Hearth's omission semantics without changing every tool to accept null.

A public HTTP-boundary regression uses the real OpenAiResponsesModel against an external mock provider, and owns/joins its server. The corrected test executed once and failed before the production fix (missing strict field versus false). The initial test draft did not compile because ToolDefinition is not deserializable; that error is not the red proof. The fixture now uses the public type through a direct dev dependency. After the fix the full provider crate passed 46 tests (18 unit, 9 adapter, 14 OpenAI, 1 new regression, 4 transport); documentation selected zero examples and is not additional test coverage.

The composed live retry remains a separate acceptance gate.
