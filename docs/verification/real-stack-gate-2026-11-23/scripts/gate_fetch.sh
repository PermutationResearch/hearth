set -euo pipefail
FC=https://github.com/firecracker-microvm/firecracker/releases/download/v1.17.0
CI=https://s3.amazonaws.com/spec.ccfc.min/firecracker-ci/v1.15/x86_64
DL=/var/lib/hearth-gate/downloads
IMG=/var/lib/hearth-gate/images
install -d -o root -g root -m 0755 /var/lib/hearth-gate "$DL" "$IMG"
cd "$DL"
curl -fsSL --proto =https --max-time 300 -o firecracker-v1.17.0-x86_64.tgz "$FC/firecracker-v1.17.0-x86_64.tgz"
curl -fsSL --proto =https --max-time 60 -o firecracker-v1.17.0-x86_64.tgz.sha256.txt "$FC/firecracker-v1.17.0-x86_64.tgz.sha256.txt"
echo "sha file: $(cat firecracker-v1.17.0-x86_64.tgz.sha256.txt)"
sha256sum -c firecracker-v1.17.0-x86_64.tgz.sha256.txt
tar -xzf firecracker-v1.17.0-x86_64.tgz
D=release-v1.17.0-x86_64
install -o root -g root -m 0755 "$D/firecracker-v1.17.0-x86_64" /usr/local/bin/firecracker
install -o root -g root -m 0755 "$D/jailer-v1.17.0-x86_64" /usr/local/bin/jailer
/usr/local/bin/firecracker --version | head -1
/usr/local/bin/jailer --version | head -1
cd "$IMG"
curl -fsSL --proto =https --max-time 600 -o vmlinux-6.1.155 "$CI/vmlinux-6.1.155"
curl -fsSL --proto =https --max-time 900 -o ubuntu-24.04.squashfs "$CI/ubuntu-24.04.squashfs"
chmod 0644 vmlinux-6.1.155 ubuntu-24.04.squashfs
stat -c '%s %n' "$DL/firecracker-v1.17.0-x86_64.tgz" vmlinux-6.1.155 ubuntu-24.04.squashfs
sha256sum "$DL/firecracker-v1.17.0-x86_64.tgz" vmlinux-6.1.155 ubuntu-24.04.squashfs /usr/local/bin/firecracker /usr/local/bin/jailer
ls -l /usr/local/bin/firecracker /usr/local/bin/jailer
df -h /var/lib | tail -1
