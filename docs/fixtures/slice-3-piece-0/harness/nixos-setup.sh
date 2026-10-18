set -eu
cd ~/spike-s3
hh() { sudo /usr/local/bin/hearth-host --root /var/lib/hearth-spike --pool hearthspike "$@"; }
mnt=/var/lib/hearth-spike/mnt/nixspike
sudo mount -o nosuid,nodev,noexec /dev/zvol/hearthspike/machines/nixspike "$mnt"
trap 'sudo umount "$mnt"' EXIT
loader=$(find "$mnt/nix/store" -maxdepth 4 -name ld-linux-aarch64.so.1 | head -1)
loader=${loader#"$mnt"}
cat > claude-nixos-wrapper <<T
#!/bin/sh
exec $loader --library-path ${loader%/*} /usr/local/bin/claude.bin "\$@"
T
sudo install -m755 claude-nixos-wrapper "$mnt/usr/local/bin/claude"
python3 claude-managed.py 172.30.0.9 nixspike lock > nix-claude-managed.json
bash codex-config.sh 172.30.0.9 managed > nix-codex-managed.toml
printf '\n[analytics]\nenabled = false\n' >> nix-codex-managed.toml
sed 's/172.30.0.5/172.30.0.9/g' requirements-pinned.toml > nix-codex-requirements.toml
sudo cp nix-claude-managed.json "$mnt/etc/claude-code/managed-settings.json"
sudo cp nix-codex-managed.toml "$mnt/etc/codex/managed_config.toml"
sudo cp nix-codex-requirements.toml "$mnt/etc/codex/requirements.toml"
echo "$loader"
