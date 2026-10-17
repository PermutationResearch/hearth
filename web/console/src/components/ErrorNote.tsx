import { ApiError } from "../api";

/** A server refusal or failure, said plainly. */
export function ErrorNote({ error, what }: { error: unknown; what: string }) {
  let text: string;
  if (error instanceof ApiError) {
    if (error.status === 403) text = `You don't have access to ${what}: ${error.message}`;
    else if (error.status === 404) text = `Not found: ${error.message}`;
    else text = error.message;
  } else {
    text = `Couldn't load ${what}. ${error instanceof Error ? error.message : ""}`;
  }
  return (
    <p className="error" role="alert">
      {text}
    </p>
  );
}
