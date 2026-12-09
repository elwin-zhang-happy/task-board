// Table view state and pure helpers (M5-02).
//
// Column visibility, sort, grouping, and the layout choice are local
// preferences; none of them reaches the backend except the whitelisted `sort`
// and `order` query parameters.

import type {
  BatchResult,
  Issue,
  Project,
  StatusDefinition,
} from "../api/schemas";
import type { IssueSortKey, SortOrder } from "../api/issues";

/** Board or table layout. */
export type BoardLayout = "board" | "table";

/** Columns the table can render. */
export type TableColumnKey =
  | "title"
  | "status"
  | "project"
  | "priority"
  | "labels"
  | "due_date"
  | "created_at";

/** Grouping choices for the table. */
export type TableGrouping = "none" | "status" | "priority" | "project";

/** Current sort; `key: null` keeps the backend's board order. */
export interface TableSort {
  key: IssueSortKey | null;
  order: SortOrder;
}

/** One rendered column and the sort key it maps to, if any. */
export interface TableColumn {
  key: TableColumnKey;
  label: string;
  sortable: IssueSortKey | null;
}

/** A group of table rows. The ungrouped table uses one synthetic group. */
export interface TableGroup {
  key: string;
  label: string;
  issues: Issue[];
}

/** localStorage keys for the table preferences. */
export const LAYOUT_STORAGE_KEY = "lighthouse-task-board.layout";
export const TABLE_COLUMNS_STORAGE_KEY = "lighthouse-task-board.tableColumns";
export const TABLE_SORT_STORAGE_KEY = "lighthouse-task-board.tableSort";
export const TABLE_GROUPING_STORAGE_KEY = "lighthouse-task-board.tableGrouping";

/** Column order in the table header. */
export const TABLE_COLUMNS: readonly TableColumn[] = [
  { key: "title", label: "标题", sortable: "title" },
  { key: "status", label: "状态", sortable: "status" },
  { key: "project", label: "项目", sortable: null },
  { key: "priority", label: "优先级", sortable: "priority" },
  { key: "labels", label: "标签", sortable: null },
  { key: "due_date", label: "截止日期", sortable: "due_date" },
  { key: "created_at", label: "创建时间", sortable: "created_at" },
];

/** Columns shown until the user hides some. */
export const DEFAULT_TABLE_COLUMNS: TableColumnKey[] = [
  "title",
  "status",
  "project",
  "priority",
  "labels",
  "due_date",
];

const COLUMN_KEYS = TABLE_COLUMNS.map((column) => column.key);
const SORT_KEYS: readonly IssueSortKey[] = [
  "number",
  "title",
  "status",
  "priority",
  "due_date",
  "created_at",
  "updated_at",
];

function isColumnKey(value: unknown): value is TableColumnKey {
  return typeof value === "string" && COLUMN_KEYS.includes(value as TableColumnKey);
}

/** Returns whether `value` is a sort key the backend accepts. */
export function isSortKey(value: unknown): value is IssueSortKey {
  return typeof value === "string" && SORT_KEYS.includes(value as IssueSortKey);
}

/** Normalizes a stored column list in canonical header order. */
export function sanitizeTableColumns(raw: unknown): TableColumnKey[] {
  if (!Array.isArray(raw)) {
    return [...DEFAULT_TABLE_COLUMNS];
  }
  const wanted = new Set(raw.filter(isColumnKey));
  const columns = COLUMN_KEYS.filter((key) => wanted.has(key));
  return columns.length > 0 ? columns : [...DEFAULT_TABLE_COLUMNS];
}

/**
 * Toggles one column, returning the new list.
 *
 * `null` means the change was refused because at least one column must stay
 * visible.
 */
export function toggleTableColumn(
  columns: readonly TableColumnKey[],
  key: TableColumnKey,
): TableColumnKey[] | null {
  const current = sanitizeTableColumns(columns);
  if (current.includes(key)) {
    if (current.length === 1) {
      return null;
    }
    return current.filter((candidate) => candidate !== key);
  }
  return COLUMN_KEYS.filter((candidate) => candidate === key || current.includes(candidate));
}

