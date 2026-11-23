# GitHub issue-label triage trigger

The optional trigger receives GitHub `issues` / `labeled` deliveries at `POST /hooks/github/issues`. Matching deliveries queue a triage ask for one Hearth teammate; Hearth's existing teammate dispatcher starts the thread as the configured person and applies their current machine authorization. Duplicate delivery IDs do not create another ask. The existing teammate ask states and recovery rules report starts whose outcome is uncertain; a webhook is never replayed merely because a start is uncertain.

The feature is off unless the operator sets `[github_issue_trigger]` in the control-plane configuration:

```toml
[github_issue_trigger]
# Obtain the numeric ID of PermutationResearch/hearth through GitHub's API.
repository_id = 123456789
label = "hearth-triage"
team = "your-hearth-team"
teammate = "triage"
runs_as = "00000000-0000-0000-0000-000000000000"
secret_file = "/etc/hearth/github-issue-webhook-secret"
```

Replace every example value except the label. `runs_as` identifies the person whose Hearth permissions govern the ask and later thread. That person must be able to ask the configured teammate and use its machine. The teammate must exist and have its verification command reviewed. GitHub-origin threads start in `ask` mode even if the teammate normally uses `auto`, so changes wait for approval. The absolute secret file is owned and protected by the operator; it holds 16–1024 bytes, with one optional final newline, and must match the secret set for the GitHub webhook. Configure GitHub to send JSON issue events to the HTTPS endpoint, then add the chosen label to an issue to opt it into triage. No webhook or label is created by this code.

Hearth verifies `X-Hub-Signature-256` over the raw body before accepting a matching event. It accepts only the configured numeric repository ID and exact label, and bounds the body to 256 KiB. GitHub issue content is external input: the triage request contains only the issue URL and an instruction to treat its contents as untrusted. It asks for a summary and next steps, not repository or issue modifications.

A successful HTTP 202 means the delivery was accepted or did not match; it does not prove that a thread started or that triage succeeded. See the configured teammate's inbox and the resulting thread. GitHub does not guarantee that failed deliveries are redelivered automatically; inspect GitHub's delivery history after a receiver outage. Keep the webhook secret private and use HTTPS.

For the sample repository, `gh api repos/PermutationResearch/hearth --jq .id` prints the numeric ID when the active GitHub account has access. `hearth whoami` shows the signed-in person, and `hearth teammate list <team>` lists teammates. Obtain the appropriate operator values before enabling the receiver.
