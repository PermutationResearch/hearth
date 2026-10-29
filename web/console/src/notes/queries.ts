import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { api, p } from "../api";
import { keys } from "../queryKeys";
import type { NotesListing } from "../types";

// ---- notes (docs/plans/notes.md) -------------------------------------------

export function useTeamNotes(team: string) {
  return useQuery({
    queryKey: keys.teamNotes(team),
    queryFn: () => api.get<NotesListing>(`/api/v1/teams/${p(team)}/notes`),
  });
}

export function useMyNotes() {
  return useQuery({ queryKey: keys.myNotes, queryFn: () => api.get<NotesListing>("/api/v1/me/notes") });
}

/** Writes to one list of notes: a team's, or the caller's own when `team` is absent. */
export function useNoteActions(team?: string) {
  const qc = useQueryClient();
  const base = team === undefined ? "/api/v1/me/notes" : `/api/v1/teams/${p(team)}/notes`;
  const settle = () => qc.invalidateQueries({ queryKey: team === undefined ? keys.myNotes : keys.teamNotes(team) });
  return {
    add: useMutation({ mutationFn: (text: string) => api.post<NotesListing>(base, { text }), onSettled: settle }),
    remove: useMutation({ mutationFn: (id: number) => api.del(`${base}/${id}`), onSettled: settle }),
    /** Accept (with the text as edited, if it was) or decline a proposal. */
    decide: useMutation({
      mutationFn: ({ id, verb, text }: { id: number; verb: "accept" | "decline"; text?: string }) =>
        api.post<NotesListing>(`${base}/proposals/${id}/${verb}`, text === undefined ? {} : { text }),
      onSettled: () => Promise.all([settle(), qc.invalidateQueries({ queryKey: keys.inbox })]),
    }),
  };
}
