import { Activity, ArrowUpRight, History, LayoutGrid, Network, Settings2, Terminal, Users } from "lucide-react";
import { useEffect, useState } from "react";
import { Link, useParams } from "react-router";
import { ErrorNote } from "../components/ErrorNote";
import { STROKE } from "../components/Glyphs";
import { MachineResources } from "../components/MachineResources";
import { StateBadge } from "../components/StateBadge";
import { ago, minutes, sshFingerprint, sshHost, stateBadge } from "../format";
import { useMachine, useMachineUsage, useMachines, useMe } from "../queries";
import { can, isTeamAdmin } from "../roles";
import type { Machine, MachineUsage } from "../types";
import { ConnectPanel } from "./ConnectPanel";
import { DurableState } from "./DurableState";
import { MachineActivity } from "./MachineActivity";
import { MachineCheckpoints } from "./MachineCheckpoints";
import { MachinePreviews } from "./MachinePreviews";
import { Accounts, CloneDialog, DeleteDialog, IdleLimit, ResizeDialog } from "./MachineSettings";
import { PowerButton } from "./PowerButton";
import { ShareDialog } from "./ShareDialog";

type Open = null | "share" | "resize" | "clone" | "delete";

export function MachineDetail() {
  const { team = "", name = "" } = useParams();
  const machine = useMachine(team, name);
  const me = useMe();
  const [open, setOpen] = useState<Open>(null);
  const teamRole = me.data?.teams.find((t) => t.slug === team)?.role;

  return (
    <>
      <p className="crumbs">
        <Link to={`/machines/${encodeURIComponent(team)}`}>Machines</Link> <span aria-hidden="true">/</span>{" "}
        <span className="mono">{name}</span>
      </p>
      {machine.error && <ErrorNote error={machine.error} what={`${team}/${name}`} />}
      {machine.isPending && <p role="status">Loading…</p>}
      {machine.data && (
        <Loaded
          team={team}
          m={machine.data}
          me={me.data?.user.email ?? null}
          teamAdmin={isTeamAdmin(teamRole)}
          open={open}
          setOpen={setOpen}
        />
      )}
    </>
  );
}

