// Board filter state and its URL/API representations.
//
// Values inside one filter match any of them; different filters combine with
// AND. The URL is the source of truth for the session: the store restores from
// it at startup and rewrites it on every change.

import type { IssueFilters } from "../api/issues";

/** Current board filter. */
export interface BoardFilter {
  /** Selected status keys. */
  status: string[];
  /** Selected priority names. */
  priority: string[];
  /** Selected label UUIDs. */
  label_id: string[];
  /** Selected project ids. */
  project_id: string[];
  /** Keyword matched against title and description. */
  q: string;
}

/** Field of a filter that holds a list of selected values. */
export type FilterListField = "status" | "priority" | "label_id" | "project_id";

/** Longest keyword the API accepts; longer values are rejected with `422`. */
export const MAX_KEYWORD_LENGTH = 200;

/** URL parameters owned by the filter. */
const FILTER_PARAMS = ["status", "priority", "label_id", "project_id", "q"] as const;

/** Truncates a keyword to the API's limit, counting code points. */
function clampKeyword(value: string): string {
  return [...value].slice(0, MAX_KEYWORD_LENGTH).join("");
}

/** Returns a fresh, empty filter. */
export function emptyFilter(): BoardFilter {
  return { status: [], priority: [], label_id: [], project_id: [], q: "" };
}

function unique(values: readonly string[]): string[] {
  const result: string[] = [];
  for (const value of values) {
    if (value && !result.includes(value)) {
      result.push(value);
    }
  }
  return result;
}

/**
 * Removes empty and duplicate list values; returns a fresh filter.
 *
 * `q` is kept verbatim so a controlled input can hold a trailing space while
 * the user types; every consumer trims it before comparing or sending it.
 */
export function normalizeFilter(filter: Partial<BoardFilter>): BoardFilter {
  return {
    status: unique(filter.status ?? []),
    priority: unique(filter.priority ?? []),
    label_id: unique(filter.label_id ?? []),
    project_id: unique(filter.project_id ?? []),
    q: filter.q ?? "",
  };
}

/** Reads one list parameter, accepting repeated keys and comma-separated values. */
function readValues(params: URLSearchParams, name: string): string[] {
  return unique(
    params
      .getAll(name)
      .flatMap((raw) => raw.split(","))
      .map((value) => value.trim()),
  );
}

/** Restores the filter from a query string such as `window.location.search`. */
export function parseFilter(search: string): BoardFilter {
  const params = new URLSearchParams(search);
  return {
    status: readValues(params, "status"),
    priority: readValues(params, "priority"),
    label_id: readValues(params, "label_id"),
    project_id: readValues(params, "project_id"),
    q: clampKeyword((params.get("q") ?? "").trim()),
  };
}

/** Serializes the filter into the query parameters the API accepts. */
export function filterSearchParams(filter: BoardFilter): URLSearchParams {
  const params = new URLSearchParams();
  if (filter.status.length > 0) {
    params.set("status", filter.status.join(","));
  }
  if (filter.priority.length > 0) {
    params.set("priority", filter.priority.join(","));
  }
  if (filter.label_id.length > 0) {
    params.set("label_id", filter.label_id.join(","));
  }
  if (filter.project_id.length > 0) {
    params.set("project_id", filter.project_id.join(","));
  }
  const q = clampKeyword(filter.q.trim());
  if (q) {
    params.set("q", q);
  }
  return params;
}

/**
 * Replaces the filter parameters of `href`, leaving unrelated ones untouched.
 *
 * The returned value is relative so `history.replaceState` cannot cross an
 * origin boundary.
 */
export function filterUrl(href: string, filter: BoardFilter): string {
  const url = new URL(href);
  for (const name of FILTER_PARAMS) {
    url.searchParams.delete(name);
  }
  filterSearchParams(filter).forEach((value, name) => {
    url.searchParams.set(name, value);
  });
  return `${url.pathname}${url.search}${url.hash}`;
}

/** Returns whether the filter constrains the board at all. */
export function isFilterActive(filter: BoardFilter): boolean {
  return (
    filter.status.length > 0 ||
    filter.priority.length > 0 ||
    filter.label_id.length > 0 ||
    filter.project_id.length > 0 ||
    filter.q.trim() !== ""
  );
}

/** Converts the board filter into the API's shape, omitting empty values. */
export function toIssueFilters(filter: BoardFilter): IssueFilters {
  const filters: IssueFilters = {};
  if (filter.status.length > 0) {
    filters.status = [...filter.status];
  }
  if (filter.priority.length > 0) {
    filters.priority = [...filter.priority];
  }
  if (filter.label_id.length > 0) {
    filters.label_id = [...filter.label_id];
  }
  if (filter.project_id.length > 0) {
    filters.project_id = [...filter.project_id];
  }
  const q = clampKeyword(filter.q.trim());
  if (q) {
    filters.q = q;
  }
  return filters;
}

/** Adds `value` to `field` or removes it when already selected. */
export function toggleFilterValue(
  filter: BoardFilter,
  field: FilterListField,
  value: string,
): BoardFilter {
  const current = filter[field];
  return {
    ...filter,
    [field]: current.includes(value)
      ? current.filter((entry) => entry !== value)
      : [...current, value],
  };
}

function sameValues(left: readonly string[], right: readonly string[]): boolean {
  if (left.length !== right.length) {
    return false;
  }
  const sortedLeft = [...left].sort();
  const sortedRight = [...right].sort();
  return sortedLeft.every((value, index) => value === sortedRight[index]);
}

/** Compares filters by selected values, ignoring order. */
export function filtersEqual(left: BoardFilter, right: BoardFilter): boolean {
  return (
    sameValues(left.status, right.status) &&
    sameValues(left.priority, right.priority) &&
    sameValues(left.label_id, right.label_id) &&
    sameValues(left.project_id, right.project_id) &&
    left.q.trim() === right.q.trim()
  );
}
