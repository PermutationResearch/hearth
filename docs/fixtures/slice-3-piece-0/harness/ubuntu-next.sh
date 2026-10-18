set -eu
cd ~/spike-s3
hh() { sudo /usr/local/bin/hearth-host --root /var/lib/hearth-spike --pool hearthspike "$@"; }
on() { hh machine ssh ubu2 -- "$1"; }
cat > requirements-pinned.toml <<'T'
allowed_login_methods = ["api"]
model_provider = "hearth"
[model_providers.hearth]
name = "Hearth"
base_url = "http://172.30.0.5:8790/v1"
wire_api = "responses"
[model_providers.hearth.auth]
command = "/usr/local/bin/hearth-token"
args = ["openai"]
T
encoded=$(base64 -w0 requirements-pinned.toml)
on "echo '$encoded' | base64 -d > /etc/codex/requirements.toml"
./probe.sh ubu2 "$HOME/spike-s3/rec-ubuntu" cx-pin 'timeout 90 codex exec --skip-git-repo-check --json -c model_provider=openai -c model_providers.hearth.base_url=\"http://127.0.0.1:9/v1\" "pin test" < /dev/null'
./probe.sh ubu2 "$HOME/spike-s3/rec-ubuntu" cx-login 'timeout 30 codex login --device-auth < /dev/null'
./probe.sh ubu2 "$HOME/spike-s3/rec-ubuntu" cx-access-token 'printf "fake-subscription-token\n" | timeout 30 codex login --with-access-token'
./probe.sh ubu2 "$HOME/spike-s3/rec-ubuntu" cx-tool-landlock 'timeout 120 codex exec --skip-git-repo-check --json --enable use_legacy_landlock --sandbox workspace-write "SPIKE_TOOL write marker" < /dev/null; rc=$?; test -f /tmp/spike-codex.txt && cat /tmp/spike-codex.txt; exit $rc'
./probe.sh ubu2 "$HOME/spike-s3/rec-ubuntu" cc-login 'timeout 60 claude auth login < /dev/null'
