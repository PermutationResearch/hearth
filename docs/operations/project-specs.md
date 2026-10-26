# Project specifications

Hearth reads project intent from code-adjacent `SPEC.md` files and Markdown
files under `docs/specs/`. Specifications stay with the code and work without a
new database, model, service or project executable.

Each file starts with TOML frontmatter delimited by lines containing `+++`:

```markdown
+++
id = "login"
type = "feature"
title = "People can sign in"
status = "draft"
parent = "application"
depends_on = ["accounts"]
tags = ["identity"]
+++
# Sign in

Describe intent, acceptance criteria, constraints and open questions here.
```

`id`, `type`, `title` and `status` are required nonempty strings of at most
256 UTF-8 bytes. `parent` is optional; `depends_on` and `tags` default to empty
arrays, each with at most 64 values of at most 256 bytes. Values cannot contain
control characters. Unknown metadata keys are diagnostics. Types, statuses and
tags are project-defined strings. IDs are case-sensitive. Markdown after the
closing delimiter is retained exactly, including whitespace. SHA-256 identifies
the complete original UTF-8 file, including frontmatter.

Duplicate IDs, missing parents/dependencies, parent/dependency cycles and invalid
metadata appear in `issues`. A malformed document remains in `sources` with its
original path and contents; it cannot silently disappear from the snapshot.
A successful refresh can therefore have validation issues. `spec_validate`
returns `valid: false` for that snapshot.

## Refresh and retained reads

`spec_refresh {}` explicitly scans the thread's fixed working directory through
its admitted machine-command boundary. It does not accept another path. The
control plane parses TOML, computes hashes and validates the graph. It validates
the complete resulting snapshot again before retaining `specs.snapshot` and
replaces the model-facing refresh output with a short receipt. Failed scans do
not replace the last retained snapshot.

The agent's `spec_list {}`, `spec_get {"id":"login"}`,
`spec_search {"query":"identity"}`, `spec_graph {"id":"login","depth":2}`
and `spec_validate {}` tools read only the latest retained snapshot. They do not
wake or access the machine. Graph traversal follows incoming and outgoing parent
and dependency edges, defaults to four hops and accepts depths from 0 through
16. Omit `id` for the whole graph. Search matches IDs, titles, Markdown bodies
and tags case-insensitively. Unknown arguments are refused. Duplicate IDs make
`spec_get` and rooted graph requests ambiguous and are refused.

The snapshot is intentionally retained rather than live: call `spec_refresh`
after editing project files. With no retained snapshot, local tools explicitly
request a refresh instead of accessing the machine themselves.

`GET /api/v1/threads/{id}/specs` requires ordinary thread view access and returns
`{"snapshot":null}` before a refresh. Otherwise `snapshot` contains `seq`, Unix
seconds `at`, nullable `byPerson` and the validated `snapshot` document.
`POST /api/v1/threads/{id}/specs/refresh` requires a person with editor access
(`RefreshChanges`), executes with that person's machine access, closes its
session before propagating command errors, and appends the validated snapshot.
The POST returns the created journal event. Viewers can read the retained data
without opening SSH or waking a stopped machine.

## Explicit limits and discovery

A scan admits at most 64 files, 32 KiB per file, 128 KiB total original file
content, 512 bytes per relative spec path, 20,000 directory entries and 32
nested directory levels. The fixed timeout is 30 seconds. Any exceeded bound,
invalid UTF-8, NUL bytes in source content, traversal/read error or concurrent
conversion to an unreadable file fails the entire refresh with a diagnostic. No partial JSON success is
emitted. Encoded scanner output is capped at 1 MiB and the validated snapshot
at 2 MiB, including JSON escaping and copies of source/Markdown content. An
encoded-size bound can reject input even when its raw content fits.

The scanner skips symlinks and nonregular files. Directory/file opens reject
symlink substitutions. It skips `.git`, `.hg`, `.svn`, `node_modules`, `vendor`,
`target`, `build`, `dist`, `.venv`, `venv`, `__pycache__`, `.cache`, `.next`,
`.turbo`, `scratch`, `.scratch`, `tmp`, `.tmp` and `.hearth` directories.
It runs fixed Python code with `python3 -I`, imports only the standard library,
and runs no project hooks, filters, imports, Git commands or project programs.
The remote environment must provide Python 3. It reads filesystem content as it
exists during the scan; this is not a transactional filesystem snapshot.

Transport completion must report status zero with no timeout, cancellation,
dropped bytes or stderr. Rust validates all raw paths, count/byte limits and
source-derived fields before retention. The stored format is
`hearth.specs.v1`; it includes nodes, issues, original sources, file/byte counts
and `truncated:false`. A truncated or forged snapshot is refused.
