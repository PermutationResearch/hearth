set -euo pipefail
SRC=/home/hearth-gate/src/hearth
T=$SRC/target/x86_64-unknown-linux-musl/release
install -d -o root -g root -m 0755 /usr/local/libexec/hearth /usr/local/lib/hearth /srv/hearth-jail
install -o root -g root -m 0755 "$T/hearth-host" /usr/local/bin/hearth-host
install -o root -g root -m 0755 "$T/hearth-fs-worker" /usr/local/libexec/hearth/hearth-fs-worker
install -o root -g root -m 0644 "$SRC/scripts/hearth-filesystem-helper.py" /usr/local/libexec/hearth/hearth-filesystem-helper.py
printf '%s\n' /usr /bin /sbin /lib /lib64 > /tmp/hearth-runtime.$$
install -o root -g root -m 0644 /tmp/hearth-runtime.$$ /usr/local/lib/hearth/filesystem-runtime; rm -f /tmp/hearth-runtime.$$
echo "--- fixed appliance build"
start=$(date +%s)
libguestfs-make-fixed-appliance /usr/local/lib/hearth/appliance > /var/lib/hearth-gate/appliance-build.log 2>&1 || { tail -30 /var/lib/hearth-gate/appliance-build.log; exit 1; }
echo "appliance secs=$(( $(date +%s) - start ))"
chown -R root:root /usr/local/lib/hearth/appliance
chmod 0755 /usr/local/lib/hearth/appliance
find /usr/local/lib/hearth/appliance -type f -exec chmod go-w {} +
ls -l /usr/local/lib/hearth/appliance
cat > /etc/systemd/system/hearth.slice <<'UNIT'
[Unit]
Description=Hearth machines (x86 gate)

[Slice]
MemoryAccounting=yes
TasksAccounting=yes
UNIT
chmod 0644 /etc/systemd/system/hearth.slice
systemctl daemon-reload
systemctl start hearth.slice
systemctl is-active hearth.slice
echo "hearth.slice controllers: $(cat /sys/fs/cgroup/hearth.slice/cgroup.controllers)"
echo "hearth.slice subtree_control: $(cat /sys/fs/cgroup/hearth.slice/cgroup.subtree_control)"
cat > /var/lib/hearth-gate/host.env <<'ENV'
HEARTH_FIRECRACKER=/usr/local/bin/firecracker
HEARTH_JAILER=/usr/local/bin/jailer
HEARTH_JAIL_BASE=/srv/hearth-jail
HEARTH_JAIL_UID_BASE=2000000
HEARTH_JAIL_GID_BASE=2000000
HEARTH_JAIL_CGROUP_PARENT=hearth.slice
HEARTH_BLOCK_DISCARD=1
HEARTH_FILESYSTEM_RUNTIME=/usr/local/lib/hearth/filesystem-runtime
HEARTH_FILESYSTEM_WORKER=/usr/local/libexec/hearth/hearth-fs-worker
HEARTH_FILESYSTEM_RUNNER=/usr/local/libexec/hearth/hearth-filesystem-helper.py
HEARTH_FILESYSTEM_APPLIANCE=/usr/local/lib/hearth/appliance
HEARTH_FILESYSTEM_UID=1999999
HEARTH_FILESYSTEM_GID=1999999
ENV
chmod 0644 /var/lib/hearth-gate/host.env
echo "--- fixed appliance boot test"
start=$(date +%s)
if LIBGUESTFS_BACKEND=direct LIBGUESTFS_PATH=/usr/local/lib/hearth/appliance timeout 300 libguestfs-test-tool > /var/lib/hearth-gate/appliance-test.log 2>&1; then echo "libguestfs-test-tool PASS ($(( $(date +%s) - start )) s)"; else echo "libguestfs-test-tool FAIL"; tail -25 /var/lib/hearth-gate/appliance-test.log; fi
grep -E "TEST FINISHED OK|kernel:|qemu version|is_kvm" /var/lib/hearth-gate/appliance-test.log | head -6
sha256sum /usr/local/bin/hearth-host /usr/local/libexec/hearth/hearth-fs-worker /usr/local/libexec/hearth/hearth-filesystem-helper.py /usr/local/lib/hearth/appliance/*
df -h /var/lib | tail -1
