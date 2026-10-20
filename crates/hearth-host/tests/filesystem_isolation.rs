mod common;
use common::*;
use hearth_host::host::Resize;

fn assert_no_host_parser(calls: &[String]) {
    for call in calls {
        assert!(
            ![
                "mount ",
                "umount ",
                "unsquashfs ",
                "mkfs.ext4 ",
                "e2fsck ",
                "resize2fs "
            ]
            .iter()
            .any(|p| call.starts_with(p)),
            "guest filesystem was parsed on the host: {call}"
        );
    }
}

#[test]
fn identity_never_mounts_a_guest_filesystem_on_the_host() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    let before = host.sys().calls().len();
    create(&host, "dev");
    assert_no_host_parser(&host.sys().calls()[before..]);
}

#[test]
fn growth_never_runs_host_filesystem_parsers() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    create(&host, "dev");
    let before = host.sys().calls().len();
    host.resize(
        "dev",
        &Resize {
            disk_gib: Some(4),
            ..Default::default()
        },
    )
    .unwrap();
    assert_no_host_parser(&host.sys().calls()[before..]);
}

#[test]
fn import_never_unpacks_guest_files_on_the_host() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    assert_no_host_parser(&host.sys().calls());
}
