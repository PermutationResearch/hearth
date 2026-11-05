# Real ZFS snapshot RPC probe, 2026-11-03

An isolated Ubuntu 26.04 ARM64 guest ran under QEMU 11.0.3 with HVF,
2 virtual CPUs, 768 MiB RAM, no network device, and a new temporary qcow2
overlay. The base image was read-only through the backing chain, with SHA-256
`b0bb7d1dba37af81c0f74cb5e3bba3a9837e89856e38edf9cecc4a88d6afe5d5`.
Its kernel identified itself as Ubuntu `7.0.0-38.38-generic` (Linux
`7.0.0-38-generic`). The guest was marked disposable before the probe made a
fresh, uniquely named file-backed ZFS pool inside the guest. It exported the
pool before shutdown. No shared VM or existing pool was used.

The probe ran the static ARM64 `hearth-host` binary with SHA-256
`32ede4ef46cf42024d413d08942210f1a13e909eeb987760fb9f7cf9a53e4926`
and `crates/hearth-host/tests/real_zfs_snapshot_probe.py` with SHA-256
`701c81b6aaa56ac1304fbb082bfa898aadc770dadeaf7f83aab3919636968dd8`.
The host binary was built from the dirty isolated candidate based on
`96164af90ef3d8604bc3520803d97caed405afa5`; its hash, rather than the base
commit alone, identifies the tested binary.

The guest console reported:

```text
HEARTH_REAL_ZFS_PASS chunk_retry=ok export_import=ok digest_corruption=detected
HEARTH_GUEST_PROBE_EXIT=0
```

The host RPC wrote each chunk twice, published the digest-verified blob,
exported and imported the pool, read all bytes and verified the digest, then
corrupted the published file and confirmed publication rejected it. This is
real ZFS and actual host RPC evidence, but it is not a power-loss test, a
Firecracker test, a control-plane/PostgreSQL integration test on real ZFS, or
a production host qualification.

The matching Ubuntu ARM64 packages were downloaded outside the guest over
HTTPS and checked against the SHA-256 values on Ubuntu package pages before
copying them into the overlay. The five user-space packages were all version
`2.4.1-1ubuntu5.1`; the module package was version `7.0.0-38.38`:

```text
321ea5ee942664c2bfe796cddb96dadbcaa35c209ebf3c382d1711f147a81afd  linux-main-modules-zfs-7.0.0-38-generic
8ff49542735f776be253bd1f4953532443dc255e507816ab3a11c6e4e5ae7fd1  libnvpair3linux
afaed2897966ce7cd81de5953aa8223c1e3bc514a455206e7436d335a1d7455f  libuutil3linux
a782f1842d789d2e7802985fcf6dc0f11d6d481519b24c5939c1fe88bbfd5ff9  libzfs7linux
f0bdfe94f042d5a413662c032ae475501af68ea3d53e718032ece2b1484824b5  libzpool7linux
bb1751522d5d16db1e62103646ad0e5323965337cf8a58e1bcfac8011ffef8c4  zfsutils-linux
```

The first two guest attempts did not execute the probe: mounting the seed
block device a second time failed. The successful run used cloud-init's
file-copy facility to place the verified packages and probe in a fresh overlay.
