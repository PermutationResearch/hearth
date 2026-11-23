#!/usr/bin/env bash
# Shared setup for the end-to-end smoke tests: a real OpenID provider (Dex),
# Postgres, hearth-control on loopback, and `hearth login` driven through
# Dex's login form with curl. Source it; it expects WORK (a scratch dir) and
# registers cleanup through e2e_on_exit.
#
#   e2e_start_dex "alice:<uuid>" "bob:<uuid>" ...  users get password $E2E_PASSWORD
#   e2e_start_control <admin uuid> [hearth_host_bin]
#   e2e_login <xdg dir> <email>                    leaves a session in <xdg dir>
#   e2e_in_browser <xdg dir> <command...>          what a token may not do, as that person's browser
#   e2e_browser <xdg dir> <method> <path> [json]   the same for any route; prints the reply
#   e2e_refused_in_browser <xdg dir> <command...>  true only if the browser gets a plain 403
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
E2E_DEX_URL="${E2E_DEX_URL:-http://127.0.0.1:5556}"
TARGET="${CARGO_TARGET_DIR:-$HOME/hearth-target}"
HC="$TARGET/release/hearth-control"
HEARTH="$TARGET/release/hearth"

E2E_TOKEN=$(python3 -c 'import secrets; print(secrets.token_hex(12))')
E2E_HROOT="${HEARTH_E2E_ROOT:-/var/lib/hearth-e2e-$E2E_TOKEN}"
E2E_HPOOL="${HEARTH_E2E_POOL:-hearthe2e$E2E_TOKEN}"
E2E_HPOOL_FILE="${HEARTH_E2E_POOL_FILE:-/var/lib/hearthe2e-$E2E_TOKEN.img}"
# An isolated proof can use its own built binary without replacing the host install.
E2E_HH="${HEARTH_E2E_HOST_BIN:-/usr/local/bin/hearth-host} --root $E2E_HROOT --pool $E2E_HPOOL"
E2E_AK=/root/.ssh/authorized_keys
E2E_ROOT_ATTEMPTED=0 E2E_FILE_ATTEMPTED=0 E2E_FILE_CREATED=0
E2E_POOL_ATTEMPTED=0 E2E_POOL_CREATED=0
E2E_ROOT_ID="" E2E_FILE_ID="" E2E_POOL_GUID=""
E2E_KEY_ATTEMPTED=0
trap 'exit 130' INT
trap 'exit 143' TERM
trap 'exit 129' HUP

e2e_cleanup() {
  local status=0 pid
  if ! e2e_cleanup_host; then status=1; fi
  for pid in ${E2E_PIDS[@]+"${E2E_PIDS[@]}"}; do kill "$pid" 2>/dev/null || true; done
  dropdb --if-exists "$E2E_DB" 2>/dev/null || true
  return "$status"
}

e2e_on_exit() {
  local status="${1:-$?}"
  trap - EXIT
  trap '' INT TERM HUP
  if e2e_cleanup; then
    if ! rm -rf -- "$WORK"; then
      [ "$status" != 0 ] || status=1
    fi
  else
    echo "e2e cleanup incomplete; preserving evidence in $WORK" >&2
    [ "$status" != 0 ] || status=1
  fi
  exit "$status"
}

