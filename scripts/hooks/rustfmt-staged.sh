#!/bin/sh
# Check each Rust file pre-commit passes in, and only that file.
#
# `rustfmt --check path.rs` follows `mod x;` declarations into child files, so
# staging `src/lib.rs` would fail on every unformatted module in the crate.
# Feeding the file through stdin stops the recursion. `--check` always exits 0
# on stdin, so compare the formatted output with the file instead.

crate_edition() {
  python3 - "$1" <<'PY_EDITION'
import pathlib
import sys
try:
    import tomllib
except ImportError:
    try:
        import tomli as tomllib
    except ImportError:
        print("rustfmt: Cargo edition resolution requires Python 3.11+ or tomli", file=sys.stderr)
        sys.exit(1)

source = pathlib.Path(sys.argv[1]).resolve()
manifest = next((parent / "Cargo.toml" for parent in source.parents if (parent / "Cargo.toml").is_file()), None)
if manifest is None:
    print("2021")
    sys.exit(0)
try:
    package = tomllib.loads(manifest.read_text()).get("package", {})
    edition = package.get("edition")
    if isinstance(edition, str):
        print(edition)
    elif isinstance(edition, dict) and edition.get("workspace") is True:
        workspace_path = package.get("workspace")
        candidates = [(manifest.parent / workspace_path).resolve()] if isinstance(workspace_path, str) else [manifest.parent, *manifest.parent.parents]
        for parent in candidates:
            root_manifest = parent / "Cargo.toml"
            if not root_manifest.is_file():
                continue
            root = tomllib.loads(root_manifest.read_text())
            if "workspace" in root:
                inherited = root["workspace"].get("package", {}).get("edition")
                if not isinstance(inherited, str):
                    raise ValueError("workspace.package.edition is missing")
                print(inherited)
                break
        else:
            raise ValueError("edition.workspace has no workspace root")
    else:
        print("2021")
except (OSError, ValueError) as error:
    print(f"rustfmt: cannot resolve edition for {source}: {error}", file=sys.stderr)
    sys.exit(1)
PY_EDITION
}

status=0
for file in "$@"; do
  edition=$(crate_edition "$file") || { status=1; continue; }
  # shellcheck disable=SC2094 # both sides only read the file
  if ! rustfmt --edition "$edition" --emit stdout <"$file" 2>/dev/null | cmp -s - "$file"; then
    printf 'rustfmt: %s is unformatted or does not parse.\n' "$file" >&2
    # Whether HEAD's copy was clean decides what a whole-file rewrite would
    # touch. In this shared checkout it can also rewrite other sessions' hunks.
    head_copy=$(mktemp "${TMPDIR:-/tmp}/rustfmt-head.XXXXXX")
    file_dir=$(dirname "$file")
    if ! git -C "$file_dir" rev-parse --is-inside-work-tree >/dev/null 2>&1; then
      printf '  Format only lines you changed, or the whole file if you wrote all of it.\n' >&2
    elif git -C "$file_dir" show "HEAD:./$(basename "$file")" >"$head_copy" 2>/dev/null; then
      if rustfmt --edition "$edition" --emit stdout <"$head_copy" 2>/dev/null | cmp -s - "$head_copy"; then
        printf '  HEAD'"'"'s copy is formatted, so the problem is in uncommitted edits.\n' >&2
        printf '  If every uncommitted hunk in it is yours (git diff HEAD -- %s), format the file:\n' "$file" >&2
        printf '    rustfmt --edition %s --emit stdout < %s > %s.fmt && mv %s.fmt %s\n' \
          "$edition" "$file" "$file" "$file" "$file" >&2
        printf '  Otherwise format only your own hunks by hand.\n' >&2
      else
        printf '  HEAD'"'"'s copy is already unformatted, so formatting the whole file would\n' >&2
        printf '  rewrite lines this change never touched. Format only your own hunks by hand.\n' >&2
      fi
    else
      printf '  The file is new, so formatting all of it is safe:\n' >&2
      printf '    rustfmt --edition %s --emit stdout < %s > %s.fmt && mv %s.fmt %s\n' \
        "$edition" "$file" "$file" "$file" "$file" >&2
    fi
    rm -f "$head_copy"
    status=1
  fi
done
exit "$status"
