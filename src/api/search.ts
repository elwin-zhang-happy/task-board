// Full-text search endpoint and its request shape.

import { apiFetch } from "./client";
import { searchResponseSchema, type SearchResponse } from "./schemas";

/** Search request options; `limit` defaults to the backend's 20. */
export interface SearchOptions {
  limit?: number;
  signal?: AbortSignal;
}

/**
 * Searches the tenant's active issues by title and description.
 *
 * The backend escapes the excerpt and marks matches with `<mark>`; callers
 * must render it as HTML (the text itself is already escaped).
 */
export function searchIssues(
  q: string,
  options: SearchOptions = {},
): Promise<SearchResponse> {
  const params = new URLSearchParams({ q });
  if (options.limit !== undefined) {
    params.set("limit", String(options.limit));
  }

  return apiFetch(`/api/search?${params.toString()}`, {
    schema: searchResponseSchema,
    recover: (raw) => {
      const items = Array.isArray((raw as { items?: unknown })?.items)
        ? ((raw as { items: SearchResponse["items"] }).items ?? [])
        : [];
      return { items };
    },
    signal: options.signal,
  });
}
