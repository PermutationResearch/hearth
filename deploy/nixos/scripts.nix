# The recovery scripts from scripts/, installed with the tools they call on
# their PATH. Each wrapper keeps its .sh name, because the scripts find each
# other next to themselves.
{
  # The repository's scripts/ directory.
  src,
  lib,
  stdenvNoCC,
  makeWrapper,
  bash,
  coreutils,
  util-linux,
  gnugrep,
  gnused,
  gawk,
  findutils,
  gnutar,
  diffutils,
  python3,
  gnupg,
  zstd,
  rsync,
  openssh,
  postgresql,
  zfs,
  procps,
}:
let
  names = [
    "hearth-backup"
    "hearth-restore"
    "hearth-snapshots"
    "hearth-replicate"
    "hearth-wal-archive"
    "hearth-pg-basebackup"
    "hearth-pitr-restore"
    "hearth-offsite"
  ];
  path = lib.makeBinPath [
    bash
    coreutils
    util-linux
    gnugrep
    gnused
    gawk
    findutils
    gnutar
    diffutils
    python3
    gnupg
    zstd
    rsync
    openssh
    postgresql
    zfs
    procps
  ];
in
stdenvNoCC.mkDerivation {
  pname = "hearth-scripts";
  version = "0.1.0";
  # The whole (small) directory; only the scripts below are installed.
  inherit src;
  nativeBuildInputs = [ makeWrapper ];
  buildInputs = [ bash ];
  dontBuild = true;
  installPhase = ''
    runHook preInstall
    mkdir -p $out/libexec/hearth $out/bin
    for name in ${lib.concatStringsSep " " names}; do
      install -m 0755 "$name.sh" "$out/libexec/hearth/$name.sh"
      makeWrapper "$out/libexec/hearth/$name.sh" "$out/bin/$name.sh" --prefix PATH : ${path}
    done
    patchShebangs $out/libexec/hearth
    runHook postInstall
  '';
  meta.description = "Hearth backup, replication and point-in-time recovery scripts";
}
