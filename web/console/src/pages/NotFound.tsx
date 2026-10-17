import { Link } from "react-router";

export function NotFound() {
  return (
    <section className="empty">
      <h1>Nothing here</h1>
      <p>
        This address is not a page of the console. <Link to="/">Go to your machines</Link>.
      </p>
    </section>
  );
}
