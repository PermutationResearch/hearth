import { Navigate } from "react-router";
import { useMe } from "../queries";

/** Home is the first team's machines; there is no overview yet (piece 4). */
export function Home() {
  const me = useMe();
  const first = me.data?.teams[0];
  if (first) return <Navigate to={`/machines/${encodeURIComponent(first.slug)}`} replace />;
  return (
    <section className="empty">
      <h1>No teams yet</h1>
      <p>You're signed in, but not a member of any team. A team owner can add you by your email address.</p>
      {me.data?.user.instance_admin && (
        <p>
          As an instance admin you can create one: <code>hearth team create &lt;slug&gt; &lt;name&gt;</code>
        </p>
      )}
    </section>
  );
}
