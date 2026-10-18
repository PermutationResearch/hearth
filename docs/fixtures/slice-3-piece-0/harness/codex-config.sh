# Prints Codex system config for the spike: codex-config.sh <host ip> requirements|managed
ip=$1
if [ "$2" = requirements ]; then
cat <<T
allowed_login_methods = ["api"]
T
else
cat <<T
model_provider = "hearth"
model = "gpt-5.5"
check_for_update_on_startup = false

[model_providers.hearth]
name = "Hearth"
base_url = "http://$ip:8790/v1"
wire_api = "responses"

[model_providers.hearth.auth]
command = "/usr/local/bin/hearth-token"
args = ["openai"]

[otel]
exporter = { otlp-http = { endpoint = "http://$ip:4318/v1/logs", protocol = "json" } }
metrics_exporter = "none"
log_user_prompt = false

[feedback]
enabled = false
T
fi
