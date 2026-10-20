# Shared setup for the end-to-end smoke tests: a real OpenID provider (Dex),
# Postgres, hearth-control on loopback, and `hearth login` driven through
# Dex's login form with curl. Source it; it expects WORK (a scratch dir) and
# registers cleanup through e2e_on_exit.
#
#   e2e_start_dex "alice:<uuid>" "bob:<uuid>" ...  users get password $E2E_PASSWORD
#   e2e_start_control <admin uuid> [hearth_host_bin]
#   e2e_login <xdg dir> <email>                    leaves a session in <xdg dir>
#   e2e_sub <uuid>                                 Dex's `sub` for a password user
#   e2e_setup_host <kernel> <rootfs.squashfs>      own pool + state root + image;
#                                                  sets E2E_HH (the hearth-host command)
#   e2e_enroll_host                                enroll it, install the forced-command key
#   e2e_cleanup_host                               undo both (also runs from e2e_cleanup)
#   e2e_seed_team                                  alice and bob sign in once with the CLI
#                                                  (sessions in $WORK/alice, $WORK/bob); team
#                                                  acme: alice owner, bob member
#
# E2E_IDLE_SWEEP_SECS (default 60) is written into the control plane config.

E2E_PIDS=()
E2E_DB="hearth_e2e_$$"
E2E_SERVER=http://127.0.0.1:8080
DEX="${DEX:-$HOME/dex/bin/dex}"
TARGET="${CARGO_TARGET_DIR:-$HOME/hearth-target}"
HC="$TARGET/release/hearth-control"
HEARTH="$TARGET/release/hearth"

E2E_HROOT=/var/lib/hearth-e2e
E2E_HPOOL=hearthe2e
E2E_HPOOL_FILE=/var/lib/hearthe2e.img
# An isolated proof can use its own built binary without replacing the host install.
E2E_HH="${HEARTH_E2E_HOST_BIN:-/usr/local/bin/hearth-host} --root $E2E_HROOT --pool $E2E_HPOOL"
E2E_AK=/root/.ssh/authorized_keys
E2E_HOST_READY=0

e2e_cleanup() {
  [ "$E2E_HOST_READY" = 1 ] && e2e_cleanup_host
  for pid in "${E2E_PIDS[@]}"; do kill "$pid" 2>/dev/null || true; done
  dropdb --if-exists "$E2E_DB" 2>/dev/null || true
}

e2e_setup_host() { # e2e_setup_host <kernel> <rootfs.squashfs>
  E2E_HOST_READY=1
  sudo truncate -s 8G "$E2E_HPOOL_FILE"
  sudo zpool create -f "$E2E_HPOOL" "$E2E_HPOOL_FILE"
  sudo $E2E_HH image import ubuntu --kernel "$1" --rootfs-squashfs "$2" --size-gib 2 >/dev/null
}

e2e_enroll_host() { # after e2e_start_control
  if sudo test -e "$E2E_AK"; then sudo cp "$E2E_AK" "$WORK/authorized_keys.orig"; else sudo touch "$WORK/authorized_keys.absent"; fi
  sudo cat /etc/ssh/ssh_host_ed25519_key.pub > "$WORK/host.pub"
  "$HC" --config "$WORK/control.toml" host enroll local --ssh root@127.0.0.1 --host-key-file "$WORK/host.pub" \
    | tail -1 | sudo tee -a "$E2E_AK" >/dev/null
  sudo chmod 600 "$E2E_AK"
}

e2e_cleanup_host() {
  set +e
  for m in $(sudo ls "$E2E_HROOT/machines" 2>/dev/null); do
    sudo $E2E_HH machine stop "$m" >/dev/null 2>&1
    sudo $E2E_HH machine delete "$m" >/dev/null 2>&1
  done
  sudo zpool destroy "$E2E_HPOOL" 2>/dev/null
  sudo rm -rf "$E2E_HROOT" "$E2E_HPOOL_FILE"
  if sudo test -e "$WORK/authorized_keys.orig"; then sudo cp "$WORK/authorized_keys.orig" "$E2E_AK"
  elif sudo test -e "$WORK/authorized_keys.absent"; then sudo rm -f "$E2E_AK"; fi
  E2E_HOST_READY=0
}

e2e_seed_team() {
  e2e_login "$WORK/alice" alice@example.test >/dev/null
  e2e_login "$WORK/bob" bob@example.test >/dev/null
  XDG_CONFIG_HOME="$WORK/alice" "$HEARTH" team create acme Acme >/dev/null
  XDG_CONFIG_HOME="$WORK/alice" "$HEARTH" team add acme bob@example.test --role member >/dev/null
}

