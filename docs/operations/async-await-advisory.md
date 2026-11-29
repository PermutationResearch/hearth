# Sequential await advisory

The pre-commit wrapper prints possible opportunities to overlap adjacent asynchronous calls. It never rewrites files or fails a commit for a candidate. Findings are prompts for review, not proofs that concurrency is safe: check side effects, ordering, rate limits, error propagation and cancellation before choosing `tokio::join!`, `tokio::try_join!` or `Promise.all`. In particular, concurrent operations can start work that the sequential version would not start after an error.

Run it on selected files from the Hearth root:

```sh
node scripts/async-await-advisory.mjs path/to/file.rs path/to/file.ts
```

The commit hook receives changed files, and examines whole files rather than only changed lines. Documentation and generated evidence under `docs/` are excluded by the hook. The TypeScript check uses the console's installed TypeScript 7 parser; if it is unavailable or a file cannot be inspected, the advisory says so without blocking a commit. Rust-only checks do not require the TypeScript package.

The Rust rule is a conservative lexical heuristic: it only examines adjacent single-line `let name = call(...).await;` or `.await?;` bindings, skipping pairs that reference the first name or use an explicit mutable borrow. It does not resolve names, types, aliases, macros or effects. The TypeScript rule uses the AST to examine adjacent single-variable declarations whose initializers directly await calls; it skips pairs when the second call references the first binding. It does not infer effects or aliasing. Multi-line Rust statements, assignments, expression statements, loops and calls separated by other statements are not covered. No result means only that these patterns were not reported.

When sequencing is intentional, add `// async-await-sequential-ignore` to either binding line or the line immediately before the first binding. Prefer adding a short reason after the marker. Run the regression tests with `node --test scripts/async-await-advisory.test.mjs`.
