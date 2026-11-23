import { Activity, ArrowUpRight, History, LayoutGrid, Settings2, Terminal, Users } from "lucide-react";
import { useEffect, useState } from "react";
import { Link, useLocation, useParams } from "react-router";
import { ErrorNote } from "../components/ErrorNote";
import { STROKE } from "../components/Glyphs";
import { MachineResources } from "../components/MachineResources";
import { StateBadge } from "../components/StateBadge";
import { ago, minutes, sshFingerprint, sshHost, stateBadge } from "../format";
import { useMachine, useMachineUsage, useMachines, useMe } from "../queries";
import { useCreationRecovery, useLaunchRecovery, useMachineActions } from "../machines/queries";
import { can, isTeamAdmin } from "../roles";
import type { Machine, MachineUsage } from "../types";
import { ConnectPanel } from "./ConnectPanel";
import { DurableState } from "./DurableState";
import { MachineActivity } from "./MachineActivity";
import { MachineCheckpoints } from "./MachineCheckpoints";
import { MachineOutbound } from "./MachineOutbound";
import { MachinePreviews } from "./MachinePreviews";
import { MachineRoutes } from "./MachineRoutes";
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
  const recovery = useCreationRecovery(team, m.name, m.state === "creating");
  const launch = useLaunchRecovery(team, m.name, m.state !== "creating");
  const { reconcileLaunch, stop: stopForLaunch } = useMachineActions(team, m.name);
  const location = useLocation();
  // Each section is a tab, picked by the address's #hash so links to a
  // section keep working; a tab this person may not see falls back to the
  // overview.
  const tabs = [
    { id: "overview", label: "Overview", Icon: LayoutGrid, shown: true },
    { id: "connect", label: "Connect", Icon: Terminal, shown: can(m.my_role, "ssh") },
    { id: "accounts", label: "Accounts", Icon: Users, shown: true },
    { id: "checkpoints", label: "Checkpoints", Icon: History, shown: can(m.my_role, "restore") },
    { id: "manage", label: "Manage", Icon: Settings2, shown: owner },
    { id: "activity", label: "Activity", Icon: Activity, shown: teamAdmin },
  ].filter((tab) => tab.shown);
  const current = tabs.find((tab) => `#${tab.id}` === location.hash)?.id ?? "overview";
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
        <span className="dim small">{stateLine(usage)}</span>
        {note && <span className="dim small">{note}</span>}
      </div>
      {m.state === "creating" && recovery.data?.status === "resource_present" && (
        <p role="status">Hearth cannot inspect its host resources. Contact the host operator for {recovery.data.host} / {recovery.data.host_machine_name}. Hearth will retry after the resources are recovered.</p>
      )}
      {m.state === "creating" && recovery.data?.status === "host_unavailable" && (
        <p role="status">Hearth cannot check this machine on its host. Recovery will retry automatically.</p>
      )}
      {launch.isError && (
        <section className="card" aria-label="Launch recovery status">
          <p role="status">Hearth cannot check launch recovery on the host. Check the host and try again.</p>
          <button type="button" className="secondary" disabled={launch.isFetching} onClick={() => void launch.refetch()}>
            {launch.isFetching ? "Checking…" : "Check launch recovery again"}
          </button>
        </section>
      )}
      {!launch.isError && launch.data?.incomplete && (
        <section className="card" aria-label="Launch recovery">
          <p role="status">Launch recovery needs attention. {launch.data.running ? "Stop the machine before retrying." : "Retry recovery; Hearth will explain any remaining obstruction."}</p>
          {launch.data.reason && <p>Host reports: {launch.data.reason}</p>}
          {can(m.my_role, "stop") && launch.data.running && (
            <button type="button" className="secondary" disabled={stopForLaunch.isPending} onClick={() => stopForLaunch.mutate()}>
              {stopForLaunch.isPending ? "Stopping…" : "Stop machine"}
            </button>
          )}
          {can(m.my_role, "stop") && !launch.data.running && (
            <button type="button" className="secondary" disabled={reconcileLaunch.isPending} onClick={() => reconcileLaunch.mutate()}>
              {reconcileLaunch.isPending ? "Retrying…" : "Retry launch recovery"}
            </button>
          )}
          {stopForLaunch.error && <ErrorNote error={stopForLaunch.error} what={m.name} />}
          {reconcileLaunch.error && <ErrorNote error={reconcileLaunch.error} what="launch recovery" />}
        </section>
      )}
      <nav className="machine-section-nav" aria-label="Machine sections">
        {tabs.map(({ id, label, Icon }) => (
          <Link key={id} to={{ hash: id }} replace aria-current={current === id ? "page" : undefined}>
            <Icon size={16} strokeWidth={STROKE} aria-hidden="true" /> {label}
          </Link>
        ))}
      </nav>

      {current === "overview" && (
        <>
          <section className="machine-overview" aria-labelledby="overview">
            <h2 id="overview" className="visually-hidden">Overview</h2>
            <MachineResources machine={m} usage={usage} />
            <details className="machine-measurement-note">
              <summary>
                {usage && !usage.stale ? "Measured on its host, not in the guest. " : "Capacity is not current usage. "}
                <span className="learn-more">Learn more</span>
              </summary>
              <p>
                {usage && !usage.stale
                  ? "CPU counts Firecracker's own work with the guest's. Memory is what the host holds for it: pages the guest touched stay held. Disk is what was written to its volume; deleted files count until the guest discards them. Network activity is not measured."
                  : "These are the sizes the machine was given. Live figures appear while its host reports them. Network activity is not measured."}
              </p>
            </details>
          </section>
          <MachinePreviews team={team} m={m} canRevoke={can(m.my_role, "ssh")} />
          <MachineRoutes team={team} m={m} canRevoke={can(m.my_role, "ssh")} />
          <MachineOutbound team={team} m={m} />
          <DurableState team={team} name={m.name} me={me} />
          <section aria-labelledby="facts" className="machine-facts">
            <h2 id="facts">Machine</h2>
            <dl className="facts">
              <dt>Image</dt><dd className="mono">{m.image}</dd>
              <dt>Idle stop</dt>
              <dd>{owner ? <IdleLimit team={team} m={m} /> : `after ${minutes(m.idle_stop_minutes)} without connections`}</dd>
              <dt>Your role</dt><dd>{m.my_role ?? "—"}</dd>
              <dt>Address</dt>
              <dd>
                <span className="mono">{m.guest_ip ?? "Not assigned"}</span>
                <span className="dim small"> {m.guest_ip ? "on its host's network" : "no guest address reported"}</span>
              </dd>
              <dt>Host key</dt><dd><HostKey publicKey={m.guest_host_key} /></dd>
              {usage && <><dt>Host build</dt><dd>{HOST_BUILD[usage.host_build]}</dd></>}
              {m.cloned_from && (
                <><dt>Cloned from</dt><dd><ClonedFrom team={team} id={m.cloned_from} /></dd></>
              )}
              {m.trial_of && (
                <><dt>Trial copy of</dt><dd><ClonedFrom team={team} id={m.trial_of} /></dd></>
              )}
            </dl>
          </section>
        </>
      )}
      {current === "connect" && <ConnectPanel team={team} name={m.name} />}
      {current === "accounts" && <Accounts team={team} m={m} owner={owner} />}
      {current === "checkpoints" && <MachineCheckpoints team={team} m={m} />}
      {current === "manage" && (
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
      {current === "activity" && <MachineActivity team={team} name={m.name} />}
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

/** Beside the machine's state: when its host last measured it, or why
 * there is no figure. */
function stateLine(usage: MachineUsage | undefined): string {
  if (!usage) return "Configured capacity";
  if (usage.stale || usage.sampled_at_unix === null) return "No recent sample · configured capacity";
  return `Measured ${ago(usage.sampled_at_unix)}`;
}
