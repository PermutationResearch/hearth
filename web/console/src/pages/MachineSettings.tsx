import { useState } from "react";
import { useNavigate } from "react-router";
import { Dialog } from "../components/Dialog";
import { ErrorNote } from "../components/ErrorNote";
import { nameProblem, whole } from "../format";
import { useAccounts, useMachineActions } from "../queries";
import { useMachineOwners } from "../machines/queries";
import type { Machine, MachineAccount } from "../types";
import { Field } from "../components/Field";

const machineUrl = (team: string, name: string) => `/machines/${encodeURIComponent(team)}/${encodeURIComponent(name)}`;

/** Owner-only: stop the machine after this many minutes without connections. */
export function IdleLimit({ team, m }: { team: string; m: Machine }) {
  const { configure } = useMachineActions(team, m.name);
  const [value, setValue] = useState(String(m.idle_stop_minutes));
  const n = whole(value);
  const valid = n !== null && n >= 1 && n <= 1440;
  const changed = n !== m.idle_stop_minutes;
  return (
    <form
      className="inline-form"
      onSubmit={(e) => {
        e.preventDefault();
        if (valid && changed) configure.mutate(n!);
      }}
    >
      <label>
        <span className="visually-hidden">Idle stop, minutes</span>
        <input inputMode="numeric" value={value} onChange={(e) => setValue(e.target.value)} className="narrow" aria-invalid={!valid} />
      </label>{" "}
      minutes without connections{" "}
      {changed && (
        <button type="submit" className="secondary" disabled={!valid || configure.isPending}>
          Save
        </button>
      )}
      {!valid && <span className="field-error">Use 1 to 1440 minutes.</span>}
      {configure.error && <ErrorNote error={configure.error} what={m.name} />}
    </form>
  );
}

const ACCOUNT_STATUS: Record<MachineAccount["status"], string> = {
  active: "active",
  next_start: "created at next start",
  locks_at_next_start: "locked at next start",
  locked: "locked, home kept",
  reprovision_required: "re-provision required (quarantined)",
};

