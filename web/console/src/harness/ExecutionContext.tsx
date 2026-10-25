import { providerLabel } from "../components/ProviderField";
import type { Thread } from "../types";

export function ExecutionContext({ t, login }: { t: Thread; login: string }) {
  return <div className="composer-context" role="group" aria-label="Execution context">
    <span>Machine <code>{t.machine ?? "deleted"}</code></span>
    <span>Account <code>{login}</code></span>
    <span>Directory <code>{t.workdir}</code></span>
    <span>Provider <code>{providerLabel(t.provider ?? "builtin")}</code></span>
    <span>Model <code>{t.model}</code></span>
    <span>Mode <code>{t.mode}</code></span>
  </div>;
}
