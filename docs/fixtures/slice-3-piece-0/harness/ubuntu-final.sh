set -eu
cd ~/spike-s3
hh() { sudo /usr/local/bin/hearth-host --root /var/lib/hearth-spike --pool hearthspike "$@"; }
on() { hh machine ssh ubu2 -- "$1" < /dev/null; }
# Disable vendor analytics while keeping custom OTel logs enabled.
on "printf '\n[analytics]\nenabled = false\n' >> /etc/codex/managed_config.toml"
./probe.sh ubu2 "$HOME/spike-s3/rec-ubuntu" cx-analytics-off 'timeout 90 codex exec --skip-git-repo-check --json "analytics off" < /dev/null'
./probe.sh ubu2 "$HOME/spike-s3/rec-ubuntu" cx-prompt-content 'timeout 90 codex exec --skip-git-repo-check --json -c otel.log_user_prompt=true "SPIKE_CONTENT user prompt visible" < /dev/null'
# A short auth refresh interval must re-run the helper on a second model call.
on "sed -i '/args = \[\"openai\"\]/a refresh_interval_ms = 1' /etc/codex/requirements.toml"
./probe.sh ubu2 "$HOME/spike-s3/rec-ubuntu" cx-refresh 'timeout 120 codex exec --skip-git-repo-check --json --sandbox danger-full-access "SPIKE_TOOL refresh interval" < /dev/null'
python3 - <<'PY'
import json,base64,subprocess
s=subprocess.check_output(['python3','claude-managed.py','172.30.0.5','ubu2','lock'])
cfg=json.loads(s)
cfg['env'].update({'OTEL_LOG_USER_PROMPTS':'1','OTEL_LOG_TOOL_DETAILS':'1','CLAUDE_CODE_OTEL_SHUTDOWN_TIMEOUT_MS':'30000'})
b=base64.b64encode(json.dumps(cfg).encode()).decode()
subprocess.run(['sudo','/usr/local/bin/hearth-host','--root','/var/lib/hearth-spike','--pool','hearthspike','machine','ssh','ubu2','--',f'echo {b} | base64 -d > /etc/claude-code/managed-settings.json'],check=True,stdin=subprocess.DEVNULL)
PY
./probe.sh ubu2 "$HOME/spike-s3/rec-ubuntu" cc-content-expiry 'HEARTH_TOKEN_TTL=1 timeout 240 claude -p "SPIKE_TOOL SPIKE_CONTENT expiry and content" --allowedTools Bash < /dev/null'
# Preserve these configs for fixture provenance.
on 'cat /etc/claude-code/managed-settings.json' > claude-content-settings.json
on 'cat /etc/codex/requirements.toml' > codex-pinned-requirements.toml
hh machine stop ubu2
