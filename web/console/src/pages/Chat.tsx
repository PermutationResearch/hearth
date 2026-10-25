import { useMe } from "../queries";
import { BUNDLED_PROFILES } from "../harness/profile";
import { useUiProfile } from "../harness/useUiProfile";
import { StartThread } from "./Overview";
import "../harness/styles.css";

export function Chat() {
  const me = useMe();
  if (!me.data) return <p role="status">Loading…</p>;
  return <NewConversation key={me.data.user.id} person={me.data.user.id} team={me.data.teams[0]?.slug} />;
}

function NewConversation({ person, team }: { person: string; team?: string }) {
  const appearance = useUiProfile(person);
  if (!team) return <section className="empty"><h1>No teams yet</h1><p>A team owner can add you before you start a conversation.</p></section>;
  return <div className="new-conversation">
    <p className="eyebrow">Your workspace, your interface</p>
    <label className="control">Interface <select aria-label="Interface" value={appearance.profile.id}
      disabled={appearance.saving || appearance.storage === "loading"} onChange={e => {
        const next = BUNDLED_PROFILES.find(profile => profile.id === e.target.value); if (next) void appearance.apply(next);
      }}>{BUNDLED_PROFILES.map(profile => <option key={profile.id} value={profile.id}>{profile.name}</option>)}
      {!BUNDLED_PROFILES.some(profile => profile.id === appearance.profile.id) && <option value={appearance.profile.id}>{appearance.profile.name}</option>}
    </select></label>
    {appearance.error && <p role="alert">{appearance.error}</p>}
    <StartThread fallback={team} threadBase="/chat" />
    <p className="dim small">Choose a machine you can steer. Interface selection changes presentation; the machine's advertised providers and permissions still apply.</p>
  </div>;
}
