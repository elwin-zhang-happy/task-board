// Run endpoints: trigger, history, cancel, and event replay.

import { apiFetch } from "./client";
import {
  runEventListSchema,
  runListSchema,
  runSchema,
  type Run,
  type RunEventList,
  type RunList,
} from "./schemas";

/** Every status a run may hold. */
export type RunStatus = "queued" | "running" | "succeeded" | "failed" | "cancelled";

/** Statuses that mean the run is still active. */
export const ACTIVE_RUN_STATUSES: readonly RunStatus[] = ["queued", "running"];

/** Filters accepted by `GET /api/runs`. */
export interface RunFilters {
  issue_id?: string;
  status?: RunStatus[];
}

/** Serializes run filters, omitting unset values. */
export function toRunQuery(filters: RunFilters = {}): string {
  const params = new URLSearchParams();
  if (filters.issue_id) {
    params.set("issue_id", filters.issue_id);
  }
  if (filters.status && filters.status.length > 0) {
    params.set("status", filters.status.join(","));
  }
  const query = params.toString();
  return query ? `?${query}` : "";
}

/** Lists runs of the current tenant, newest first. */
export function listRuns(
  filters: RunFilters = {},
  options: { signal?: AbortSignal } = {},
): Promise<RunList> {
  return apiFetch(`/api/runs${toRunQuery(filters)}`, {
    schema: runListSchema,
    recover: (raw) => {
      const items = Array.isArray((raw as { items?: unknown })?.items)
        ? ((raw as { items: Run[] }).items ?? [])
        : [];
      return { items, total: items.length };
    },
    signal: options.signal,
  });
}

/** Reads one run by id. */
export function getRun(id: string): Promise<Run> {
  return apiFetch(`/api/runs/${encodeURIComponent(id)}`, {
    schema: runSchema,
  });
}

/** Queues one run for an issue. */
export function triggerRun(issueId: string, agentId: string): Promise<Run> {
  return apiFetch(`/api/issues/${encodeURIComponent(issueId)}/run`, {
    method: "POST",
    body: { agent_id: agentId },
    schema: runSchema,
  });
}

/** Requests cancellation; terminal runs are returned unchanged. */
export function cancelRun(id: string): Promise<Run> {
  return apiFetch(`/api/runs/${encodeURIComponent(id)}/cancel`, {
    method: "POST",
    schema: runSchema,
  });
}

/** Queues a follow-up run that resumes the parent run's Claude session. */
export function followUpRun(runId: string, message: string): Promise<Run> {
  return apiFetch(`/api/runs/${encodeURIComponent(runId)}/follow-up`, {
    method: "POST",
    body: { message },
    schema: runSchema,
  });
}

/** Replays persisted events after `afterSeq`. */
export function listRunEvents(
  runId: string,
  afterSeq = 0,
  options: { signal?: AbortSignal } = {},
): Promise<RunEventList> {
  return apiFetch(
    `/api/runs/${encodeURIComponent(runId)}/events?after_seq=${afterSeq}`,
    {
      schema: runEventListSchema,
      signal: options.signal,
    },
  );
}
