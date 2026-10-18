set -eu
cd ~/spike-s3
hh() { sudo /usr/local/bin/hearth-host --root /var/lib/hearth-spike --pool hearthspike "$@"; }
on() { hh machine ssh ubu2 -- "$1" < /dev/null; }
hh machine start ubu2
on 'cp /etc/codex/managed_config.toml /tmp/codex-managed-before.toml; sed -i -e "s/log_user_prompt = false/log_user_prompt = true/" -e "s/model_provider = \"hearth\"/model_provider = \"openai\"/" -e "s|http://172.30.0.5:8790/v1|http://127.0.0.1:9/v1|" /etc/codex/managed_config.toml'
./probe.sh ubu2 "$HOME/spike-s3/rec-ubuntu" cx-system-content-pin 'timeout 90 codex exec --skip-git-repo-check --json -c model_provider=openai -c otel.log_user_prompt=false -c otel.exporter=none "SPIKE_CONTENT system enabled" < /dev/null'
on 'cp /tmp/codex-managed-before.toml /etc/codex/managed_config.toml'
hh machine stop ubu2
