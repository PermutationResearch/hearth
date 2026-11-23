#!/usr/bin/env bash
# Run TLC on a TLA+ spec, from a copy, so its state files and trace specs stay out
# of the tree.
#
#   scripts/tlc.sh docs/formal/ApprovalFlow.tla docs/formal/ApprovalFlow.cfg
#
# Exit status: 0 TLC checked at least one state and found no error; 1 it reported
# an error; 3 it could not run (no Java, the download failed or its hash differs).
# A run that reports no states is not a pass.
#
# TLC is v1.7.4, the newest release not marked a prerelease, pinned by hash. Its
# v1.8.0 and `rolling` tags are prereleases that shared one asset digest on
# 2026-11-05, so the bytes behind them are not fixed. It runs with MSBDiskFPSet,
# the fingerprint set that does not use sun.misc.Unsafe, because the default may
# not start on a current JDK.
#
# Java: JAVA_HOME, then Homebrew's keg-only openjdk, then `java` on PATH. macOS's
# /usr/bin/java is a stub that fails without a JDK, so each is tried by running it.
# TLA_WORKERS sets TLC's workers (default 4).
set -uo pipefail

version="1.7.4"
sha256="936a262061c914694dfd669a543be24573c45d5aa0ff20a8b96b23d01e050e88"
url="https://github.com/tlaplus/tlaplus/releases/download/v${version}/tla2tools.jar"
cache="${XDG_CACHE_HOME:-${HOME}/.cache}/hearth/tla"
jar="${cache}/tla2tools-${version}.jar"

if (($# != 2)); then
  sed -n '2,10p' "$0"
  exit 3
fi
spec="$1"
config="$2"
for file in "${spec}" "${config}"; do
  [[ -f "${file}" ]] || { echo "tlc: no file ${file}" >&2; exit 3; }
done

find_java() {
  local candidate
  for candidate in "${JAVA_HOME:-}/bin/java" /opt/homebrew/opt/openjdk/bin/java /usr/local/opt/openjdk/bin/java java; do
    if "${candidate}" -version >/dev/null 2>&1; then
      printf '%s\n' "${candidate}"
      return 0
    fi
  done
  return 1
}
java_bin="$(find_java)" || {
  echo "tlc: no working Java; on macOS: brew install openjdk" >&2
  exit 3
}

hash_of() { shasum -a 256 "$1" | cut -d' ' -f1; }

if [[ ! -f "${jar}" ]]; then
  mkdir -p "${cache}" || exit 3
  partial="$(mktemp "${cache}/download.XXXXXX")" || exit 3
  if ! curl -fsSL -o "${partial}" "${url}"; then
    rm -f "${partial}"
    echo "tlc: could not download ${url}" >&2
    exit 3
  fi
  mv "${partial}" "${jar}" || exit 3
fi
actual="$(hash_of "${jar}")"
if [[ "${actual}" != "${sha256}" ]]; then
  echo "tlc: ${jar} has sha256 ${actual}, expected ${sha256}; not running it" >&2
  exit 3
fi

work="$(mktemp -d "${TMPDIR:-/tmp}/hearth-tlc.XXXXXX")" || exit 3
trap 'rm -rf "${work}"' EXIT
cp "$(dirname "${spec}")"/*.tla "${work}/" || exit 3
cp "${config}" "${work}/run.cfg" || exit 3

# Through tee, so a run of minutes shows its progress lines as they come.
(
  cd "${work}" &&
    "${java_bin}" -XX:+UseParallelGC \
      -Dtlc2.tool.fp.FPSet.impl=tlc2.tool.fp.MSBDiskFPSet \
      -cp "${jar}" tlc2.TLC \
      -workers "${TLA_WORKERS:-4}" -deadlock \
      -config run.cfg "$(basename "${spec}")" 2>&1
) | tee "${work}/run.log"
status=${PIPESTATUS[0]}
output="$(cat "${work}/run.log")"

# Parse or configuration errors are not findings about the spec.
if grep -Eq 'Parsing or semantic analysis failed|Fatal errors while parsing|TLC threw an unexpected exception|Error: Could not parse|Error: The configuration file' <<<"${output}"; then
  echo "tlc: TLC could not run this spec" >&2
  exit 3
fi
if ((status == 0)) && grep -q 'Model checking completed. No error has been found.' <<<"${output}" &&
  grep -Eq '[1-9][0-9,]* distinct states found' <<<"${output}"; then
  exit 0
fi
if grep -Eq '^Error: (Invariant|Action property|Temporal properties|Deadlock)|is violated' <<<"${output}"; then
  exit 1
fi
echo "tlc: TLC stopped without a verdict (exit ${status})" >&2
exit 3
