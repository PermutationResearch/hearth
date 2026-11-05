# Script protocol fuzz run, 2026-11-03

On macOS ARM64, the `script_protocol` libFuzzer target ran with seed `384527`
and `-max_total_time=20` using a disposable copy of the four checked-in seeds.
It completed 162,970 executions in 21 seconds with no reported failure.
The external `atos` symbolizer failed to start, so any crash stack would have
had limited symbolization. The disposable corpus and artifact directories
were under `/private/tmp/hearth-script-fuzz-qualification`.

The target checks string literal round trips against JSON escaping, fuel
boundaries, response validation, and deterministic machine execution and
snapshot bytes. This bounded fuzz run does not establish completeness or
production guest isolation.

The dirty checkout was based on `96164af90ef3d8604bc3520803d97caed405afa5`.
The fuzz target SHA-256 was
`95df10414bdfa7077284261ff3a765124d648899f33c364edda1fca07d6db7da`;
`experiments/hearth-script/src/protocol.rs` was
`e358c8aaf58dce9eedd79b2329613039181274b75e382e39fb675ef32f62305f`.