/** Returns the sort produced by clicking a header. */
export function nextSort(current: TableSort, key: IssueSortKey): TableSort {
  if (current.key !== key) {
    return { key, order: "asc" };
  }
  return { key, order: current.order === "asc" ? "desc" : "asc" };
}

/** Default sort: the backend's board order. */
export function defaultTableSort(): TableSort {
  return { key: null, order: "asc" };
}

/** Normalizes the stored sort object. */
export function parseTableSort(raw: unknown): TableSort {
  if (!raw || typeof raw !== "object") {
    return defaultTableSort();
  }
  const record = raw as Record<string, unknown>;
  if (!isSortKey(record.key)) {
    return defaultTableSort();
  }
  return {
    key: record.key,
    order: record.order === "desc" ? "desc" : "asc",
  };
}

/** Normalizes a stored grouping value. */
export function parseTableGrouping(raw: unknown): TableGrouping {
  return raw === "status" || raw === "priority" || raw === "project" ? raw : "none";
}

/** Normalizes a stored layout value. */
export function parseLayout(raw: unknown): BoardLayout {
  return raw === "table" ? "table" : "board";
}

/**
 * Splits the table rows into groups.
 *
 * Group order follows the status/priority metadata so groups do not jump when
 * the list is sorted. Unknown keys keep their first-seen order at the end.
 * Empty groups are dropped. Ungrouped tables return one synthetic group.
 */
export function groupIssues(
  issues: readonly Issue[],
  grouping: TableGrouping,
  statuses: readonly StatusDefinition[],
  priorities: readonly string[],
  projects: readonly Project[] = [],
): TableGroup[] {
  if (issues.length === 0) {
    return [];
  }
  if (grouping === "none") {
    return [{ key: "all", label: "", issues: [...issues] }];
  }

  const order =
    grouping === "status"
      ? statuses.map((status) => status.key)
      : grouping === "priority"
        ? [...priorities]
        : projects.map((project) => project.id);
  const labels = new Map<string, string>();
  if (grouping === "status") {
    for (const status of statuses) {
      labels.set(status.key, status.name);
    }
  } else if (grouping === "project") {
    for (const project of projects) {
      labels.set(project.id, project.name);
    }
  }

  const buckets = new Map<string, Issue[]>();
  for (const key of order) {
    buckets.set(key, []);
  }
  for (const issue of issues) {
    const key =
      grouping === "status"
        ? issue.status
        : grouping === "priority"
          ? issue.priority
          : issue.project_id;
    let bucket = buckets.get(key);
    if (!bucket) {
      bucket = [];
      buckets.set(key, bucket);
    }
    bucket.push(issue);
  }

  return [...buckets]
    .filter(([, bucket]) => bucket.length > 0)
    .map(([key, bucket]) => ({ key, label: labels.get(key) ?? key, issues: bucket }));
}

/** Flattens groups back into rendered row order. */
export function flattenGroups(groups: readonly TableGroup[]): Issue[] {
  return groups.flatMap((group) => group.issues);
}

/**
 * Returns the ids selected by a shift-click.
 *
 * A missing anchor, or one that is no longer rendered, falls back to the
 * clicked row alone so the operation never selects a surprising range.
 */
export function selectionRange(
  orderedIds: readonly string[],
  anchorId: string | null,
  targetId: string,
): string[] {
  const target = orderedIds.indexOf(targetId);
  if (target < 0) {
    return [];
  }
  const anchor = anchorId === null ? -1 : orderedIds.indexOf(anchorId);
  if (anchor < 0) {
    return [targetId];
  }
  const [start, end] = anchor <= target ? [anchor, target] : [target, anchor];
  return orderedIds.slice(start, end + 1);
}

/** Formats an RFC 3339 timestamp as its calendar date. */
export function formatDate(value: string): string {
  return value.slice(0, 10);
}