function Loaded({ team, m, me, teamAdmin, open, setOpen }: {
  team: string;
  m: Machine;
  me: string | null;
  teamAdmin: boolean;
  open: Open;
  setOpen: (o: Open) => void;
}) {
  const close = () => setOpen(null);
  const owner = can(m.my_role, "configure");
  const note = stateBadge(m).note;
  const usage = useMachineUsage(team).data?.find((u) => u.machine === m.id);
  return (
    <div className="machine-dashboard machine-detail-page">
      <div className="page-head">
        <div>
          <p className="machine-eyebrow">Persistent machine</p>
          <h1>{m.name}</h1>
          <p className="sub mono">{sshHost(team, m.name)}</p>
        </div>
        <div className="head-actions">
          <Link className="button secondary" to={`/machines/${encodeURIComponent(team)}/${encodeURIComponent(m.name)}/threads`}>
            Threads <ArrowUpRight size={15} strokeWidth={STROKE} aria-hidden="true" />
          </Link>
          <Link className="button secondary" to={`/machines/${encodeURIComponent(team)}/${encodeURIComponent(m.name)}/tasks`}>
            Tasks <ArrowUpRight size={15} strokeWidth={STROKE} aria-hidden="true" />
          </Link>
          {can(m.my_role, "ssh") && (
            <Link className="button secondary" to={`/machines/${encodeURIComponent(team)}/${encodeURIComponent(m.name)}/terminal`}>
              <Terminal size={15} strokeWidth={STROKE} aria-hidden="true" /> Terminal
            </Link>
          )}
          <PowerButton team={team} machine={m} />
          {m.can_share && (
            <button type="button" className="secondary" onClick={() => setOpen("share")}>Share</button>
          )}
        </div>
      </div>

      <div className="machine-state-line">
        <span role="status" aria-label="Machine state"><StateBadge machine={m} /></span>
        <span className="dim small">Last reported state</span>
        {note && <span className="dim small">{note}</span>}
      </div>
      <nav className="machine-section-nav" aria-label="Machine sections">
        <a href="#overview"><LayoutGrid size={16} strokeWidth={STROKE} aria-hidden="true" /> Overview</a>
        {can(m.my_role, "ssh") && <a href="#connect"><Terminal size={16} strokeWidth={STROKE} aria-hidden="true" /> Connect</a>}
        <a href="#accounts"><Users size={16} strokeWidth={STROKE} aria-hidden="true" /> Accounts</a>
        {can(m.my_role, "restore") && <a href="#checkpoints"><History size={16} strokeWidth={STROKE} aria-hidden="true" /> Checkpoints</a>}
        {owner && <a href="#manage"><Settings2 size={16} strokeWidth={STROKE} aria-hidden="true" /> Manage</a>}
        {teamAdmin && <a href="#activity"><Activity size={16} strokeWidth={STROKE} aria-hidden="true" /> Activity</a>}
      </nav>

      <section className="machine-overview" aria-labelledby="overview">
        <div className="machine-section-head"><h2 id="overview">Overview</h2><span className="dim small">{sampleLine(usage)}</span></div>
        <MachineResources machine={m} usage={usage} />
        <p className="machine-measurement-note">
          {usage && !usage.stale
            ? "Measured on its host. CPU counts Firecracker's own work with the guest's. Memory is what the host holds for it: pages the guest touched stay held. Disk is what was written to its volume; deleted files count until the guest discards them. Network activity is not measured."
            : "Capacity is not current usage. Network activity is not measured."}
        </p>
      </section>

      <div className="machine-identity-grid">
        <section aria-labelledby="facts" className="card machine-information">
          <h2 id="facts">Machine</h2>
          <dl className="facts">
            <dt>Image</dt><dd className="mono">{m.image}</dd>
            <dt>Idle stop</dt>
            <dd>{owner ? <IdleLimit team={team} m={m} /> : `after ${minutes(m.idle_stop_minutes)} without connections`}</dd>
            <dt>Your role</dt><dd>{m.my_role ?? "—"}</dd>
            {usage && <><dt>Host build</dt><dd>{HOST_BUILD[usage.host_build]}</dd></>}
            {m.cloned_from && (
              <><dt>Cloned from</dt><dd><ClonedFrom team={team} id={m.cloned_from} /></dd></>
            )}
            {m.trial_of && (
              <><dt>Trial copy of</dt><dd><ClonedFrom team={team} id={m.trial_of} /></dd></>
            )}
          </dl>
        </section>
        <section aria-labelledby="network" className="card machine-network">
          <h2 id="network"><Network size={18} strokeWidth={STROKE} aria-hidden="true" /> Guest network</h2>
          <p className="machine-network-address mono">{m.guest_ip ?? "Not assigned"}</p>
          <p className="dim small">{m.guest_ip ? "On its host's network" : "No guest address reported"}</p>
          <dl className="facts"><dt>Host key</dt><dd><HostKey publicKey={m.guest_host_key} /></dd></dl>
        </section>
      </div>

      {can(m.my_role, "ssh") && <ConnectPanel team={team} name={m.name} />}
      <Accounts team={team} m={m} owner={owner} />
      <DurableState team={team} name={m.name} me={me} />
      <MachinePreviews team={team} m={m} canRevoke={can(m.my_role, "ssh")} />
      {can(m.my_role, "restore") && <MachineCheckpoints team={team} m={m} />}
      {owner && (
        <section aria-labelledby="manage" className="card">
          <h2 id="manage">Manage</h2>
          <p className="dim">Resizing and cloning need the machine stopped. Disks only grow.</p>
          <div className="button-row">
            <button type="button" className="secondary" onClick={() => setOpen("resize")}>Resize…</button>
            <button type="button" className="secondary" onClick={() => setOpen("clone")}>Clone…</button>
            <button type="button" className="danger" onClick={() => setOpen("delete")}>Delete…</button>
          </div>
        </section>
      )}
      {teamAdmin && <MachineActivity team={team} name={m.name} />}
      {m.can_share && <ShareDialog team={team} m={m} open={open === "share"} onClose={close} />}
      {owner && (
        <>
          <ResizeDialog team={team} m={m} open={open === "resize"} onClose={close} />
          <CloneDialog team={team} m={m} open={open === "clone"} onClose={close} />
          <DeleteDialog team={team} m={m} open={open === "delete"} onClose={close} />
        </>
      )}
    </div>
  );
}

function HostKey({ publicKey }: { publicKey: string | null }) {
  const [fp, setFp] = useState<string | null | undefined>(undefined);
  useEffect(() => {
    let live = true;
    if (publicKey) sshFingerprint(publicKey).then((f) => live && setFp(f));
    return () => {
      live = false;
    };
  }, [publicKey]);
  if (!publicKey) return <span className="dim">Not known until it has booted once</span>;
  if (fp === undefined) return <span className="dim">…</span>;
  return (
    <span>
      <span className="mono">{fp ?? publicKey.split(/\s+/)[0]}</span>{" "}
      <span className="dim small">{fp ? publicKey.split(/\s+/)[0] : "(fingerprint needs https)"}</span>
    </span>
  );
}

function ClonedFrom({ team, id }: { team: string; id: string }) {
  const machines = useMachines(team);
  const source = machines.data?.find((x) => x.id === id);
  if (!source) return <span className="dim">a machine you can't see, or one since deleted</span>;
  return (
    <Link to={`/machines/${encodeURIComponent(team)}/${encodeURIComponent(source.name)}`} className="mono">
      {source.name}
    </Link>
  );
}

const HOST_BUILD: Record<MachineUsage["host_build"], string> = {
  same: "Same as the control plane",
  different: "Different from the control plane",
  unknown: "Not known",
};

/** When the figures were measured, or why there are none. */
function sampleLine(usage: MachineUsage | undefined): string {
  if (!usage) return "Configured capacity";
  if (usage.stale || usage.sampled_at_unix === null) return "No recent sample · configured capacity";
  return `Measured ${ago(usage.sampled_at_unix)}`;
}
