# Sidebar and dark-theme polish deployment

Recorded: 2026-11-01 15:34:01 UTC

- Source commit: `f293667`, preserved at `refs/heads/codex/sidebar-dark-polish`, based on `6e54b7a`. The shared primary checkout and other sessions' changes were left untouched.
- Console archive SHA-256: `fc5ffa9f58a84895d4f71dce093c7be00983947fcd981a4517cf504230c3c814`.
- Served index SHA-256: `c3791a9eeeea17eb0a912e082b86a685e414eecbe8589f6ce8c48458e6470ea5`.
- Target: `/home/cno.guest/hearth-live/console` on the existing Hearth VM; control binary and service configuration unchanged.
- Rollback: `/home/cno.guest/hearth-live/console.prev-sidebar-f293667` retains the preceding console. Existing fingerprinted assets remain available in the new console.
- Verification: typecheck, 79 focused page tests, production build, browser checks for drag-to-collapse before release, restored width, reduced motion, keyboard and mobile behavior, and composer menus/thread creation. The new drag assertion failed against the prior build before the fix. Live readiness and public entry asset returned HTTP 200; the public index matched the hash above.
- Initial local installation using legacy peer resolution omitted `@testing-library/dom`, so typecheck and tests failed; a complete lockfile installation resolved it and checks were rerun successfully. The unrelated CapabilityNotice was excluded.
