import { useState } from "react";
import { Dialog } from "../components/Dialog";
import { ErrorNote } from "../components/ErrorNote";
import { ago } from "../format";
import { useGrantActions, useGrants } from "../queries";
import { MACHINE_ROLES } from "../roles";
import type { Machine, MachineRole } from "../types";
import { Field } from "../components/Field";

const EMAIL = /^[^\s@]+@[^\s@]+$/;

const ROLE_HELP: Record<MachineRole, string> = {
  viewer: "sees it",
  editor: "also starts, stops and connects",
  owner: "also resizes, clones, shares and deletes",
};

export function ShareDialog({ team, m, open, onClose }: { team: string; m: Machine; open: boolean; onClose: () => void }) {
  return (
    <Dialog open={open} onClose={onClose} title={`Share ${m.name}`}>
      <ShareBody team={team} m={m} onClose={onClose} />
    </Dialog>
  );
}

function ShareBody({ team, m, onClose }: { team: string; m: Machine; onClose: () => void }) {
  const grants = useGrants(team, m.name, true);
  const { put, revoke } = useGrantActions(team, m.name);
  const [email, setEmail] = useState("");
  const [role, setRole] = useState<MachineRole>("editor");
  const emailOk = EMAIL.test(email.trim());

  return (
    <>
      <p className="dim">
        People must be members of the team. Team admins and owners can always manage every machine.
      </p>
      {grants.error && <ErrorNote error={grants.error} what="the grants" />}
      {grants.data && grants.data.length === 0 && <p>Nobody has a grant on {m.name} yet.</p>}
      {grants.data && grants.data.length > 0 && (
        <ul className="grants" aria-label="People with access">
          {grants.data.map((g) => (
            <li key={g.email}>
              <div>
                <div>{g.display_name ?? g.email}</div>
                <div className="dim small mono">
                  {g.email} · since {ago(g.added_at_unix)}
                </div>
              </div>
              <label>
                <span className="visually-hidden">Role for {g.email}</span>
                <select
                  value={g.role}
                  disabled={put.isPending}
                  onChange={(e) => put.mutate({ email: g.email, role: e.target.value as MachineRole })}
                >
                  {MACHINE_ROLES.map((r) => (
                    <option key={r} value={r}>
                      {r}
                    </option>
                  ))}
                </select>
              </label>
              <button
                type="button"
                className="secondary"
                disabled={revoke.isPending}
                onClick={() => revoke.mutate(g.email)}
                aria-label={`Revoke ${g.email}`}
              >
                Revoke
              </button>
            </li>
          ))}
        </ul>
      )}
      {revoke.error && <ErrorNote error={revoke.error} what={m.name} />}
      <form
        noValidate
        className="add-grant"
        onSubmit={(e) => {
          e.preventDefault();
          if (!emailOk) return;
          put.mutate({ email: email.trim(), role }, { onSuccess: () => setEmail("") });
        }}
      >
        <h3>Add someone</h3>
        <div className="row">
          <Field label="Email" error={email !== "" && !emailOk ? "Enter an email address." : undefined}>
            <input type="email" value={email} onChange={(e) => setEmail(e.target.value)} autoComplete="off" />
          </Field>
          <Field label="Role" hint={ROLE_HELP[role]}>
            <select value={role} onChange={(e) => setRole(e.target.value as MachineRole)}>
              {MACHINE_ROLES.map((r) => (
                <option key={r} value={r}>
                  {r}
                </option>
              ))}
            </select>
          </Field>
        </div>
        {put.error && <ErrorNote error={put.error} what={m.name} />}
        <footer className="dialog-foot">
          <button type="button" className="secondary" onClick={onClose}>
            Done
          </button>
          <button type="submit" disabled={!emailOk || put.isPending}>
            {put.isPending ? "Sharing…" : "Share"}
          </button>
        </footer>
      </form>
    </>
  );
}
