import { Bot } from "lucide-react";
import { CompactSelect } from "./CompactSelect";
import { useProviders } from "../queries";
import type { ProviderInfo } from "../types";
import { ErrorNote } from "./ErrorNote";
import { Field } from "./Field";

const LABELS: Record<string, string> = { builtin: "Built-in", codex: "Codex", claude_agent: "Claude" };
export const providerLabel = (id: string) => LABELS[id] ?? "Other provider";

/** Availability is read for this machine. Hearth still authorizes creation;
 * selecting an adapter never changes the acting account or durable thread. */
export function ProviderField({ team, machine, value, onChange, compact = false }: {
  team: string; machine: string; value: string; onChange: (value: string) => void; compact?: boolean;
}) {
  const providers = useProviders(team, machine);
  const choices: ProviderInfo[] = (providers.error ? undefined : providers.data) ?? [{ id: "builtin", display_name: "Built-in", availability: { state: "available" as const } }];
  const missing = !choices.some(choice => choice.id === value);
  if (compact) return <div className="compact-provider">
    <CompactSelect label="Provider" icon={Bot} value={value} onChange={onChange} disabled={!machine} options={[
      ...choices.map(choice => ({ value: choice.id, label: choice.display_name + (choice.availability.state !== "available" ? ` — ${choice.availability.reason || choice.availability.state}` : ""), disabled: choice.availability.state !== "available" })),
      ...(missing ? [{ value, label: "Current provider — unavailable on this machine", disabled: true }] : []),
    ]} />
    {providers.isFetching && <span className="visually-hidden" role="status">Checking provider availability…</span>}
    {providers.error && <ErrorNote error={providers.error} what="provider availability; external providers cannot be selected" />}
  </div>;
  return <div>
    <Field label="Provider" hint="Fixed when a thread starts. Hearth keeps its machine, account and history.">
      <select value={value} onChange={event => onChange(event.target.value)} disabled={!machine}>
        {choices.map(choice => <option key={choice.id} value={choice.id} disabled={choice.availability.state !== "available"}>
          {choice.display_name}{choice.availability.state !== "available" ? ` — ${choice.availability.reason || choice.availability.state}` : ""}
        </option>)}
        {missing && <option value={value} disabled>Current provider — unavailable on this machine</option>}
      </select>
    </Field>
    {providers.isFetching && <p className="small dim" role="status">Checking provider availability…</p>}
    {providers.error && <ErrorNote error={providers.error} what="provider availability; external providers cannot be selected" />}
  </div>;
}
