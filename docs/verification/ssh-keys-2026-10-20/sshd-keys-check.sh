#!/usr/bin/env bash
# Real sshd: does "AuthorizedKeysFile <root-owned file>" stop a person's own
# ~/.ssh/authorized_keys key, while the root-owned key still logs in as root?
set -uo pipefail
t=$(od -An -N3 -tx1 /dev/urandom | tr -d ' \n'); user="hbk$t"; d=$(mktemp -d)
keys="/var/lib/hbkeys-$t"
cleanup() { [ -f "$d/pid" ] && sudo kill "$(cat "$d/pid")" 2>/dev/null; sudo userdel -r "$user" 2>/dev/null; sudo rm -rf "$d" "$keys"; }
trap cleanup EXIT
sudo useradd -m -s /bin/bash "$user"
ssh-keygen -q -t ed25519 -N '' -f "$d/operator"; ssh-keygen -q -t ed25519 -N '' -f "$d/planted"
ssh-keygen -q -t ed25519 -N '' -f "$d/hostkey"
# The person plants their own key, as an agent running as them could.
sudo install -d -m 700 -o "$user" -g "$user" "/home/$user/.ssh"
sudo install -m 600 -o "$user" -g "$user" "$d/planted.pub" "/home/$user/.ssh/authorized_keys"
# Root's key file, root-owned under a 0700 root directory, like /root/.ssh.
sudo install -d -m 700 -o root -g root "$keys"
sudo install -m 600 -o root -g root "$d/operator.pub" "$keys/authorized_keys"
run() { # run <port> <keys line or empty>
  sudo kill "$(cat "$d/pid" 2>/dev/null)" 2>/dev/null; sleep 0.3
  sudo rm -rf "$d/conf.d"; mkdir -p "$d/conf.d"
  [ -n "$2" ] && printf '%s\n' "$2" > "$d/conf.d/00-hearth-keys.conf"
  cat > "$d/sshd_config.new" <<CFG
Include $d/conf.d/*.conf
Port $1
ListenAddress 127.0.0.1
HostKey $d/hostkey
PidFile $d/pid
PasswordAuthentication no
KbdInteractiveAuthentication no
PermitRootLogin prohibit-password
UsePAM yes
CFG
  sudo install -m 600 -o root -g root "$d/sshd_config.new" "$d/sshd_config"
  sudo chown root:root "$d/hostkey"; sudo chmod 600 "$d/hostkey"
  [ -n "$2" ] && sudo chown -R root:root "$d/conf.d"
  sudo /usr/sbin/sshd -f "$d/sshd_config" -E "$d/log-$1"; sleep 0.5
}
listening() { ss -ltn | grep -q "127.0.0.1:$1 " || { echo "no sshd on $1"; exit 1; }; }
login() { # login <port> <user> <key>
  ssh -q -o BatchMode=yes -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null \
    -o IdentitiesOnly=yes -i "$3" -p "$1" "$2@127.0.0.1" true 2>/dev/null
}
result() { if "$@"; then echo accepted; else echo refused; fi; }
run 2297 ""
listening 2297
echo "without drop-in: planted key as $user: $(result login 2297 "$user" "$d/planted")"
run 2298 "AuthorizedKeysFile $keys/authorized_keys"
listening 2298
echo "with drop-in:    planted key as $user: $(result login 2298 "$user" "$d/planted")"
echo "with drop-in:    operator key as $user: $(result login 2298 "$user" "$d/operator")"
echo "with drop-in:    operator key as root: $(result login 2298 root "$d/operator")"
sudo /usr/sbin/sshd -T -f "$d/sshd_config" -C user=$user,host=x,addr=127.0.0.1 2>/dev/null | grep -i '^authorizedkeysfile'
