# The session look: palette, workstream chips, waits on you, status line, 2026-11-01

The owner asked for Hearth's chat to take the colours and ideas of a
reference screenshot, and agreed to this reading of five studies:

| Idea | Why |
| --- | --- |
| Navy-graphite base, slate lines, blue for progress and send, violet only for what waits on the person | Attractive interfaces are judged easier to use (Kurosu & Kashimura, 1995) |
| A stable tint per workstream (subagent), the same everywhere | Colour and recognisable features make a view memorable (Borkin et al., 2013) |
| Every tint and badge also carries words and a glyph | Redundant cues help recognition and recall (Borkin et al., 2015); colour is never the only signal |
| One quiet status line under the composer; nothing pops up | Interruptions cost stress and effort (Mark, Gudith & Klocke, 2008); people value passive awareness (Iqbal & Horvitz, 2010) |
| "Waits on you" gathered: this thread's approvals plus subagents waiting, on the status line and the Agents rail count | The one thing that should take attention, in one place |

## What changed

- **Palette** (`src/styles.css`): dark tokens retuned to navy graphite
  (`--bg` #0f1218, `--card` #161b23, slate-tinted borders), `--accent` and
  `--working` blue (#3b82f6 / #60a5fa), new `--waiting` violet (#a78bfa,
  #6d28d9 in light) with its wash. Light theme takes the same blue.
- **Workstream chips** (`src/session/chips.tsx`): `chipTone(key)` (FNV-1a,
  one of the eight chart colours) and `Chip`; `WaitsOnYou` with a hand glyph.
- **Agents tab**: each subagent is a row with its state glyph, a tinted chip
  (tone from its id), "waits on you" or its state, and tokens; the rail's
  Agents icon counts subagents waiting on the person.
- **Status line** (`src/session/StatusBar.tsx`): waits on you (or "Nothing
  waits on you"), state, context share of the last request with a small
  meter, tokens, Live or Reconnecting. Not a live region; it moves no focus.
- `useThreads` no longer asks for a deleted machine's threads.

## Evidence

On hearthtest, from this branch's working tree:
- `tsc --noEmit` (app and e2e) clean.
- vitest 64 files, 532 tests passed; new: `tests/session.test.tsx` (3: a tint
  is stable and the eight spread; chips and badges carry words; the status
  line's states and no live region) and one in `tests/pages.test.tsx` (a
  waiting subagent: rail count 1, status line "1 waits on you", the row's
  badge).
- oxlint 1.90.0 on the changed files: no new warnings (one existing, in
  `src/queries.ts` at an unchanged line).
- `vite build`; red proof `console-question-replaces-approval` caught.
- Screenshots with `../side-panel-2026-10-31/shots.mjs` (updated: on a phone
  the panel opens from Session details, and every tab must show the status
  line): no page errors, no sideways overflow, the conversation wider than
  736 px, every tab, the phone sheet. Here: closed, Files, Agents, Tasks and
  Artifacts at 1440 dark and 1280 light; Files and Agents on a phone.

## Not covered

- Inline progress bars per subagent: a child's task progress lives in its own
  journal, which the parent page does not load.
- The sidebar thread list is unchanged.
- Mocked data only; not run against a live control plane.
