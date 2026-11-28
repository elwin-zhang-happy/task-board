// Activity endpoint for the issue timeline.

import { apiFetch } from "./client";
import { activityListSchema, type Activity, type ActivityList } from "./schemas";

/** Lists the backend-recorded activity of an issue, oldest first. */
export function listIssueActivity(
  issueId: string,
  options: { signal?: AbortSignal } = {},
): Promise<ActivityList> {
  return apiFetch(`/api/issues/${encodeURIComponent(issueId)}/activity`, {
    schema: activityListSchema,
    recover: (raw) => {
      const items = Array.isArray((raw as { items?: unknown })?.items)
        ? ((raw as { items: Activity[] }).items ?? [])
        : [];
      return { items, total: items.length };
    },
    signal: options.signal,
  });
}
