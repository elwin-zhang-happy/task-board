// Issue endpoints and their request/response shapes.

import { apiFetch } from "./client";
import {
  issueListSchema,
  issueSchema,
  moveResultSchema,
  type Issue,
  type MoveResult,
} from "./schemas";

/** Filters accepted by `GET /api/issues`; absent fields are not sent. */
export interface IssueFilters {
  includeArchived?: boolean;
  /** Status keys; any listed status matches. */
  status?: string[];
  /** Priority names; any listed priority matches. */
  priority?: string[];
  /** Label UUIDs; issues carrying any listed label match. */
  label_id?: string[];
  /** Case-insensitive keyword over title and description. */
  q?: string;
}

/** Body accepted by `POST /api/issues`. */
export interface CreateIssueInput {
  title: string;
  description?: string;
  status?: string;
  priority?: string;
  due_date?: string | null;
  label_ids?: string[];
  /** Nest the new issue under this parent. */
  parent_id?: string | null;
}

/** Body accepted by `PATCH /api/issues/{id}`; absent fields stay unchanged. */
export interface UpdateIssueInput {
  title?: string;
  description?: string;
  priority?: string;
  due_date?: string | null;
  label_ids?: string[] | null;
  /** New parent; `null` makes the issue top-level. */
  parent_id?: string | null;
  expected_revision?: number;
}

/** Stable filters used by the board; kept out of component state. */
export const BOARD_FILTERS: IssueFilters = {};

/** Serializes filters into a query string, omitting unset values. */
export function toIssueQuery(filters: IssueFilters): string {
  const params = new URLSearchParams();

  if (filters.includeArchived) {
    params.set("include_archived", "true");
  }
  // List filters are comma-separated; the backend binds them as one `IN` list.
  for (const [name, values] of [
    ["status", filters.status],
    ["priority", filters.priority],
    ["label_id", filters.label_id],
  ] as const) {
    if (values && values.length > 0) {
      params.set(name, values.join(","));
    }
  }
  if (filters.q) {
    params.set("q", filters.q);
  }

  const query = params.toString();
  return query ? `?${query}` : "";
}

/** Lists the current tenant's issues, ordered by status then board position. */
export function listIssues(
  filters: IssueFilters = BOARD_FILTERS,
  options: { signal?: AbortSignal } = {},
): Promise<{ items: Issue[]; total: number }> {
  return apiFetch(`/api/issues${toIssueQuery(filters)}`, {
    schema: issueListSchema,
    recover: (raw) => {
      const items = Array.isArray((raw as { items?: unknown })?.items)
        ? ((raw as { items: Issue[] }).items ?? [])
        : [];
      return { items, total: items.length };
    },
    signal: options.signal,
  });
}

/** Creates an issue. The backend appends it to the bottom of its status column. */
export function createIssue(input: CreateIssueInput): Promise<Issue> {
  return apiFetch("/api/issues", {
    method: "POST",
    body: input,
    schema: issueSchema,
  });
}

/** Reads one issue by id. */
export function getIssue(id: string): Promise<Issue> {
  return apiFetch(`/api/issues/${encodeURIComponent(id)}`, {
    schema: issueSchema,
  });
}

/** Lists the active direct subtasks of one issue. */
export function listIssueChildren(
  id: string,
  options: { signal?: AbortSignal } = {},
): Promise<{ items: Issue[]; total: number }> {
  return apiFetch(`/api/issues/${encodeURIComponent(id)}/children`, {
    schema: issueListSchema,
    signal: options.signal,
  });
}

/** Updates the given fields; `status` is not accepted and must go through move. */
export function updateIssue(id: string, input: UpdateIssueInput): Promise<Issue> {
  return apiFetch(`/api/issues/${encodeURIComponent(id)}`, {
    method: "PATCH",
    body: input,
    schema: issueSchema,
  });
}

/** Archives an issue and returns its archived representation. */
export function archiveIssue(id: string): Promise<Issue> {
  return apiFetch(`/api/issues/${encodeURIComponent(id)}`, {
    method: "DELETE",
    schema: issueSchema,
  });
}

/**
 * Body accepted by `POST /api/issues/{id}/move`.
 *
 * The client reports the drop neighbours instead of a position: `before_id` is
 * the card above the slot and `after_id` the card below it. Both `null` means
 * the target column is empty.
 */
export interface MoveIssueInput {
  /** Target workflow status. */
  status: string;
  /** Card that will precede the moved card; `null` at the top. */
  before_id: string | null;
  /** Card that will follow the moved card; `null` at the bottom. */
  after_id: string | null;
  /** Guard against moving a card whose column changed under us. */
  expected_status?: string;
  /** Guard against a stale read of the issue's revision. */
  expected_revision?: number;
}

/** Moves an issue into the slot named by its neighbours, changing status. */
export function moveIssue(id: string, input: MoveIssueInput): Promise<MoveResult> {
  return apiFetch(`/api/issues/${encodeURIComponent(id)}/move`, {
    method: "POST",
    body: input,
    schema: moveResultSchema,
  });
}
