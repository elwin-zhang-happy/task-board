// Cache writes shared by the board and the detail panel.
//
// Every mutation that touches an issue goes through these helpers so the
// list query and the single-issue query never drift apart: the board writes
// both, and the detail panel reads the single issue through a `select` over
// the list. Server state stays in Vue Query — the panel's local draft is the
// only copy that does not live here.

import { useQueryClient, type QueryClient } from "@tanstack/vue-query";
import { computed, type ComputedRef } from "vue";

import { keys } from "../../api/keys";
import type { Issue } from "../../api/schemas";
import { sortByPosition } from "./boardGroups";

/** Shape stored in the issues query cache. */
export interface IssueListCache {
  items: Issue[];
  total: number;
}

/** Returns the query client; kept here so both features read the same type. */
export function useIssueCache(): QueryClient {
  return useQueryClient();
}

/** Applies one issue to the cached list and mirrors it into its detail entry. */
export function patchCachedIssue(
  client: QueryClient,
  tenant: string,
  queryKey: ReturnType<typeof keys.issues>,
  issue: Issue,
): void {
  client.setQueryData(queryKey, (previous: IssueListCache | undefined) => {
    if (!previous) {
      return previous;
    }
    return {
      ...previous,
      items: sortByPosition(previous.items.map((item) => (item.id === issue.id ? issue : item))),
    };
  });
  client.setQueryData(keys.issue(tenant, issue.id), issue);
}

/** Mirrors issues already applied to the list into their detail entries. */
export function mirrorIssues(
  client: QueryClient,
  tenant: string,
  issues: readonly Issue[],
): void {
  for (const issue of issues) {
    client.setQueryData(keys.issue(tenant, issue.id), issue);
  }
}

/** Removes one issue from the list cache and keeps the total in step.
 *
 * The detail entry is left alone: an archive can be rejected, and the open
 * panel must not vanish mid-request because its issue briefly lost its cache
 * entry. Closing the panel is what retires that entry.
 */
export function removeFromCache(
  client: QueryClient,
  _tenant: string,
  queryKey: ReturnType<typeof keys.issues>,
  issueId: string,
): void {
  client.setQueryData(queryKey, (previous: IssueListCache | undefined) => {
    const items = (previous?.items ?? []).filter((item) => item.id !== issueId);
    return { items, total: items.length };
  });
}

/** Replaces the optimistic create placeholder with the backend's issue. */
export function replacePlaceholder(
  client: QueryClient,
  tenant: string,
  queryKey: ReturnType<typeof keys.issues>,
  placeholderId: string,
  created: Issue,
): void {
  client.setQueryData(queryKey, (previous: IssueListCache | undefined) => {
    const items = sortByPosition(
      (previous?.items ?? []).filter((item) => item.id !== placeholderId).concat(created),
    );
    return { items, total: Math.max(previous?.total ?? 0, items.length) };
  });
  client.setQueryData(keys.issue(tenant, created.id), created);
}

/**
 * Derives one issue from the cached list.
 *
 * The design keeps the issue detail in the list cache (§6.1), so a write to
 * the list is visible to the panel without a second query. The computed
 * recomputes when the list changes.
 */
export function issueFromList(
  list: ComputedRef<IssueListCache | undefined>,
  issueId: () => string | null,
): ComputedRef<Issue | undefined> {
  return computed(() => {
    const id = issueId();
    if (!id) {
      return undefined;
    }
    return list.value?.items.find((issue) => issue.id === id);
  });
}