const BATCH_CODE_LABELS: Record<string, string> = {
  not_found: "任务不存在或不可见",
  archived: "任务已归档",
  unknown_status: "状态不存在",
  invalid_status: "状态无效",
  unknown_label_ids: "标签不存在",
  invalid_label_ids: "标签无效",
  revision_conflict: "任务已被修改",
  position_conflict: "任务列已变化",
  internal: "服务端错误",
  failed: "操作失败",
};

/** Turns a per-item code into a short Chinese explanation. */
export function batchCodeLabel(code: string | undefined): string {
  return code ? (BATCH_CODE_LABELS[code] ?? code) : "操作失败";
}

/**
 * Summarizes a batch response, including why items were skipped.
 *
 * The notice is shown above the table so a partially successful request is
 * never mistaken for a complete one.
 */
export function batchSummary(result: BatchResult): string {
  const parts = [`已更新 ${result.updated} 项`];
  if (result.unchanged > 0) {
    parts.push(`${result.unchanged} 项无变化`);
  }
  if (result.skipped > 0) {
    const reasons = new Map<string, number>();
    for (const item of result.results) {
      if (item.outcome !== "skipped") {
        continue;
      }
      const code = item.code ?? "failed";
      reasons.set(code, (reasons.get(code) ?? 0) + 1);
    }
    const detail = [...reasons]
      .map(([code, count]) => `${count} 项${batchCodeLabel(code)}`)
      .join("、");
    parts.push(`${result.skipped} 项跳过（${detail}）`);
  }
  return `批量操作：${parts.join("，")}。`;
}

function storage(): Storage | null {
  try {
    return globalThis.localStorage ?? null;
  } catch {
    // Storage can be disabled by the webview's privacy settings.
    return null;
  }
}

function readStored(key: string): string | null {
  try {
    return storage()?.getItem(key) ?? null;
  } catch {
    return null;
  }
}

function writeStored(key: string, value: string): void {
  try {
    storage()?.setItem(key, value);
  } catch {
    // Quota or privacy failures only lose the preference.
  }
}

/** Reads the remembered layout. */
export function readStoredLayout(): BoardLayout {
  return parseLayout(readStored(LAYOUT_STORAGE_KEY));
}

/** Persists the layout. */
export function writeStoredLayout(layout: BoardLayout): void {
  writeStored(LAYOUT_STORAGE_KEY, layout);
}

/** Reads the visible table columns. */
export function readStoredTableColumns(): TableColumnKey[] {
  const raw = readStored(TABLE_COLUMNS_STORAGE_KEY);
  if (!raw) {
    return [...DEFAULT_TABLE_COLUMNS];
  }
  try {
    return sanitizeTableColumns(JSON.parse(raw));
  } catch {
    return [...DEFAULT_TABLE_COLUMNS];
  }
}

/** Persists the visible table columns. */
export function writeStoredTableColumns(columns: readonly TableColumnKey[]): void {
  writeStored(TABLE_COLUMNS_STORAGE_KEY, JSON.stringify(columns));
}

/** Reads the remembered sort. */
export function readStoredTableSort(): TableSort {
  const raw = readStored(TABLE_SORT_STORAGE_KEY);
  if (!raw) {
    return defaultTableSort();
  }
  try {
    return parseTableSort(JSON.parse(raw));
  } catch {
    return defaultTableSort();
  }
}

/** Persists the sort. */
export function writeStoredTableSort(sort: TableSort): void {
  writeStored(TABLE_SORT_STORAGE_KEY, JSON.stringify(sort));
}

/** Reads the remembered grouping. */
export function readStoredTableGrouping(): TableGrouping {
  return parseTableGrouping(readStored(TABLE_GROUPING_STORAGE_KEY));
}

/** Persists the grouping. */
export function writeStoredTableGrouping(grouping: TableGrouping): void {
  writeStored(TABLE_GROUPING_STORAGE_KEY, JSON.stringify(grouping));
}
