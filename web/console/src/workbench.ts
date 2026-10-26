/** Retained workspace observations and review drafts share Hearth's existing authority. */
import { useEffect, useRef } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { api } from "./api";

export interface SpecNode {
  id: string; type: string; title: string; status: string; path: string; sha256: string;
  parent: string | null; depends_on: string[]; tags: string[]; body: string; content: string;
}
export interface SpecSnapshot {
  format: string; nodes: SpecNode[]; issues: {code: string; path: string; message: string}[];
  truncated: boolean; files: number; bytes: number;
}
export interface RetainedSpecs {
  snapshot: null | {seq: number; at: number; byPerson: string | null; snapshot: SpecSnapshot};
}
export interface ReviewAnchor {
  snapshot_seq: number; snapshot_sha256: string; path: string; side: "before" | "after";
  line_start: number; line_end: number; quote: string;
}
export type AnchorSelection = Omit<ReviewAnchor, "snapshot_seq" | "snapshot_sha256">;
export interface FeedbackComment {
  id: string; anchor: ReviewAnchor | null; body: string | null; task_id: number | null;
  status: "open" | "resolved"; created_by: string | null; at: number;
  placement: "placed" | "stale" | "unavailable";
}
export interface WorkspaceReview {
  source: null | {seq: number; sha256: string; payload: unknown};
  current_source_seq: number | null; comments: FeedbackComment[]; truncated: boolean;
}
export interface ReviewTaskLink {
  thread_id: string; thread_title: string; snapshot_seq: number; comment_id: string;
  path: string | null; status: "open" | "resolved";
  placement: FeedbackComment["placement"]; window: "recent"; limit: number; truncated: boolean;
}
export interface ReviewContext {text: string; comments: FeedbackComment[]; truncated: boolean}
const base = (id: string) => `/api/v1/threads/${encodeURIComponent(id)}`;

/** A draft stays byte-for-byte intact; feedback is a new paragraph, never a send. */
export function appendReviewContext(draft: string, text: string): string {
  if (!draft) return text;
  return draft + (draft.endsWith("\n\n") ? "" : draft.endsWith("\n") ? "\n" : "\n\n") + text;
}

function useObservedInvalidation(key: readonly string[], observedSeq: number) {
  const qc = useQueryClient();
  const seen = useRef(observedSeq);
  const signature = JSON.stringify(key);
  useEffect(() => {
    if (seen.current !== observedSeq) {
      seen.current = observedSeq;
      void qc.invalidateQueries({queryKey: JSON.parse(signature) as string[]});
    }
  }, [observedSeq, signature, qc]);
}
export function useProjectSpecs(id: string, observedSeq: number, enabled: boolean) {
  const key = ["workspace-specs", id];
  useObservedInvalidation(key, observedSeq);
  const query = useQuery({queryKey: key, queryFn: () => api.get<RetainedSpecs>(`${base(id)}/specs`), enabled, retry: false});
  const qc = useQueryClient();
  const refresh = useMutation({mutationFn: () => api.post(`${base(id)}/specs/refresh`),
    onSuccess: () => qc.invalidateQueries({queryKey: key})});
  return {query, refresh};
}
export function useWorkspaceReview(id: string, sourceSeq: number, observedSeq: number, enabled: boolean) {
  const key = ["workspace-review", id, String(sourceSeq)];
  useObservedInvalidation(["workspace-review", id], observedSeq);
  const query = useQuery({queryKey: key,
    queryFn: () => api.get<WorkspaceReview>(`${base(id)}/review?source_seq=${sourceSeq}`), enabled, retry: false});
  const qc = useQueryClient();
  const settle = () => qc.invalidateQueries({queryKey: ["workspace-review", id]});
  const add = useMutation({mutationFn: (body: {id: string; anchor: ReviewAnchor; body: string; task_id: number | null}) =>
    api.post<FeedbackComment>(`${base(id)}/review/comments`, body), onSuccess: settle});
  const resolve = useMutation({mutationFn: (input: {id: string; resolved: boolean}) =>
    api.post<FeedbackComment>(`${base(id)}/review/comments/${encodeURIComponent(input.id)}/resolve`, {resolved: input.resolved}), onSuccess: settle});
  const context = useMutation({mutationFn: (ids: string[]) => api.post<ReviewContext>(`${base(id)}/review/context`, {ids})});
  return {query, add, resolve, context};
}
