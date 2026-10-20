# Each mutant: name, file, old, new, cargo test args, text the run must show.
MUTANTS = [
    ("port-released-while-starting", "crates/hearth-control/tests/common/sshd.rs",
     "        race(addr);\n",
     "        drop(listener);\n        race(addr);\n        let listener = TcpListener::bind(addr).unwrap();\n",
     ["--test", "test_sshd_fixture"],
     "test nobody_can_take_the_port_before_the_fixture_serves_it ... FAILED"),
]
