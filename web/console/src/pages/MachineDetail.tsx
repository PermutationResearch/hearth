import { useEffect, useState } from "react";
import { Link, useParams } from "react-router";
import { ErrorNote } from "../components/ErrorNote";
import { StateBadge } from "../components/StateBadge";
import { memory, minutes, sshFingerprint, sshHost, stateBadge } from "../format";
import { useMachine, useMachines, useMe } from "../queries";
import { can, isTeamAdmin } from "../roles";
import type { Machine } from "../types";
import { ConnectPanel } from "./ConnectPanel";
import { MachineActivity } from "./MachineActivity";
import { CloneDialog, DeleteDialog, IdleLimit, ResizeDialog } from "./MachineSettings";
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
          teamAdmin={isTeamAdmin(teamRole)}
          open={open}
          setOpen={setOpen}
        />
      )}
    </>
  );
}

function Loaded({
  team,
  m,
  teamAdmin,
  open,
  setOpen,
}: {
  team: string;
  m: Machine;
  teamAdmin: boolean;
  open: Open;
  setOpen: (o: Open) => void;
}) {
  const close = () => setOpen(null);
  const owner = can(m.my_role, "configure");
  const note = stateBadge(m).note;
  return (
    <>
      <div className="page-head">
        <div>
          <h1 className="mono">{m.name}</h1>
          <p className="sub mono">{sshHost(team, m.name)}</p>
        </div>
        <div className="head-actions">
          <Link
            className="button secondary"
            to={`/machines/${encodeURIComponent(team)}/${encodeURIComponent(m.name)}/threads`}
          >
            Threads
          </Link>
          <PowerButton team={team} machine={m} />
          {can(m.my_role, "share") && (
            <button type="button" className="secondary" onClick={() => setOpen("share")}>
              Share
            </button>
          )}
        </div>
      </div>

      <section aria-labelledby="facts" className="card">
        <h2 id="facts">Machine</h2>
        <dl className="facts">
          <dt>State</dt>
          <dd>
            <StateBadge machine={m} /> {note && <span className="dim small">{note}</span>}
          </dd>
          <dt>Size</dt>
          <dd>
            {m.vcpus} vCPU · {memory(m.mem_mib)} memory · {m.disk_gib} GiB disk
          </dd>
          <dt>Image</dt>
          <dd className="mono">{m.image}</dd>
          <dt>Guest address</dt>
          <dd className="mono">{m.guest_ip ?? "—"} <span className="dim small">(on its host's network)</span></dd>
          <dt>Host key</dt>
          <dd>
            <HostKey publicKey={m.guest_host_key} />
          </dd>
          <dt>Idle stop</dt>
          <dd>{owner ? <IdleLimit team={team} m={m} /> : `after ${minutes(m.idle_stop_minutes)} without connections`}</dd>
          <dt>Your role</dt>
          <dd>{m.my_role ?? "—"}</dd>
          {m.cloned_from && (
            <>
              <dt>Cloned from</dt>
              <dd>
                <ClonedFrom team={team} id={m.cloned_from} />
              </dd>
            </>
          )}
        </dl>
      </section>

      {can(m.my_role, "ssh") && <ConnectPanel team={team} name={m.name} />}

      {owner && (
        <section aria-labelledby="manage" className="card">
          <h2 id="manage">Manage</h2>
          <p className="dim">Resizing and cloning need the machine stopped. Disks only grow.</p>
          <div className="button-row">
            <button type="button" className="secondary" onClick={() => setOpen("resize")}>
              Resize…
            </button>
            <button type="button" className="secondary" onClick={() => setOpen("clone")}>
              Clone…
            </button>
            <button type="button" className="danger" onClick={() => setOpen("delete")}>
              Delete…
            </button>
          </div>
        </section>
      )}

      {teamAdmin && <MachineActivity team={team} name={m.name} />}

      {can(m.my_role, "share") && <ShareDialog team={team} m={m} open={open === "share"} onClose={close} />}
      {owner && (
        <>
          <ResizeDialog team={team} m={m} open={open === "resize"} onClose={close} />
          <CloneDialog team={team} m={m} open={open === "clone"} onClose={close} />
          <DeleteDialog team={team} m={m} open={open === "delete"} onClose={close} />
        </>
      )}
    </>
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
