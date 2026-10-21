# Each mutant: name, file, old, new, test args, text the run must show.
V = "crates/hearth-host/src/vsock.rs"
VS = ["-p", "hearth-host", "--test", "vsock"]


def failed(test):
    return f"test {test} ... FAILED"


MUTANTS = [
    ("no-short-path", V,
     "    if path.as_os_str().len() <= SOCKET_PATH_MAX {",
     "    if true {",
     VS + ["a_jailed_machine_with_the_longest_name_is_reached_through_its_jail_root"],
     failed("a_jailed_machine_with_the_longest_name_is_reached_through_its_jail_root")),
    ("no-short-path-plain", V,
     "    if path.as_os_str().len() <= SOCKET_PATH_MAX {",
     "    if true {",
     VS + ["a_socket_path_too_long_for_an_address_is_reached_through_its_directory"],
     failed("a_socket_path_too_long_for_an_address_is_reached_through_its_directory")),
    ("always-suggests-stopped", V,
     '            _ => "",',
     '            _ => " (is the machine running?)",',
     VS + ["only_a_missing_or_refusing_socket_suggests_the_machine_is_stopped"],
     failed("only_a_missing_or_refusing_socket_suggests_the_machine_is_stopped")),
]
