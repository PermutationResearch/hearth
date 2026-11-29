# djs license request (draft)

**Status:** draft, unsent, on hold. 2026-11-04. Not needed unless the language-fit
slice in `hearth-script-code-mode.md` reopens djs.

Hearth is evaluating [djs](https://github.com/earendil-works/djs) as the Code
Mode engine. The repository has no `LICENSE` file (`/LICENSE` is HTTP 404) and
GitHub reports no license, so we cannot vendor it, pin it as a dependency, or
redistribute a build. The pinned commit has been built in a throwaway directory
only.

## Ask

1. The license you intend for djs (SPDX), or a written grant.
2. Permission to redistribute a pinned source snapshot and the built
   `djs_wasm.wasm` / `djs-dump.wasm` inside a source-available product.
3. Whether the grant is compatible with our rider
   (`LicenseRef-MIT-OpenAI-Anthropic-Rider`) and auditable-source policy; if
   not, an exception.
4. Required attribution/NOTICE text.
5. Any CLA or contribution policy.

## Context

- Pin: `bbedaf6595977278849d51c86a5110b4d9728baf` (2026-11-04).
- `djs_wasm.wasm` 1,033,002 bytes, SHA-256
  `718f56a7e481dd8e59da3b70cbdf0c1f1638e4c263c079a698c1c6dc04a1b9ff`.
- `djs-dump.wasm` 1,664,643 bytes, SHA-256
  `767b2de093dd1cbfeae22475ef8c4ac6ad8a848d89ac3615c9fd14d4989bf5b3`.
- No djs code is in the Hearth tree.

## Draft message

Subject: License for djs

Hello,

Hearth (hearth.sh) is evaluating djs as the engine for model-written Code Mode
scripts. We would like to pin a commit and redistribute a build of
`djs_wasm.wasm` and `djs-dump.wasm` inside our source-available product, with
attribution.

The repository currently has no LICENSE file and GitHub reports no license, so
we cannot do that yet. Could you tell us the intended license (or grant one),
whether redistribution of the built wasm modules is permitted, and what
attribution you require? If the license cannot be compatible with our rider, is
an exception possible?

Thank you.