e2e_wait_http() { # e2e_wait_http <url> [expected status]
  local want="${2:-200}" code=""
  for _ in $(seq 1 100); do
    code=$(curl -s -o /dev/null -w '%{http_code}' "$1" || true)
    [ "$code" = "$want" ] && return 0
    sleep 0.2
  done
  echo "timed out waiting for $1 (last status $code)" >&2
  return 1
}

e2e_sub() { # Dex: base64url(no pad) of protobuf {1: userID, 2: "local"}
  python3 - "$1" <<'PY'
import base64, sys
uid = sys.argv[1].encode()
msg = b"\x0a" + bytes([len(uid)]) + uid + b"\x12\x05local"
print(base64.urlsafe_b64encode(msg).decode().rstrip("="))
PY
}

e2e_start_dex() { # e2e_start_dex name:uuid ...
  E2E_PASSWORD=$(head -c 18 /dev/urandom | base64 | tr -d '/+=')
  E2E_CLIENT_SECRET=$(head -c 24 /dev/urandom | base64 | tr -d '/+=')
  local hash
  hash=$(python3 -W ignore -c 'import crypt,sys; print(crypt.crypt(sys.argv[1], crypt.mksalt(crypt.METHOD_BLOWFISH)))' "$E2E_PASSWORD")
  {
    cat <<EOF
issuer: http://127.0.0.1:5556/dex
storage:
  type: memory
web:
  http: 127.0.0.1:5556
oauth2:
  skipApprovalScreen: true
  responseTypes: ["code"]
staticClients:
  - id: hearth
    name: Hearth
    secret: $E2E_CLIENT_SECRET
    redirectURIs: ["$E2E_SERVER/auth/callback"]
enablePasswordDB: true
staticPasswords:
EOF
    for user in "$@"; do
      printf '  - email: %s@example.test\n    hash: "%s"\n    username: %s\n    userID: "%s"\n' \
        "${user%%:*}" "$hash" "${user%%:*}" "${user#*:}"
    done
  } > "$WORK/dex.yaml"
  "$DEX" serve "$WORK/dex.yaml" > "$WORK/dex.log" 2>&1 &
  E2E_PIDS+=($!)
  e2e_wait_http http://127.0.0.1:5556/dex/.well-known/openid-configuration
}

e2e_start_control() { # e2e_start_control <admin uuid> [hearth_host_bin]
  createdb "$E2E_DB"
  printf '%s' "$E2E_CLIENT_SECRET" > "$WORK/client-secret"
  chmod 600 "$WORK/client-secret"
  cat > "$WORK/control.toml" <<EOF
state_dir = "$WORK/state"
database_url = "host=/var/run/postgresql dbname=$E2E_DB"
listen = "127.0.0.1:8080"
public_url = "$E2E_SERVER"
hearth_host_bin = "${2:-/usr/local/bin/hearth-host}"
idle_sweep_secs = ${E2E_IDLE_SWEEP_SECS:-60}
${E2E_EXTRA_CONFIG:-}

[oidc]
issuer = "http://127.0.0.1:5556/dex"
client_id = "hearth"
client_secret_file = "$WORK/client-secret"

[[instance_admins]]
subject = "$(e2e_sub "$1")"
EOF
  "$HC" --config "$WORK/control.toml" migrate > /dev/null
  "$HC" --config "$WORK/control.toml" serve > "$WORK/control.log" 2>&1 &
  E2E_PIDS+=($!)
  e2e_wait_http "$E2E_SERVER/api/v1/me" 401
}

e2e_login() { # e2e_login <xdg dir> <email>; curl plays the browser
  local xdg="$1" email="$2" jar="$1/cookies" page action final pid
  mkdir -p "$xdg"
  XDG_CONFIG_HOME="$xdg" "$HEARTH" login --server "$E2E_SERVER" --no-browser > "$xdg/login.out" 2> "$xdg/login.err" &
  pid=$!
  for _ in $(seq 1 50); do grep -q "$E2E_SERVER/auth/login" "$xdg/login.err" && break; sleep 0.1; done
  page=$(curl -sS -L -c "$jar" -b "$jar" "$(grep -o "$E2E_SERVER/auth/login[^ ]*" "$xdg/login.err" | head -1)")
  action=$(printf '%s' "$page" | grep -o 'action="[^"]*"' | head -1 | sed 's/^action="//; s/"$//; s/&amp;/\&/g')
  final=$(curl -sS -L -c "$jar" -b "$jar" -o "$xdg/final.txt" -w '%{url_effective}' \
    --data-urlencode "login=$email" --data-urlencode "password=$E2E_PASSWORD" "http://127.0.0.1:5556$action")
  E2E_LOGIN_FORM="$action"
  E2E_LOGIN_FINAL="$final"
  wait "$pid"
}
