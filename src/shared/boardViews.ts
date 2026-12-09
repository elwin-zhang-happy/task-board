// Named local views and column-display preferences (FR-11, FR-12).
//
// Views never touch the backend: saved views live under `lighthouse-task-board.views` and
// the current column visibility under `lighthouse-task-board.hiddenColumns`. Both are
// read once at startup and written whenever they change.

import type { StatusDefinition } from "../api/schemas";
import {
  emptyFilter,
  filtersEqual,
  normalizeFilter,
  type BoardFilter,
} from "./boardFilters";

/** localStorage key holding user-saved views. */
export const VIEWS_STORAGE_KEY = "lighthouse-task-board.views";

/** localStorage key holding the current hidden column keys. */
export const HIDDEN_COLUMNS_STORAGE_KEY = "lighthouse-task-board.hiddenColumns";

/** The board refuses to hide more columns than this. */
export const MIN_VISIBLE_COLUMNS = 3;

/** Board display preferences captured by a view. */
export interface ViewDisplay {
  /** Board grouping; only status columns exist in this version. */
  grouping: "status";
  /** Whether columns without issues are rendered. */
  showEmpty: boolean;
  /** Status keys hidden from the board. */
  hiddenColumns: string[];
}

/** A named view: built-in or saved locally by the user. */
export interface SavedView {
  /** Unique display name; saving reuses it to overwrite a user view. */
  name: string;
  /** View layout; only the board exists in this version. */
  layout: "board";
  /** Filter restored when the view is applied. */
  filter: BoardFilter;
  /** Display preferences restored when the view is applied. */
  display: ViewDisplay;
  /** Built-in views cannot be overwritten or deleted. */
  builtin: boolean;
}

/** The stored JSON shape, without the client-only `builtin` flag. */
interface StoredView {
  name: string;
  layout: "board";
  filter: BoardFilter;
  display: ViewDisplay;
}

/** Default display preferences. */
export function defaultDisplay(): ViewDisplay {
  return { grouping: "status", showEmpty: true, hiddenColumns: [] };
}

function makeBuiltin(
  name: string,
  filter: BoardFilter,
  display: ViewDisplay,
): SavedView {
  return { name, layout: "board", filter, display, builtin: true };
}

/**
 * Built-in views, derived from status categories so custom statuses follow.
 *
 * "未完成" covers statuses that have not finished (unstarted/started) and
 * "已完成" covers the done category; closed statuses such as `cancelled`
 * appear only in "全部".
 */
export function builtinViews(statuses: readonly StatusDefinition[]): SavedView[] {
  const unfinished = statuses
    .filter((status) => status.category === "unstarted" || status.category === "started")
    .map((status) => status.key);
  const finished = statuses
    .filter((status) => status.category === "done")
    .map((status) => status.key);

  return [
    makeBuiltin("全部", emptyFilter(), defaultDisplay()),
    makeBuiltin("未完成", { ...emptyFilter(), status: unfinished }, defaultDisplay()),
    makeBuiltin("已完成", { ...emptyFilter(), status: finished }, defaultDisplay()),
  ];
}

function readStringList(value: unknown): string[] {
  if (!Array.isArray(value)) {
    return [];
  }
  const result: string[] = [];
  for (const entry of value) {
    if (typeof entry !== "string") {
      continue;
    }
    const trimmed = entry.trim();
    if (trimmed && !result.includes(trimmed)) {
      result.push(trimmed);
    }
  }
  return result;
}

/** Validates one stored record, filling absent display fields with defaults. */
function parseStoredView(value: unknown): StoredView | null {
  if (!value || typeof value !== "object") {
    return null;
  }
  const record = value as Record<string, unknown>;
  const name = typeof record.name === "string" ? record.name.trim() : "";
  if (!name) {
    return null;
  }

  const rawFilter =
    record.filter && typeof record.filter === "object"
      ? (record.filter as Record<string, unknown>)
      : {};
  const rawDisplay =
    record.display && typeof record.display === "object"
      ? (record.display as Record<string, unknown>)
      : {};

  return {
    name,
    layout: "board",
    filter: normalizeFilter({
      status: readStringList(rawFilter.status),
      priority: readStringList(rawFilter.priority),
      label_id: readStringList(rawFilter.label_id),
      project_id: readStringList(rawFilter.project_id),
      q: typeof rawFilter.q === "string" ? rawFilter.q : "",
    }),
    display: {
      grouping: "status",
      showEmpty: rawDisplay.showEmpty !== false,
      hiddenColumns: readStringList(rawDisplay.hiddenColumns),
    },
  };
}

/** Parses the stored views array; malformed entries are dropped. */
export function parseViews(raw: string | null): SavedView[] {
  if (!raw) {
    return [];
  }

  let parsed: unknown;
  try {
    parsed = JSON.parse(raw);
  } catch {
    return [];
  }
  if (!Array.isArray(parsed)) {
    return [];
  }

  const views: SavedView[] = [];
  for (const entry of parsed) {
    const view = parseStoredView(entry);
    if (!view) {
      continue;
    }
    // A later entry with the same name replaces the earlier one.
    const existing = views.findIndex((candidate) => candidate.name === view.name);
    if (existing >= 0) {
      views.splice(existing, 1);
    }
    views.push({ ...view, builtin: false });
  }
  return views;
}