/** Account eligibility and the explicit owner-only unprivileged cutover. */
export function Accounts({ team, m, owner }: { team: string; m: Machine; owner: boolean }) {
  const accounts = useAccounts(team, m.name, true);
  const { reprovisionAccounts, stop } = useMachineActions(team, m.name);
  const quarantined = accounts.data?.some((a) => a.status === "reprovision_required");
  const owners = useMachineOwners(team, m.name, !owner && quarantined === true);
  return (
    <section aria-labelledby="accounts" className="card">
      <h2 id="accounts">Accounts</h2>
      <details className="section-note">
        <summary>
          People log in as themselves, never as root. <span className="learn-more">Learn more</span>
        </summary>
        <p>
          Accounts are unprivileged; ordinary account changes take effect when {m.name} next starts. Only the owner can
          re-provision accounts. This rewrites the complete account roster and starts the stopped machine.
        </p>
      </details>
      {quarantined && <p role="status">Machine access is quarantined until an owner explicitly re-provisions its accounts. A normal start does not clear quarantine.{!owner && " Ask a machine owner to restore access."}</p>}
      {quarantined && !owner && owners.data && owners.data.some((person) => person.email) && (
        <p>Contact an owner: {owners.data.filter((person) => person.email).map((person, index) => (
          <span key={person.email}>{index > 0 && ", "}<a href={`mailto:${encodeURIComponent(person.email!)}`}>{person.email}</a></span>
        ))}</p>
      )}
      {quarantined && !owner && (owners.isError || (owners.data && !owners.data.some((person) => person.email))) && (
        <p>Owner contact details are unavailable. Contact a team administrator for help restoring access.</p>
      )}
      {quarantined && owner && m.state === "running" && (
        <button type="button" className="secondary" disabled={stop.isPending || reprovisionAccounts.isPending} onClick={() => stop.mutate()}>
          {stop.isPending ? "Stopping…" : "Stop machine"}
        </button>
      )}
      {stop.error && <ErrorNote error={stop.error} what={m.name} />}
      {owner && (
        <>
          {m.state !== "stopped" && <p className="dim">Stop {m.name} before re-provisioning accounts. This action never stops it for you.</p>}
          <button
            type="button"
            className="secondary"
            disabled={m.state !== "stopped" || reprovisionAccounts.isPending}
            onClick={() => {
              if (m.state === "stopped" && !reprovisionAccounts.isPending) reprovisionAccounts.mutate();
            }}
          >
            {reprovisionAccounts.isPending ? "Re-provisioning accounts…" : "Re-provision accounts and start"}
          </button>
        </>
      )}
      {accounts.error && <ErrorNote error={accounts.error} what={`${m.name} accounts`} />}
      {accounts.data && accounts.data.length === 0 && <p className="dim">Nobody can connect yet.</p>}
      {accounts.data && accounts.data.length > 0 && (
        <div className="table-wrap">
          <table>
            <thead>
              <tr>
                <th scope="col">Login</th>
                <th scope="col">Person</th>
                <th scope="col">Account</th>
              </tr>
            </thead>
            <tbody>
              {accounts.data.map((a) => (
                <tr key={a.login ?? a.email ?? ""}>
                  <td className="mono">{a.login ?? "—"}</td>
                  <td>{a.display_name ?? a.email ?? "—"}</td>
                  <td>{ACCOUNT_STATUS[a.status]}</td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}
      {reprovisionAccounts.error && <ErrorNote error={reprovisionAccounts.error} what="account re-provisioning" />}
    </section>
  );
}

export function ResizeDialog({ team, m, open, onClose }: { team: string; m: Machine; open: boolean; onClose: () => void }) {
  return (
    <Dialog open={open} onClose={onClose} title={`Resize ${m.name}`}>
      <ResizeForm team={team} m={m} onClose={onClose} />
    </Dialog>
  );
}

function ResizeForm({ team, m, onClose }: { team: string; m: Machine; onClose: () => void }) {
  const { resize } = useMachineActions(team, m.name);
  const [vcpus, setVcpus] = useState(String(m.vcpus));
  const [mem, setMem] = useState(String(m.mem_mib));
  const [disk, setDisk] = useState(m.disk_gib == null ? "" : String(m.disk_gib));
  const v = whole(vcpus);
  const mm = whole(mem);
  const d = whole(disk);
  const errors = {
    vcpus: v === null || v < 1 || v > 32 ? "Use 1 to 32." : undefined,
    mem: mm === null || mm < 256 ? "Use at least 256 MiB." : undefined,
    disk: disk === "" && m.disk_gib == null ? undefined : d === null || d < (m.disk_gib ?? 1) ? `Disks only grow: at least ${m.disk_gib ?? 1} GiB.` : undefined,
  };
  const body = {
    ...(v !== m.vcpus && v !== null ? { vcpus: v } : {}),
    ...(mm !== m.mem_mib && mm !== null ? { mem_mib: mm } : {}),
    ...(d !== m.disk_gib && d !== null ? { disk_gib: d } : {}),
  };
  const valid = !errors.vcpus && !errors.mem && !errors.disk && Object.keys(body).length > 0;
  const running = m.state !== "stopped";
  return (
    <form
      noValidate
      onSubmit={(e) => {
        e.preventDefault();
        if (valid && !running) resize.mutate(body, { onSuccess: onClose });
      }}
    >
      {running && <p className="error">Stop {m.name} before resizing it.</p>}
      <div className="row">
        <Field label="vCPUs" error={errors.vcpus}>
          <input inputMode="numeric" value={vcpus} onChange={(e) => setVcpus(e.target.value)} />
        </Field>
        <Field label="Memory (MiB)" error={errors.mem}>
          <input inputMode="numeric" value={mem} onChange={(e) => setMem(e.target.value)} />
        </Field>
        <Field label="Disk (GiB)" error={errors.disk}>
          <input inputMode="numeric" value={disk} onChange={(e) => setDisk(e.target.value)} />
        </Field>
      </div>
      {resize.error && <ErrorNote error={resize.error} what={m.name} />}
      <footer className="dialog-foot">
        <button type="button" className="secondary" onClick={onClose}>
          Cancel
        </button>
        <button type="submit" disabled={!valid || running || resize.isPending}>
          {resize.isPending ? "Resizing…" : "Resize"}
        </button>
      </footer>
    </form>
  );
}

export function CloneDialog({ team, m, open, onClose }: { team: string; m: Machine; open: boolean; onClose: () => void }) {
  return (
    <Dialog open={open} onClose={onClose} title={`Clone ${m.name}`}>
      <CloneForm team={team} m={m} onClose={onClose} />
    </Dialog>
  );
}

function CloneForm({ team, m, onClose }: { team: string; m: Machine; onClose: () => void }) {
  const { clone } = useMachineActions(team, m.name);
  const navigate = useNavigate();
  const [name, setName] = useState("");
  const problem = nameProblem(name);
  const running = m.state !== "stopped";
  return (
    <form
      noValidate
      onSubmit={(e) => {
        e.preventDefault();
        if (problem || running) return;
        clone.mutate(name, {
          onSuccess: () => {
            onClose();
            navigate(machineUrl(team, name));
          },
        });
      }}
    >
      <p>The clone starts with a copy of {m.name}'s disk and its own name and address.</p>
      {running && <p className="error">Stop {m.name} before cloning it.</p>}
      <Field label="New machine name" error={name !== "" && problem ? problem : undefined}>
        <input value={name} onChange={(e) => setName(e.target.value)} data-autofocus autoComplete="off" spellCheck={false} className="mono" />
      </Field>
      {clone.error && <ErrorNote error={clone.error} what={m.name} />}
      <footer className="dialog-foot">
        <button type="button" className="secondary" onClick={onClose}>
          Cancel
        </button>
        <button type="submit" disabled={!!problem || running || clone.isPending}>
          {clone.isPending ? "Cloning…" : "Clone"}
        </button>
      </footer>
    </form>
  );
}

export function DeleteDialog({ team, m, open, onClose }: { team: string; m: Machine; open: boolean; onClose: () => void }) {
  return (
    <Dialog open={open} onClose={onClose} title={`Delete ${m.name}`}>
      <DeleteForm team={team} m={m} onClose={onClose} />
    </Dialog>
  );
}

/** Deleting destroys the disk, so the name must be typed out. */
export function DeleteForm({ team, m, onClose }: { team: string; m: Pick<Machine, "name" | "state">; onClose: () => void }) {
  const { remove } = useMachineActions(team, m.name);
  const navigate = useNavigate();
  const [typed, setTyped] = useState("");
  const confirmed = typed === m.name;
  // The host refuses to delete a running machine.
  const running = m.state !== "stopped";
  return (
    <form
      onSubmit={(e) => {
        e.preventDefault();
        if (!confirmed || running) return;
        remove.mutate(undefined, {
          onSuccess: () => {
            onClose();
            navigate(`/machines/${encodeURIComponent(team)}`, { replace: true });
          },
        });
      }}
    >
      <p>
        This destroys <span className="mono">{m.name}</span> and its disk. It cannot be undone.
      </p>
      {running && <p className="error">Stop {m.name} before deleting it.</p>}
      <Field label={`Type ${m.name} to confirm`}>
        <input value={typed} onChange={(e) => setTyped(e.target.value)} autoComplete="off" spellCheck={false} className="mono" />
      </Field>
      {remove.error && <><ErrorNote error={remove.error} what={m.name} /><p>Deletion was not confirmed. Check the machine and retry deletion when the host is available.</p></>}
      <footer className="dialog-foot">
        <button type="button" className="secondary" onClick={onClose}>
          Cancel
        </button>
        <button type="submit" className="danger" disabled={!confirmed || running || remove.isPending}>
          {remove.isPending ? "Deleting…" : "Delete machine"}
        </button>
      </footer>
    </form>
  );
}
