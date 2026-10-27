# Workspace navigation, tasks and knowledge UX — 2026-10-26

Local qualification passed: 453 tests across 52 console files, application and
browser-test TypeScript, and a production console build. A follow-up keyboard regression also failed before fixing focus on reopen.
The three navigation/
board regressions failed against the old implementation; six AI workflow cases
failed before implementation and then passed (the read-only case already passed).

Build, Knowledge and Manage fold independently with persisted browser preferences.
The desktop sidebar closes and reopens with focus restoration. Mobile retains its
modal drawer, Escape, focus return and background inertness. Task numbers no
longer shrink into separate lines; empty columns are optional. Stopped claims
say Needs attention and explain why. Existing tasks and claims are not rewritten.

Notes, Skills and Rules explain their purpose and scope in plain language, with
manual fields and technical help available by disclosure. Explicit Draft with AI
starts an ordinary builtin-provider conversation in Ask mode with a 20,000-token
thread budget. Existing model, tool approval and budget behavior applies; this
is not a separate model runtime or a guaranteed dollar-spend ceiling. Drafts
remain in conversation history and offer open/stop controls. No call starts on
page load. Personal-note drafting identifies the team conversation used; the
note still saves through the personal endpoint.

Only a completed turn with readable typed JSON can fill the editable form, on
Review draft. The person must then explicitly save through the existing note,
skill or rule API. Existing validators, role checks, skill evaluation/publication
gates and note proposals remain. Rule review describes matching scope before
save. Generated content is unverified, and may need correction or evaluation.

Tests cover all three AI review/edit/save paths, no automatic knowledge writes,
personal scope, member permissions, cancellation, malformed replies, failed-turn
partial output and stream disposal. Fixture-controlled external HTTP/SSE seams
were used. Existing React key, jsdom canvas and Vite chunk-size warnings remain.
No Rust, schema, runtime configuration, model routing or credentials changed.
Full Rust/native guest suites were not rerun for this frontend-only change.

At qualification time, the Mac had rebooted and the live VM's automatic start
was stuck waiting for SSH. Deployment and real-model UI verification are pending
recovery of that existing instance at the same access address. No live knowledge
or approval policy has been written by the verification workflow.

Browser checks on labeled local fixtures passed section folding/reload retention,
desktop close/reopen, phone drawer focus return and a 375px layout with no
horizontal overflow. A simulated completed reply opened and focused the editable
note without saving it. This is browser presentation evidence, not a live-model
quality result. Final focus/copy changes again passed all 453 tests and TypeScript.
