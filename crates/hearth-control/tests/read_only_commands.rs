//! Which `bash` commands `ask` mode runs without waiting
//! (`hearth_control::read_only::command`): only those it can prove read.
use hearth_control::read_only;

fn reads(command: &str) {
    assert!(read_only::command(command), "{command:?} only reads");
}

fn waits(command: &str) {
    assert!(
        !read_only::command(command),
        "{command:?} may change something, so it waits"
    );
}

#[test]
fn plain_reads_run_unasked() {
    for command in [
        "ls",
        "ls -la src",
        "cat README.md",
        "pwd",
        "head -n 20 src/main.rs",
        "tail -n 5 log.txt",
        "wc -l src/lib.rs",
        "grep -rn TODO src",
        "grep 'two words' notes.txt",
        "grep \"two words\" notes.txt",
        "rg -n needs_approval crates",
        "rg -in needs_approval crates",
        "find . -name '*.rs' -type f",
        "sed -n 10,20p src/lib.rs",
        "sed -n 3p notes.txt",
        "sort -n sizes.txt",
        "sort --reverse --numeric-sort sizes.txt",
        "sort --check sizes.txt",
        "sort --field-separator=, -k2 sizes.txt",
        "uniq -c words.txt",
        "diff a.txt b.txt",
        "du -sh target",
        "file build.sh",
        "base64 key.pub",
        "base64 -D -i key.b64",
        "stat Cargo.toml",
        "echo hello",
        "which cargo",
        "true",
    ] {
        reads(command);
    }
}

#[test]
fn a_chain_reads_only_if_every_command_does() {
    reads("cd src && ls");
    reads("ls | wc -l");
    reads("cat a.txt; cat b.txt");
    reads("ls missing || echo none");
    for command in [
        "ls && rm notes.txt",
        "cat script.sh | sh",
        "pwd; touch here",
        "ls || git push",
    ] {
        waits(command);
    }
}

#[test]
fn shell_that_could_write_run_or_expand_waits() {
    for command in [
        "echo hi > out.txt",
        "ls >> out.txt",
        "cat < in.txt",
        "echo $(rm -rf build)",
        "echo `id`",
        "echo $HOME",
        "echo \"$HOME\"",
        "echo \"a\\b\"",
        "ls *.rs",
        "ls ~",
        "ls {a,b}",
        "ls a\\ b",
        "(ls)",
        "{ ls; }",
        "ls &",
        "cat a.txt & cat b.txt",
        "FOO=1 ls",
        "ls &&",
        "&& ls",
        "ls | | wc",
        "ls\nrm notes.txt",
        "ls # a comment",
        "'' notes.txt",
        "echo 'unclosed",
    ] {
        waits(command);
    }
    waits(&format!("echo {}", "x".repeat(10_000)));
}

#[test]
fn programs_not_known_to_only_read_wait() {
    for command in [
        "rm notes.txt",
        "touch notes.txt",
        "mkdir build",
        "tee notes.txt",
        "python3 tool.py",
        "sh -c ls",
        "xargs rm",
        "env ls",
        "sudo ls",
        "/bin/ls",
        "cargo build",
        "npm test",
        // Repository configuration can make even these run a program.
        "git status",
        "git log -1",
        "git diff",
    ] {
        waits(command);
    }
}

#[test]
fn find_waits_when_it_runs_or_writes() {
    for option in [
        "-exec rm",
        "-execdir rm",
        "-ok rm",
        "-okdir rm",
        "-delete",
        "-fls out",
        "-fprint out",
        "-fprint0 out",
        "-fprintf out %p",
    ] {
        waits(&format!("find . {option}"));
    }
}

#[test]
fn rg_waits_when_it_runs_a_program() {
    for command in [
        "rg --pre=cat x",
        "rg --pre cat x",
        "rg --hostname-bin=whoami x",
        "rg --pr=cat x",
        "rg --hostname=whoami x",
        "rg -z x",
        "rg -iz x",
        "rg -zn x",
        "rg --search-zip x",
    ] {
        waits(command);
    }
}

#[test]
fn base64_waits_when_it_writes() {
    for command in [
        "base64 -o out key",
        "base64 -oout key",
        "base64 --output out key",
        "base64 --output=out key",
        "base64 --out=out key",
        "base64 --outp out key",
        // Short flags group: BSD base64 takes `-Do out` as `-D -o out`.
        "base64 -Do out key",
        "base64 -Dout key",
    ] {
        waits(command);
    }
}

#[test]
fn sed_reads_only_as_a_line_print() {
    for command in [
        "sed -i s/a/b/ notes.txt",
        "sed s/a/b/ notes.txt",
        "sed -n 'p;w copy' notes.txt",
        "sed -n 1p a.txt b.txt",
        "sed -n",
        "sed -n 1,p notes.txt",
    ] {
        waits(command);
    }
}

#[test]
fn sort_waits_when_it_writes_or_runs() {
    for command in [
        "sort -o out in.txt",
        "sort -oout in.txt",
        "sort -ro out in.txt",
        "sort --output=out in.txt",
        "sort --compress-program=gzip in.txt",
        // getopt_long accepts any unambiguous prefix of a long option
        // (security review 2026-11-07): these write a file or run a program.
        "sort --out=out in.txt",
        "sort --outp out in.txt",
        "sort --o=out in.txt",
        "sort -S 100K --compress=sh in.txt",
        "sort --compress-prog=sh in.txt",
        "sort --com sh in.txt",
    ] {
        waits(command);
    }
}

#[test]
fn file_waits_when_it_writes_or_reads_named_lists() {
    for command in [
        "file -C",
        "file -bC magic",
        "file -Cb magic",
        "file -e -- -bC magic",
        "file --compile",
        "file --comp",
        "file -m magic x",
        "file -bm magic x",
        "file -mmagic x",
        "file --magic-file=magic x",
        "file --magic magic x",
        "file -f list",
        "file -bf list",
        "file -flist",
        "file --files-from=list",
        "file --files-f list",
    ] {
        waits(command);
    }
}

#[test]
fn file_accepts_safe_flags() {
    reads("file -b notes.txt");
    reads("file -- -b");
}

#[test]
fn uniq_waits_when_it_would_write_its_output_file() {
    waits("uniq in.txt out.txt");
}
