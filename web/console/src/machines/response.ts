import { ApiError } from "../api";
import { nullableString, record } from "../responseValidation";
import type { Machine } from "../types";

function isMachine(value: unknown): value is Machine {
  return record(value)
    && typeof value.id === "string" && typeof value.team_id === "string"
    && typeof value.name === "string" && typeof value.host_id === "string"
    && typeof value.host_machine_name === "string" && typeof value.image === "string"
    && Number.isSafeInteger(value.vcpus) && Number.isSafeInteger(value.mem_mib)
    && (value.disk_gib === null || Number.isSafeInteger(value.disk_gib))
    && (value.state === "creating" || value.state === "running" || value.state === "stopped")
    && nullableString(value.last_stop) && nullableString(value.guest_ip)
    && nullableString(value.guest_host_key) && Number.isSafeInteger(value.idle_stop_minutes)
    && nullableString(value.cloned_from)
    && (value.trial_of === undefined || nullableString(value.trial_of))
    && (value.my_role === null || value.my_role === "viewer" || value.my_role === "editor" || value.my_role === "owner")
    && typeof value.can_share === "boolean";
}

export function machineResponse(value: unknown, path: string): Machine {
  if (!isMachine(value)) throw new ApiError(200, `Invalid machine response from ${path}`);
  return value;
}

export function machineListResponse(value: unknown, path: string): Machine[] {
  if (!Array.isArray(value) || !value.every(isMachine)) {
    throw new ApiError(200, `Invalid machine list response from ${path}`);
  }
  return value;
}
