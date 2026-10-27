import "@xterm/xterm/css/xterm.css";
import { FitAddon } from "@xterm/addon-fit";
import { Terminal } from "@xterm/xterm";
import { useEffect, useRef, useState } from "react";
import { Link, useParams } from "react-router";
import { ErrorNote } from "../components/ErrorNote";
import { useMachine } from "../queries";
import { can } from "../roles";
import { KEY_BAR, type Status, bridge, mirrorInlineStyles, terminalUrl } from "../terminal";
import { loadTerminalImages } from "../terminal-images";

/** A login shell on the machine, in the browser, as the signed-in person. */
export function TerminalPage() {
  const { team = "", name = "" } = useParams();
  const machine = useMachine(team, name);
  const back = `/machines/${encodeURIComponent(team)}/${encodeURIComponent(name)}`;
  return (
    <div className="terminal-page">
      <p className="crumbs">
        <Link to={`/machines/${encodeURIComponent(team)}`}>Machines</Link> <span aria-hidden="true">/</span>{" "}
        <Link to={back} className="mono">{name}</Link> <span aria-hidden="true">/</span> Terminal
      </p>
      {machine.error && <ErrorNote error={machine.error} what={`${team}/${name}`} />}
      {machine.isPending && <p role="status">Loading…</p>}
      {machine.data && !can(machine.data.my_role, "ssh") && (
        <p className="note">Your role on this machine does not include logging in.</p>
      )}
      {machine.data && can(machine.data.my_role, "ssh") && <Session team={team} name={name} />}
    </div>
  );
}

function Session({ team, name }: { team: string; name: string }) {
  const box = useRef<HTMLDivElement>(null);
  const [status, setStatus] = useState<Status>({ kind: "connecting" });
  const [attempt, setAttempt] = useState(0);
  const keys = useRef<((k: string) => void) | null>(null);
  const focus = useRef<(() => void) | null>(null);

  useEffect(() => {
    const el = box.current;
    if (!el) return;
    const unmirror = mirrorInlineStyles(el);
    const term = new Terminal({
      cursorBlink: true,
      fontFamily: "'Geist Mono Variable', ui-monospace, monospace",
      fontSize: 14,
      scrollback: 5000,
      convertEol: false,
    });
    const fit = new FitAddon();
    term.loadAddon(fit);
    loadTerminalImages(term);
    term.open(el);
    fit.fit();
    const socket = new WebSocket(terminalUrl(window.location, team, name, term.cols, term.rows));
    const link = bridge(term, socket, setStatus);
    keys.current = link.sendKeys;
    focus.current = () => term.focus();
    const sized = new ResizeObserver(() => {
      fit.fit();
      link.resize(term.cols, term.rows);
    });
    sized.observe(el);
    socket.addEventListener("open", () => {
      link.resize(term.cols, term.rows);
      term.focus();
    });
    return () => {
      sized.disconnect();
      link.dispose();
      term.dispose();
      unmirror();
      keys.current = null;
      focus.current = null;
    };
  }, [team, name, attempt]);

  return (
    <section className="terminal-session" aria-label={`Terminal on ${name}`}>
      <div className="terminal-status">
        <span role="status">
          {status.kind === "connecting" && "Connecting… (a stopped machine is started first)"}
          {status.kind === "open" && `Connected to ${name} as you`}
          {status.kind === "ended" && status.reason}
        </span>
        {status.kind === "ended" && status.retry && (
          <button type="button" className="secondary" onClick={() => setAttempt((n) => n + 1)}>
            Reconnect
          </button>
        )}
      </div>
      <div className="terminal-screen" ref={box} />
      <div className="terminal-keys" role="toolbar" aria-label="Terminal keys">
        {KEY_BAR.map((k) => (
          <button
            key={k.name}
            type="button"
            className="secondary"
            aria-label={k.name}
            onClick={() => {
              keys.current?.(k.keys);
              focus.current?.();
            }}
          >
            {k.label}
          </button>
        ))}
      </div>
    </section>
  );
}
