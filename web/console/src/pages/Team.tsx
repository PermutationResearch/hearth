import { Building2 } from "lucide-react";
import { ConsolePage } from "../components/ConsolePage";
import { useState } from "react";
import { useParams } from "react-router";
import { Dialog } from "../components/Dialog";
import { ErrorNote } from "../components/ErrorNote";
import { ago } from "../format";
import { useMe, useMemberActions, useMembers } from "../queries";
import { assignableRoles, canChangeMember, isTeamAdmin } from "../roles";
import type { Member, TeamRole } from "../types";
import { Field } from "../components/Field";
import { TableWrap } from "../components/TableWrap";

const EMAIL = /^[^\s@]+@[^\s@]+$/;

const ROLE_HELP: Record<TeamRole, string> = {
  member: "creates machines and uses those shared with them",
  admin: "also manages members and every machine, and reads the audit log",
  owner: "also makes and removes owners",
};

export function Team() {
  const { team = "" } = useParams();
  const me = useMe();
  const members = useMembers(team);
  const actions = useMemberActions(team);
  const [removing, setRemoving] = useState<Member | null>(null);
  const membership = me.data?.teams.find((t) => t.slug === team);
  const mine = membership?.role;
  const myEmail = me.data?.user.email?.toLowerCase();
  const owners = members.data?.filter((m) => m.role === "owner").length ?? 0;
  const error = actions.setRole.error;

  return (
    <ConsolePage title="Members" description="The people and permissions in your shared workspace." icon={Building2} area={membership?.name ?? team}>
      {members.error && <ErrorNote error={members.error} what={`team ${team}`} />}
      {members.isPending && <p role="status">Loading members…</p>}
      {members.data && (
        <TableWrap label="Members">
          <table>
            <thead>
              <tr>
                <th scope="col">Person</th>
                <th scope="col">Role</th>
                <th scope="col">Added</th>
                <th scope="col">
                  <span className="visually-hidden">Actions</span>
                </th>
              </tr>
            </thead>
            <tbody>
              {members.data.map((m) => {
                const you = m.email.toLowerCase() === myEmail;
                const changeable = canChangeMember(mine, m.role, owners);
                const lastOwner = m.role === "owner" && owners <= 1;
                return (
                  <tr key={m.email}>
                    <td>
                      <div>
                        {m.display_name ?? m.email} {you && <span className="tag">you</span>}
                      </div>
                      <div className="dim small mono">{m.email}</div>
                    </td>
                    <td>
                      {changeable ? (
                        <label>
                          <span className="visually-hidden">Role for {m.email}</span>
                          <select
                            value={m.role}
                            disabled={actions.setRole.isPending}
                            onChange={(e) => actions.setRole.mutate({ email: m.email, role: e.target.value as TeamRole })}
                          >
                            {assignableRoles(mine).map((r) => (
                              <option key={r} value={r}>
                                {r}
                              </option>
                            ))}
                          </select>
                        </label>
                      ) : (
                        <>
                          {m.role}
                          {lastOwner && <div className="dim small">The team's only owner: make another owner first</div>}
                        </>
                      )}
                    </td>
                    <td className="nowrap">{ago(m.added_at_unix)}</td>
                    <td className="actions">
                      {changeable && (
                        <button type="button" className="secondary" onClick={() => setRemoving(m)}>
                          {you ? "Leave" : "Remove"}
                        </button>
                      )}
                    </td>
                  </tr>
                );
              })}
            </tbody>
          </table>
        </TableWrap>
      )}
      {error && <ErrorNote error={error} what={`team ${team}`} />}
      {isTeamAdmin(mine) && <AddMember team={team} mine={mine!} />}
      <Dialog open={removing !== null} onClose={() => setRemoving(null)} title="Remove from team">
        {removing && <RemoveForm team={team} member={removing} onClose={() => setRemoving(null)} />}
      </Dialog>
    </ConsolePage>
  );
}

function RemoveForm({ team, member, onClose }: { team: string; member: Member; onClose: () => void }) {
  const { remove } = useMemberActions(team);
  return (
    <form
      onSubmit={(e) => {
        e.preventDefault();
        remove.mutate(member.email, { onSuccess: onClose });
      }}
    >
      <p>
        Remove <span className="mono">{member.email}</span> from the team? Their grants on the team's machines are
        removed and they get no new certificates; ones already issued expire within five minutes.
      </p>
      {remove.error && <ErrorNote error={remove.error} what={`team ${team}`} />}
      <footer className="dialog-foot">
        <button type="button" className="secondary" onClick={onClose}>
          Cancel
        </button>
        <button type="submit" className="danger" data-autofocus disabled={remove.isPending}>
          {remove.isPending ? "Removing…" : "Remove"}
        </button>
      </footer>
    </form>
  );
}

function AddMember({ team, mine }: { team: string; mine: TeamRole }) {
  const { add } = useMemberActions(team);
  const [email, setEmail] = useState("");
  const [role, setRole] = useState<TeamRole>("member");
  const emailOk = EMAIL.test(email.trim());
  return (
    <section className="card add-member" aria-labelledby="add-member">
      <h2 id="add-member">Add someone</h2>
      <p className="dim">They must have signed in to this control plane once, so the team can find them.</p>
      <form
        noValidate
        onSubmit={(e) => {
          e.preventDefault();
          if (emailOk) add.mutate({ email: email.trim(), role }, { onSuccess: () => setEmail("") });
        }}
      >
        <div className="row">
          <Field label="Email" error={email !== "" && !emailOk ? "Enter an email address." : undefined}>
            <input type="email" value={email} onChange={(e) => setEmail(e.target.value)} autoComplete="off" />
          </Field>
          <Field label="Role" hint={ROLE_HELP[role]}>
            <select value={role} onChange={(e) => setRole(e.target.value as TeamRole)}>
              {assignableRoles(mine).map((r) => (
                <option key={r} value={r}>
                  {r}
                </option>
              ))}
            </select>
          </Field>
        </div>
        {add.error && <ErrorNote error={add.error} what={`team ${team}`} />}
        <button type="submit" disabled={!emailOk || add.isPending}>
          {add.isPending ? "Adding…" : "Add to team"}
        </button>
      </form>
    </section>
  );
}
