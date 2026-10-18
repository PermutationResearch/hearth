# Writes Claude Code managed settings for the spike: python3 claude-managed.py <host ip> <machine> <variant>
# variant "lock": full lock-down incl. DISABLE_TELEMETRY + NONESSENTIAL_TRAFFIC; "otel-only": same minus those two.
import json, sys
ip, machine, variant = sys.argv[1:4]
env = {
    "ANTHROPIC_BASE_URL": f"http://{ip}:8790",
    "DISABLE_ERROR_REPORTING": "1", "DISABLE_UPDATES": "1",
    "CLAUDE_CODE_ENABLE_TELEMETRY": "1", "OTEL_LOGS_EXPORTER": "otlp", "OTEL_METRICS_EXPORTER": "otlp",
    "OTEL_EXPORTER_OTLP_PROTOCOL": "http/json", "OTEL_EXPORTER_OTLP_ENDPOINT": f"http://{ip}:4318",
    "OTEL_LOGS_EXPORT_INTERVAL": "1000", "OTEL_METRIC_EXPORT_INTERVAL": "3000",
    "OTEL_METRICS_INCLUDE_VERSION": "true", "OTEL_RESOURCE_ATTRIBUTES": f"hearth.machine={machine}", "CLAUDE_CODE_OTEL_SHUTDOWN_TIMEOUT_MS": "15000",
}
if variant == "lock":
    env.update({"DISABLE_TELEMETRY": "1", "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC": "1"})
print(json.dumps({"env": env, "allowedProviders": ["customEndpoint"],
                  "apiKeyHelper": "/usr/local/bin/hearth-token anthropic",
                  "skipWebFetchPreflight": True}, indent=1))
