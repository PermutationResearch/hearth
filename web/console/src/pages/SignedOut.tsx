import { signInUrl } from "../api";

/** Shown after signing out. It asks nothing of the API, so it does not
 * bounce straight back to the identity provider. */
export function SignedOut() {
  return (
    <main className="page signed-out">
      <section className="empty">
        <h1>Signed out</h1>
        <p>Your browser session has ended on this control plane.</p>
        <p>
          <a className="button" href={signInUrl("/")}>
            Sign in again
          </a>
        </p>
      </section>
    </main>
  );
}
