# Tool schemas that grammar engines refuse (2026-10-20)

**Found by** running Hearth against a real self-hosted engine: llama.cpp
`llama-server` build 9910, `--jinja`, serving the `qwen2.5:1.5b` GGUF
already in Ollama's store. llama.cpp is one of the engines
`scripts/live-thread.sh` lists. Every turn's model call failed. The server
logged two errors:

> parse: error parsing grammar: number of repetitions exceeds sane defaults

> number of rules that are going to be repeated multiplied by the new
> repetition exceeds sane defaults

llama.cpp compiles a tool schema into a grammar.

- **Large bounds.** `maxLength` values of 20,000 (`message`, `task`) and
  524,288 (`html`) exceed its repetition limit.
- **Nested bounds.** These multiply. The plan tool has 12 phases of 100
  tasks of 500-character texts.
- **The effect.** Every request carrying Hearth's tools was refused, so
  self-hosted llama.cpp models could not run a turn at all. The compressor,
  which sends no tools, worked.

## The change

`tools::definitions`, which every model-facing tool definition passes
through (built-in and extra), now sends `portable_schema(parameters)`.

- **What moves.** Every `maxLength` and `maxItems` goes into the property's
  description: "At most 524288 characters." or "Why. (at most 20000
  characters)". Everything else is kept.
- **Why nothing is lost.** The bounds were only hints. Hearth never
  validated tool arguments against these schemas; its limits are enforced
  in code (for example `renders::MAX_HTML_BYTES`).
- **Hosted APIs.** Anthropic and OpenAI (non-strict) do not enforce these
  keywords either, so the text carries the same guidance.

## Results

- **Tests:** `tests/tool_definitions.rs`, 2/2.
  - No built-in definition sent to a model has a `maxLength` or `maxItems`.
  - Every tool whose schema declares bounds still says "at most".
  - The transform keeps everything else.
- **Red proof:** sending `s.parameters` unchanged fails the first test
  ("bounds sent to a model"). `mutants.json` has the result.
- **Real engine.** Before the change, all 6 turn calls failed on
  llama.cpp. After it, all 6 succeeded. See M3 in
  [optchat-journal](../optchat-journal-2026-10-20/README.md).

## Not covered

- **Other engines.** vLLM's guided decoding and Ollama were not run.
  Ollama does not constrain decoding with the schema.
- **Other grammar-hostile keywords.** Constructs such as `pattern` are not
  in Hearth's built-in tools. An extra tool that uses them could still fail
  on a grammar engine.
