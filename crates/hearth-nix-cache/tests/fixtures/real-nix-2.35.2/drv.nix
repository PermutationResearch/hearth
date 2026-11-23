# Real store paths for hearth-nix-cache's fixture. `multi` has several references and
# refers to itself, so the sorted references in a signature are exercised. `src` is a
# content-addressed path, so real `CA:` and unsigned-by-default handling are exercised.
let
  sys = builtins.currentSystem;
  mk = name: attrs: script: derivation ({ inherit name; system = sys; builder = "/bin/sh"; args = [ "-c" script ]; } // attrs);
  src = builtins.toFile "hearth-fixture-src" "source\n";
  dep = mk "hearth-fixture-dep" { } "echo dependency > $out";
  top = mk "hearth-fixture-top" { inherit dep; } "echo $dep > $out";
in mk "hearth-fixture-multi" { inherit dep top src; } "echo $dep $top $src $out > $out"
