# UI profile v1

A UI profile changes presentation of an existing Hearth thread. It does not select an execution provider, run an executable, change machine access, approve a tool, or authorize spending. Runtime and approval controls sit outside its layout.

The TypeScript validator is `web/console/src/harness/profile.ts`; the matching Rust validator is `crates/hearth-control/src/ui_profiles/profile.rs`. Both reject unknown fields. Bundled profiles are Hearth, ChatGPT style, Claude style, and Workbench. These are Hearth presentations, not integrations with those companies' products.

```json
{
  "schemaVersion": 1,
  "id": "research",
  "name": "Research",
  "layout": {
    "kind": "column",
    "children": [
      {"kind": "slot", "slot": "conversation", "weight": 8},
      {"kind": "slot", "slot": "composer", "weight": 2}
    ]
  },
  "appearance": {
    "palette": "paper",
    "density": "comfortable",
    "replyWidth": 720
  },
  "renderers": {
    "tool": "compact",
    "messages": "plain",
    "artifact": "inline"
  }
}
```

- `id`: 1–64 lowercase letters, digits or hyphens, starting with a letter or digit. `name`: nonblank, at most 100 characters.
- Layout nodes: `row`, `column`, `tabs`, `drawer`, or `slot`. Containers have nonempty `children`; tabs and drawers accept slot children. At most 40 nodes and depth 8. Optional `weight` is finite, greater than zero and at most 100.
- Slots: `conversation`, `composer`, `artifacts`, `changes`, `usage`, `tool-details`. Each is unique; conversation and composer are required outside optional tabs/drawers.
- Appearance: palette `graphite` or `paper`; density `comfortable` or `compact`; integer reply width 480–1600.
- Renderers: tool `compact` or `expanded`; messages `plain` or `bubbles`; artifact `inline` or `panel`. When there is no artifacts slot, reports remain inline.

Slots keep a stable React identity while layout positions change. Switching profiles preserves the draft and existing thread subscription. The phone layout stacks optional panels and keeps Send reachable; it need not copy desktop geometry.

## Persistence and authoring

Existing signed-in APIs and origin/CSRF rules apply:

| Method and path | Contract |
| --- | --- |
| `GET /api/v1/ui-profiles` | `{profiles:[{revision,profile}]}` for the authenticated person |
| `POST /api/v1/ui-profiles` | Validate a profile and create an immutable personal revision |
| `GET /api/v1/me/ui-preferences` | `{profile_id,revision}` |
| `PUT /api/v1/me/ui-preferences` | Select an owned revision; null revision is valid only for a bundled profile |

The client falls back to a labeled personal browser preference only on a 404 from an older backend. Other save/load failures remain visible. Import, export, preview, apply and restore use the same validator.

Describe-an-interface authoring sends a visible normal thread turn through the existing provider. This can incur the normal model charge. Its request identity and completed turn must match before parsing a proposed profile. The proposal is a preview until the person applies it; model text cannot carry authority or execute UI code. Authoring is available only when the existing thread can accept a new turn.

This contract is a finite component grammar. Arbitrary HTML, JavaScript, remote components and new execution harnesses are outside v1.