e2e_allocate_host() {
  local pools resource parent report free_kib
  [ "$E2E_ROOT_ATTEMPTED" = 0 ] || { echo "e2e allocation already attempted" >&2; return 2; }
  if ! python3 - "$E2E_HROOT" "$E2E_HPOOL_FILE" "$E2E_HPOOL" <<'PY'
import os, re, sys
for path in sys.argv[1:3]:
    if not os.path.isabs(path) or os.path.normpath(path) != path or path == "/" or re.search(r"\s", path):
        sys.exit("refusing invalid e2e resource path")
    if os.path.lexists(path):
        sys.exit("refusing pre-existing e2e resource: " + path)
if sys.argv[1] == sys.argv[2] or not re.fullmatch(r"[a-z][a-z0-9_-]{0,62}", sys.argv[3]):
    sys.exit("refusing invalid e2e resource identity")
PY
  then return 2; fi
  if ! pools=$(sudo zpool list -H -o name); then
    echo "cannot inventory ZFS pools; refusing e2e allocation" >&2
    return 2
  fi
  case $'\n'"$pools"$'\n' in
    *$'\n'"$E2E_HPOOL"$'\n'*) echo "refusing pre-existing e2e pool: $E2E_HPOOL" >&2; return 2 ;;
  esac
  # Same admission budget as smoke-slice1: 8 GiB pool plus 8 GiB reserve.
  for resource in "$E2E_HROOT" "$E2E_HPOOL_FILE"; do
    parent=${resource%/*}
    report=$(df -Pk "${parent:-/}") || return 2
    free_kib=$(awk 'NR == 2 { print $4 }' <<< "$report")
    if [[ ! "$free_kib" =~ ^[0-9]{1,15}$ ]] || (( 10#$free_kib < 16 * 1024 * 1024 )); then
      echo "insufficient or unknown e2e capacity at $parent: need 16 GiB" >&2
      return 2
    fi
  done
  # Record attempted allocations before commands: a lost reply is not proof
  # that the command failed without allocating anything.
  E2E_ROOT_ATTEMPTED=1
  E2E_ROOT_ID=$(sudo python3 - "$E2E_HROOT" "$E2E_TOKEN" <<'PY'
import os, sys
root, token = sys.argv[1:]
os.mkdir(root, 0o700)
fd = os.open(root + "/.hearth-smoke-owner", os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o600)
with os.fdopen(fd, "w") as stream:
    stream.write(token + "\n")
st = os.lstat(root)
print(f"{st.st_dev}:{st.st_ino}")
PY
  ) || return
  E2E_FILE_ATTEMPTED=1
  E2E_FILE_ID=$(sudo python3 - "$E2E_HPOOL_FILE" <<'PY'
import os, sys
fd = os.open(sys.argv[1], os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o600)
try:
    os.ftruncate(fd, 8 * 1024**3)
    st = os.fstat(fd)
    print(f"{st.st_dev}:{st.st_ino}")
finally:
    os.close(fd)
PY
  ) || return
  E2E_FILE_CREATED=1
  E2E_POOL_ATTEMPTED=1
  sudo zpool create "$E2E_HPOOL" "$E2E_HPOOL_FILE" || return
  E2E_POOL_CREATED=1
  E2E_POOL_GUID=$(sudo zpool get -H -o value guid "$E2E_HPOOL") || return
  [ -n "$E2E_POOL_GUID" ] || { echo "missing e2e pool GUID" >&2; return 1; }
}

e2e_setup_host() { # e2e_setup_host <kernel> <rootfs.squashfs>
  e2e_allocate_host || return
  sudo $E2E_HH image import ubuntu --kernel "$1" --rootfs-squashfs "$2" --size-gib 2 >/dev/null || return
}

e2e_owned_resources() {
  sudo python3 - "$E2E_HROOT" "$E2E_ROOT_ID" "$E2E_HPOOL_FILE" "$E2E_FILE_ID" "$E2E_FILE_CREATED" "$E2E_TOKEN" <<'PY'
import os, stat, sys
root, root_id, backing, file_id, file_created, token = sys.argv[1:]
def identity(path, expected, directory):
    st = os.lstat(path)
    kind = stat.S_ISDIR(st.st_mode) if directory else stat.S_ISREG(st.st_mode)
    return kind and st.st_uid == os.geteuid() and not st.st_mode & 0o022 and f"{st.st_dev}:{st.st_ino}" == expected
try:
    try:
        os.lstat(root + "/filesystem-incomplete.json")
    except FileNotFoundError:
        pass
    else:
        sys.exit(1)
    marker = root + "/.hearth-smoke-owner"
    st = os.lstat(marker)
    valid = identity(root, root_id, True) and stat.S_ISREG(st.st_mode) and st.st_nlink == 1 and st.st_uid == os.geteuid() and not st.st_mode & 0o077
    if valid:
        with open(marker, "rb") as stream:
            valid = stream.read(65) == (token + "\n").encode()
    if file_created == "1":
        valid = valid and identity(backing, file_id, False)
    sys.exit(0 if valid else 1)
except OSError:
    sys.exit(1)
PY
}

e2e_cleanup_host() {
  local safe=1 guid="" machines="" machine
  if [ "$E2E_KEY_ATTEMPTED" = 1 ]; then
    if e2e_authorized_keys cleanup; then
      E2E_KEY_ATTEMPTED=0
    else
      echo "e2e authorized_keys cleanup uncertain; preserving keys and evidence" >&2
      safe=0
    fi
  fi
  if [ "$E2E_ROOT_ATTEMPTED" = 1 ]; then
    if [ "$safe" != 1 ] || ! e2e_owned_resources; then
      echo "e2e cleanup ownership or filesystem-helper state uncertain; preserving resources" >&2
      safe=0
    elif { [ "$E2E_FILE_ATTEMPTED" = 1 ] && [ "$E2E_FILE_CREATED" != 1 ]; } ||
         { [ "$E2E_POOL_ATTEMPTED" = 1 ] && { [ "$E2E_POOL_CREATED" != 1 ] || [ -z "$E2E_POOL_GUID" ]; }; }; then
      echo "e2e allocation identity uncertain; preserving resources" >&2
      safe=0
    fi
    if [ "$safe" = 1 ]; then
      machines=$(sudo python3 - "$E2E_HROOT" <<'PY'
import os, stat, sys
path = sys.argv[1] + "/machines"
try:
    st = os.lstat(path)
except FileNotFoundError:
    sys.exit(0)
if not stat.S_ISDIR(st.st_mode):
    sys.exit(1)
for name in os.listdir(path):
    if "\n" in name or not stat.S_ISDIR(os.lstat(path + "/" + name).st_mode):
        sys.exit(1)
    print(name)
PY
      ) || safe=0
    fi
    if [ "$safe" = 1 ] && [ -n "$machines" ]; then
      while IFS= read -r machine; do
        if ! sudo $E2E_HH machine stop "$machine" >/dev/null 2>&1; then
          echo "e2e guest stop is uncertain; preserving resources" >&2
          safe=0
        fi
      done <<< "$machines"
    fi
    if [ "$safe" = 1 ] && [ "$E2E_POOL_CREATED" = 1 ]; then
      guid=$(sudo zpool get -H -o value guid "$E2E_HPOOL") || safe=0
      if [ "$guid" != "$E2E_POOL_GUID" ]; then
        echo "e2e pool GUID changed; preserving resources" >&2
        safe=0
      elif [ "$safe" = 1 ]; then
        if e2e_owned_resources; then
          sudo zpool destroy "$E2E_HPOOL" || safe=0
        else
          echo "e2e ownership or filesystem-helper state changed during stop; preserving resources" >&2
          safe=0
        fi
      fi
    fi
    if [ "$safe" = 1 ] && e2e_owned_resources; then
      if [ "$E2E_FILE_CREATED" = 1 ]; then sudo rm -- "$E2E_HPOOL_FILE" || safe=0; fi
      if [ "$safe" = 1 ]; then sudo rm -rf -- "$E2E_HROOT" || safe=0; fi
    else
      safe=0
    fi
    if [ "$safe" = 1 ]; then
      E2E_ROOT_ATTEMPTED=0
    else
      echo "e2e cleanup incomplete; owned state retained for reconciliation" >&2
    fi
  fi
  [ "$safe" = 1 ]
}

e2e_enroll_host() { # after e2e_start_control
  local host_key
  host_key=$(sudo cat /etc/ssh/ssh_host_ed25519_key.pub) || return
  printf '%s\n' "$host_key" > "$WORK/host.pub" || return
  "$HC" --config "$WORK/control.toml" host enroll local --ssh root@127.0.0.1 --host-key-file "$WORK/host.pub" > "$WORK/enrollment.out" || return
  tail -1 "$WORK/enrollment.out" > "$WORK/enrollment.key" || return
  E2E_KEY_ATTEMPTED=1
  e2e_authorized_keys install
}

e2e_authorized_keys() {
  sudo python3 - "$1" "$E2E_AK" "$WORK/authorized_keys.json" "$WORK/enrollment.key" <<'PY'
import base64, fcntl, json, os, stat, sys, tempfile
action, path, receipt, key = sys.argv[1:]
def checked(st):
    if not stat.S_ISREG(st.st_mode) or st.st_nlink != 1 or st.st_uid != os.geteuid() or st.st_mode & 0o022:
        raise ValueError("unsafe authorized_keys identity")
def identity(st):
    return [st.st_dev, st.st_ino]
def current(expected):
    st = os.lstat(path)
    checked(st)
    if identity(st) != expected:
        raise ValueError("authorized_keys identity changed")
def encode(data):
    return base64.b64encode(data).decode()
# A stable sidecar lock survives atomic replacement. Other editors must use
# this same cooperative lock; changes observed outside it are never restored.
lock = os.open(path + ".hearth-e2e.lock", os.O_RDWR | os.O_CREAT | os.O_NOFOLLOW, 0o600)
checked(os.fstat(lock))
fcntl.flock(lock, fcntl.LOCK_EX)
if identity(os.fstat(lock)) != identity(os.lstat(path + ".hearth-e2e.lock")):
    sys.exit("authorized_keys lock changed")
if action == "install":
    with open(key, "rb") as stream:
        line = stream.read()
    if not line.endswith(b"\n") or line.count(b"\n") != 1 or not line.strip():
        sys.exit("invalid enrollment key")
    existed = os.path.lexists(path)
    flags = os.O_RDWR | os.O_NOFOLLOW
    if not existed:
        flags |= os.O_CREAT | os.O_EXCL
    fd = os.open(path, flags, 0o600)
    with os.fdopen(fd, "r+b") as stream:
        st = os.fstat(stream.fileno())
        checked(st)
        before = stream.read()
        after = before + (b"\n" if before and not before.endswith(b"\n") else b"") + line
        record = dict(identity=identity(st), before=encode(before), after=encode(after), existed=existed, mode=stat.S_IMODE(st.st_mode))
        out = os.open(receipt, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o600)
        with os.fdopen(out, "w") as saved:
            json.dump(record, saved)
            saved.flush()
            os.fsync(saved.fileno())
        current(record["identity"])
        stream.seek(0)
        if stream.read() != before:
            sys.exit("authorized_keys changed during enrollment")
        stream.seek(0, os.SEEK_END)
        stream.write(after[len(before):])
        stream.flush()
        os.fsync(stream.fileno())
else:
    with open(receipt) as saved:
        record = json.load(saved)
    fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW)
    with os.fdopen(fd, "rb") as stream:
        checked(os.fstat(stream.fileno()))
        if identity(os.fstat(stream.fileno())) != record["identity"]:
            sys.exit("authorized_keys open file identity changed")
        current(record["identity"])
        after = base64.b64decode(record["after"])
        if stream.read() != after:
            sys.exit("authorized_keys changed; refusing snapshot restoration")
        temporary = None
        try:
            if record["existed"]:
                out, temporary = tempfile.mkstemp(prefix=".hearth-e2e-keys-", dir=os.path.dirname(path))
                with os.fdopen(out, "wb") as target:
                    os.fchmod(target.fileno(), record["mode"])
                    target.write(base64.b64decode(record["before"]))
                    target.flush()
                    os.fsync(target.fileno())
            current(record["identity"])
            stream.seek(0)
            if stream.read() != after:
                sys.exit("authorized_keys changed during cleanup")
            if temporary is None:
                os.unlink(path)
            else:
                os.replace(temporary, path)
                temporary = None
        finally:
            if temporary is not None:
                os.unlink(temporary)
PY
}

e2e_seed_team() {
  e2e_login "$WORK/alice" alice@example.test >/dev/null
  e2e_login "$WORK/bob" bob@example.test >/dev/null
  XDG_CONFIG_HOME="$WORK/alice" "$HEARTH" team create acme Acme >/dev/null
  e2e_in_browser "$WORK/alice" team add acme bob@example.test --role member >/dev/null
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
  # Python 3.13 removed `crypt`; newer hosts hash with the bcrypt module (python3-bcrypt).
  hash=$(python3 -W ignore -c 'import crypt,sys; print(crypt.crypt(sys.argv[1], crypt.mksalt(crypt.METHOD_BLOWFISH)))' "$E2E_PASSWORD" 2>/dev/null ||
    python3 -c 'import bcrypt,sys; print(bcrypt.hashpw(sys.argv[1].encode(), bcrypt.gensalt()).decode())' "$E2E_PASSWORD")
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
hearth_host_bin = "${2:-${HEARTH_E2E_HOST_BIN:-/usr/local/bin/hearth-host}}"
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
  printf '%s' "$email" > "$xdg/email"
  XDG_CONFIG_HOME="$xdg" "$HEARTH" login --server "$E2E_SERVER" --no-browser > "$xdg/login.out" 2> "$xdg/login.err" &
  pid=$!
  for _ in $(seq 1 50); do grep -q "$E2E_SERVER/auth/login" "$xdg/login.err" && break; sleep 0.1; done
  page=$(curl -sS -L -c "$jar" -b "$jar" "$(grep -o "$E2E_SERVER/auth/login[^ ]*" "$xdg/login.err" | head -1)")
  action=$(printf '%s' "$page" | grep -o 'action="[^"]*"' | head -1 | sed 's/^action="//; s/"$//; s/&amp;/\&/g')
  final=$(curl -sS -L -c "$jar" -b "$jar" -o "$xdg/final.txt" -w '%{url_effective}' \
    --data-urlencode "login=$email" --data-urlencode "password=$E2E_PASSWORD" "$E2E_DEX_URL$action")
  E2E_LOGIN_FORM="$action"
  E2E_LOGIN_FINAL="$final"
  wait "$pid"
}

# A person's token may not decide, widen authority, or create, stop or delete a
# machine (docs/decisions/decisions-need-a-browser.md). These play that person's
# browser, as the console does: session cookie, Origin and CSRF header. The person
# is the one e2e_login last signed in with that <xdg dir>.
e2e_browser_login() { # e2e_browser_login <xdg dir>
  local xdg="$1" jar="$1/browser-cookies" email page action csrf
  email=$(cat "$xdg/email") || return 1
  rm -f "$jar" "$xdg/browser-csrf"
  page=$(curl -sS -L -c "$jar" -b "$jar" "$E2E_SERVER/auth/web/login?return_to=/") || return 1
  action=$(printf '%s' "$page" | grep -o 'action="[^"]*"' | head -1 | sed 's/^action="//; s/"$//; s/&amp;/\&/g')
  [ -n "$action" ] || { echo "e2e_browser_login: no sign-in form for $email" >&2; return 1; }
  curl -sS -L -c "$jar" -b "$jar" -o /dev/null \
    --data-urlencode "login=$email" --data-urlencode "password=$E2E_PASSWORD" "$E2E_DEX_URL$action" || return 1
  csrf=$(curl -sS -f -b "$jar" "$E2E_SERVER/api/v1/csrf" | jq -r .csrf) || return 1
  [ -n "$csrf" ] && [ "$csrf" != null ] || { echo "e2e_browser_login: $email has no web session" >&2; return 1; }
  printf '%s' "$csrf" > "$xdg/browser-csrf"
}

e2e_browser_request() { # e2e_browser_request <xdg dir> <method> <path> [json]: leaves browser-reply, browser-status
  local xdg="$1" method="$2" path="$3" body="${4:-}" attempt code
  local -a data=()
  [ -z "$body" ] || data=(-H 'Content-Type: application/json' --data "$body")
  for attempt in 1 2; do
    [ -s "$xdg/browser-csrf" ] || e2e_browser_login "$xdg" || return 1
    code=$(curl -sS -o "$xdg/browser-reply" -w '%{http_code}' -X "$method" -b "$xdg/browser-cookies" \
      -H "Origin: $E2E_SERVER" -H "X-Hearth-CSRF: $(cat "$xdg/browser-csrf")" \
      ${data[@]+"${data[@]}"} "$E2E_SERVER$path") || return 1
    printf '%s' "$code" > "$xdg/browser-status"
    # The console sends a person to sign in again for these, and they retry.
    if [ "$attempt" = 1 ] && { [ "$code" = 401 ] || { [ "$code" = 403 ] && \
      [ "$(jq -r '.code // empty' "$xdg/browser-reply" 2>/dev/null)" = recent_sign_in_required ]; }; }; then
      rm -f "$xdg/browser-csrf"
      continue
    fi
    return 0
  done
}

e2e_browser() { # e2e_browser <xdg dir> <method> <path> [json]: prints the reply; fails unless 2xx
  local xdg="$1" code
  e2e_browser_request "$@" || return 1
  code=$(cat "$xdg/browser-status")
  case "$code" in
    2??) cat "$xdg/browser-reply" ;;
    *) echo "browser $2 $3: $code $(cat "$xdg/browser-reply")" >&2; return 1 ;;
  esac
}

e2e_browser_status() { # e2e_browser_status <xdg dir> <method> <path> [json]: prints the status
  e2e_browser_request "$@" || return 1
  cat "$1/browser-status"
}

e2e_in_browser_path() { # the /api/v1/teams/<team>/machines/<machine> of <team>/<machine>
  case "$1" in
    */*) printf '/api/v1/teams/%s/machines/%s' "${1%%/*}" "${1#*/}" ;;
    *) echo "e2e_in_browser: expected <team>/<machine>, got $1" >&2; return 1 ;;
  esac
}

