import { Building2 } from "lucide-react";
import { useState } from "react";
import { Link } from "react-router";
import { useMe } from "../queries";
import { CreateTeam } from "./CreateTeam";

/** Setup stays in context instead of replacing the product surface. */
export function TeamSetupNotice() {
  const me = useMe();
  const [open, setOpen] = useState(false);
  return <>
    <aside className="workspace-setup-note"><Building2 size={14} aria-hidden="true" /><p><strong>No team selected.</strong> {me.data?.user.instance_admin ? "Create a team to start adding your resources." : "Ask a team owner to add your account."}</p>{me.data?.user.instance_admin ? <button type="button" onClick={() => setOpen(true)}>Create team</button> : <Link to="/teams">View teams</Link>}</aside>
    <CreateTeam open={open} close={() => setOpen(false)} />
  </>;
}
