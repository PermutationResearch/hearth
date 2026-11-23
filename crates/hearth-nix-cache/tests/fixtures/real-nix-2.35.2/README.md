# What real Nix wrote

Made on 2026-11-05 on aarch64-darwin with Nix 2.35.2, so the tests check this crate
against files it did not produce:

```bash
nix-store --generate-binary-cache-key hearth-fixture-1 sk pk
OUT=$(nix-build --no-out-link drv.nix | tail -1)
nix --extra-experimental-features nix-command copy \
  --to "file://$PWD/plain?compression=none&secret-key=$PWD/sk" "$OUT"
nix --extra-experimental-features nix-command copy \
  --to "file://$PWD/xz?compression=xz&secret-key=$PWD/sk" "$OUT"
```

- `drv.nix` makes four paths. `src` is content-addressed, so it has a real `CA:` line.
  `multi` has several references and refers to itself.
- `plain/` is the signed cache. `xz/` keeps only the narinfos, for the refusal of
  compressed caches.
- `trusted.pub` is `pk`. The secret key was never added here and is not needed.
- `plain/` also held empty `log/` and `build-trace-v2/` directories. Git cannot store an
  empty directory, so `tests/common/mod.rs` recreates them in every copy.
- Regenerating gives new signatures and, on another system, new store paths, so the
  constants in `tests/common/mod.rs` and `tests/properties.rs` would change too.