e2e_in_browser() { # e2e_in_browser <xdg dir> <the hearth command the token may not run>
  local xdg="$1" what="${2:-} ${3:-}" base reply
  shift 3 || { echo "e2e_in_browser: expected <xdg dir> <noun> <verb> ..." >&2; return 2; }
  case "$what" in
    "machine create")
      local ref="${1:-}" body
      base=$(e2e_in_browser_path "$ref") || return 2
      shift
      body=$(jq -nc --arg name "${ref#*/}" '{name: $name}')
      while [ $# -gt 0 ]; do
        case "$1" in
          --image) body=$(jq -c --arg v "$2" '.image = $v' <<<"$body") ;;
          --mem-mib) body=$(jq -c --argjson v "$2" '.mem_mib = $v' <<<"$body") ;;
          --vcpus) body=$(jq -c --argjson v "$2" '.vcpus = $v' <<<"$body") ;;
          --disk-gib) body=$(jq -c --argjson v "$2" '.disk_gib = $v' <<<"$body") ;;
          *) echo "e2e_in_browser: machine create: unknown $1" >&2; return 2 ;;
        esac
        shift 2
      done
      e2e_browser "$xdg" POST "${base%/*}" "$body" ;;
    "machine stop")
      base=$(e2e_in_browser_path "${1:-}") || return 2
      e2e_browser "$xdg" POST "$base/stop" '{}' ;;
    "machine delete")
      base=$(e2e_in_browser_path "${1:-}") || return 2
      e2e_browser "$xdg" DELETE "$base" ;;
    "machine share")
      [ "${3:-}" = --role ] && [ -n "${4:-}" ] || { echo "e2e_in_browser: machine share <ref> <email> --role <role>" >&2; return 2; }
      base=$(e2e_in_browser_path "$1") || return 2
      e2e_browser "$xdg" PUT "$base/grants/$2" "$(jq -nc --arg role "$4" '{role: $role}')" ;;
    "team add")
      [ "${3:-}" = --role ] && [ -n "${4:-}" ] || { echo "e2e_in_browser: team add <team> <email> --role <role>" >&2; return 2; }
      e2e_browser "$xdg" POST "/api/v1/teams/$1/members" \
        "$(jq -nc --arg email "$2" --arg role "$4" '{email: $email, role: $role}')" ;;
    "thread approve")
      [ $# -eq 2 ] || { echo "e2e_in_browser: thread approve <thread> <call>" >&2; return 2; }
      e2e_browser "$xdg" POST "/api/v1/threads/$1/tool-calls/$2/approve" ;;
    "routine add")
      [ $# -eq 6 ] && [ "$5" = --mode ] || { echo "e2e_in_browser: routine add <ref> <name> <schedule> <task> --mode <mode>" >&2; return 2; }
      base=$(e2e_in_browser_path "$1") || return 2
      reply=$(e2e_browser "$xdg" POST "$base/routines" "$(jq -nc --arg name "$2" --arg schedule "$3" \
        --arg message "$4" --arg mode "$6" '{name: $name, schedule: $schedule, message: $message, mode: $mode}')") || return 1
      jq -r .id <<<"$reply" ;;
    "routine pause")
      e2e_browser "$xdg" PATCH "/api/v1/routines/$1" '{"enabled":false}' ;;
    "routine run")
      reply=$(e2e_browser "$xdg" POST "/api/v1/routines/$1/run") || return 1
      jq -r .thread <<<"$reply" ;;
    *)
      echo "e2e_in_browser: no browser path for: $what" >&2
      return 2 ;;
  esac
}

# A refusal that says why: failing to sign in, or a typo here, must not read as
# the person being refused, and the gate these moved past must not be the reason.
e2e_refused_in_browser() { # e2e_refused_in_browser <xdg dir> <command...>
  local xdg="$1" got
  rm -f "$xdg/browser-status"
  e2e_in_browser "$@" >/dev/null 2>&1
  got=$?
  [ "$got" = 1 ] && [ "$(cat "$xdg/browser-status" 2>/dev/null)" = 403 ] &&
    ! grep -qE '"code":"(browser_required|recent_sign_in_required)"' "$xdg/browser-reply"
}