/** Serializes user views in the documented local shape. */
export function serializeViews(views: readonly SavedView[]): string {
  const stored: StoredView[] = views
    .filter((view) => !view.builtin)
    .map((view) => ({
      name: view.name,
      layout: view.layout,
      filter: view.filter,
      display: view.display,
    }));
  return JSON.stringify(stored);
}

/**
 * Drops unknown columns and reveals hidden ones until `minimum` stay visible.
 *
 * Columns are revealed in board order, so a stale stored list cannot narrow the
 * board below the minimum after a status is added or removed.
 */
export function sanitizeHiddenColumns(
  hidden: readonly string[],
  allKeys: readonly string[],
  minimum: number = MIN_VISIBLE_COLUMNS,
): string[] {
  if (allKeys.length === 0) {
    // Status metadata has not loaded yet. Keep the stored keys so a view
    // applied before meta arrives is not cleared; `ensureVisibleColumns`
    // sanitizes again once the real columns are known.
    return [...new Set(hidden.filter((key) => key !== ""))];
  }
  if (allKeys.length <= minimum) {
    return [];
  }
  const hiddenSet = new Set(hidden);
  const known = allKeys.filter((key) => hiddenSet.has(key));
  const visible = allKeys.length - known.length;
  return known.slice(Math.max(0, minimum - visible));
}

/** Returns whether hiding `key` keeps at least `minimum` columns visible. */
export function canHideColumn(
  hidden: readonly string[],
  allKeys: readonly string[],
  key: string,
  minimum: number = MIN_VISIBLE_COLUMNS,
): boolean {
  if (!allKeys.includes(key)) {
    return false;
  }
  const hiddenSet = new Set(hidden);
  hiddenSet.add(key);
  return allKeys.filter((candidate) => !hiddenSet.has(candidate)).length >= minimum;
}

/**
 * Toggles one column, returning the new hidden list.
 *
 * `null` means the change was refused because it would leave fewer than
 * `minimum` columns visible.
 */
export function toggleHiddenColumn(
  hidden: readonly string[],
  allKeys: readonly string[],
  key: string,
  minimum: number = MIN_VISIBLE_COLUMNS,
): string[] | null {
  const current = sanitizeHiddenColumns(hidden, allKeys, minimum);
  if (current.includes(key)) {
    return current.filter((value) => value !== key);
  }
  if (!canHideColumn(current, allKeys, key, minimum)) {
    return null;
  }
  return [...current, key];
}

function sameValues(left: readonly string[], right: readonly string[]): boolean {
  if (left.length !== right.length) {
    return false;
  }
  const sortedLeft = [...left].sort();
  const sortedRight = [...right].sort();
  return sortedLeft.every((value, index) => value === sortedRight[index]);
}

/** Finds the view matching the current filter and display, if any. */
export function findMatchingView(
  views: readonly SavedView[],
  filter: BoardFilter,
  display: ViewDisplay,
): SavedView | undefined {
  const matches = (view: SavedView): boolean =>
    filtersEqual(view.filter, filter) &&
    view.display.showEmpty === display.showEmpty &&
    sameValues(view.display.hiddenColumns, display.hiddenColumns);

  // A user view wins over an identical built-in, so saving a view that mirrors
  // "全部" still selects the view the user just saved.
  return (
    views.find((view) => !view.builtin && matches(view)) ??
    views.find((view) => matches(view))
  );
}

function storage(): Storage | null {
  try {
    return globalThis.localStorage ?? null;
  } catch {
    // Storage can be disabled by the webview's privacy settings.
    return null;
  }
}

/** Reads saved views; malformed storage reads as no views. */
export function readStoredViews(): SavedView[] {
  try {
    return parseViews(storage()?.getItem(VIEWS_STORAGE_KEY) ?? null);
  } catch {
    return [];
  }
}

/** Persists user views; storage failures leave the session usable. */
export function writeStoredViews(views: readonly SavedView[]): void {
  try {
    storage()?.setItem(VIEWS_STORAGE_KEY, serializeViews(views));
  } catch {
    // Quota or privacy failures only lose the preference.
  }
}

/** Reads the hidden columns stored by the last session. */
export function readStoredHiddenColumns(): string[] {
  const raw = (() => {
    try {
      return storage()?.getItem(HIDDEN_COLUMNS_STORAGE_KEY) ?? null;
    } catch {
      return null;
    }
  })();
  if (!raw) {
    return [];
  }
  try {
    return readStringList(JSON.parse(raw));
  } catch {
    return [];
  }
}

/** Persists the hidden columns; storage failures leave the session usable. */
export function writeStoredHiddenColumns(columns: readonly string[]): void {
  try {
    storage()?.setItem(HIDDEN_COLUMNS_STORAGE_KEY, JSON.stringify(columns));
  } catch {
    // Quota or privacy failures only lose the preference.
  }
}
