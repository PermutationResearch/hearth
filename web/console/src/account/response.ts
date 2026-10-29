import { ApiError } from "../api";
import type { Me } from "../types";
import { nullableString, record } from "../responseValidation";

function isAccount(value: unknown): value is Me {
  return record(value) && record(value.user) && Array.isArray(value.teams)
    && typeof value.user.id === "string"
    && nullableString(value.user.email) && nullableString(value.user.display_name)
    && typeof value.user.instance_admin === "boolean" && typeof value.user.issuer === "string"
    && nullableString(value.login)
    && value.teams.every((team: unknown) => record(team)
      && typeof team.slug === "string" && typeof team.name === "string"
      && (team.role === "member" || team.role === "admin" || team.role === "owner"));
}

/** Check the account and team fields the console uses before caching them. */
export function accountResponse(value: unknown): Me {
  if (!isAccount(value)) throw new ApiError(200, "Invalid account response from /api/v1/me");
  return value;
}
