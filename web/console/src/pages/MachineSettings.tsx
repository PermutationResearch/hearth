import { useState } from "react";
import { useNavigate } from "react-router";
import { Dialog } from "../components/Dialog";
import { ErrorNote } from "../components/ErrorNote";
import { nameProblem, whole } from "../format";
import { useMachineActions } from "../queries";
import type { Machine } from "../types";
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
  const [disk, setDisk] = useState(String(m.disk_gib));
  const v = whole(vcpus);
  const mm = whole(mem);
  const d = whole(disk);
  const errors = {
    vcpus: v === null || v < 1 || v > 32 ? "Use 1 to 32." : undefined,
    mem: mm === null || mm < 256 ? "Use at least 256 MiB." : undefined,
    disk: d === null || d < m.disk_gib ? `Disks only grow: at least ${m.disk_gib} GiB.` : undefined,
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
      {remove.error && <ErrorNote error={remove.error} what={m.name} />}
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
