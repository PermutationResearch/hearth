import { p } from "./api";

export const machinesPath = (team: string) => `/api/v1/teams/${p(team)}/machines`;
export const machinePath = (team: string, name: string) => `${machinesPath(team)}/${p(name)}`;

/** Poll faster while something is booting, so the page settles by itself. */
export const pollEvery = (busy: boolean) => (busy ? 2000 : 15000);
