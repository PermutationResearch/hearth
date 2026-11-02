# Sidebar and composer console deployment

Recorded: 2026-11-01 14:54:38 UTC

- Source commit: `6e54b7a`, preserved at `refs/heads/codex/sidebar-composer-deploy`. The primary checkout remains on its existing branch with other sessions' changes untouched.
- Console archive SHA-256: `6e6bc4b5c66b302a89a5829b401acf6bbfa6b41089bec21babd98170f59420ff`.
- Served index SHA-256: `7ee34802580b2e4b26aac46688b5b57870321a22fc81b735c6cf46f55d092cd3`.
- Target: `/home/cno.guest/hearth-live/console` on the existing Hearth VM. The control binary and service configuration were not changed.
- Rollback: `/home/cno.guest/hearth-live/console.prev-sidebar-6e54b7a` retains the preceding console. Existing fingerprinted assets were retained in the new console for open sessions.
- Verification: UI typecheck, 79 focused page tests, production build, browser checks for sidebar drag/collapse/reopen/keyboard/mobile and composer menus/thread creation; live readiness HTTP 200 and the public page served the index hash above. The previous isolated version also passed the full suite of 535 tests.
- The other session's unverified CapabilityNotice was excluded from this deployment. It separately passed typecheck only.
