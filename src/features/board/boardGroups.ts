// Pure board helpers: grouping, ordering, and due-date checks.

import type { Issue, StatusDefinition } from "../../api/schemas";

/** One rendered board column. */
export interface BoardColumn {
  /** Status key used for new issues and as the render key. */
  key: string;
  /** Display label. */
  name: string;
  /** Hex color from the status definition. */
  color: string;
  /** Number of visible issues in the column. */
  count: number;
  /** Issues ordered by board position. */
  issues: Issue[];
}

/** Fallback color for a status that the metadata response did not describe. */
const UNKNOWN_STATUS_COLOR = "#94a3b8";

/**
 * Builds the columns for the board.
 *
 * Known statuses keep the metadata order and are rendered even when empty.
 * Issues whose status is not in `statuses` (for example after a degraded meta
 * response) are collected into trailing columns so no task becomes invisible.
 * When `statuses` is empty — meta failed to load — columns are derived from the
 * issues themselves so cached tasks stay visible while the banner explains the
 * failure.
 */
export function buildColumns(
  statuses: readonly StatusDefinition[],
  issues: readonly Issue[],
): BoardColumn[] {
  const columns: BoardColumn[] = statuses.map((status) => ({
    key: status.key,
    name: status.name,
    color: status.color,
    count: 0,
    issues: [],
  }));
  const byKey = new Map(columns.map((column) => [column.key, column]));

  for (const issue of issues) {
    let column = byKey.get(issue.status);
    if (!column) {
      column = {
        key: issue.status,
        name: issue.status,
        color: UNKNOWN_STATUS_COLOR,
        count: 0,
        issues: [],
      };
      byKey.set(issue.status, column);
      columns.push(column);
    }
    column.issues.push(issue);
  }

  for (const column of columns) {
    column.issues = sortByPosition(column.issues);
    column.count = column.issues.length;
  }

  return columns;
}

/** Orders issues top-to-bottom within a column; id breaks position ties. */
export function sortByPosition(issues: readonly Issue[]): Issue[] {
  return [...issues].sort((left, right) =>
    left.position === right.position
      ? left.id.localeCompare(right.id)
      : left.position - right.position,
  );
}

/** Returns today's local calendar date as `YYYY-MM-DD`. */
export function todayIsoDate(now: Date = new Date()): string {
  const year = now.getFullYear();
  const month = String(now.getMonth() + 1).padStart(2, "0");
  const day = String(now.getDate()).padStart(2, "0");
  return `${year}-${month}-${day}`;
}

/** Returns whether a due date is before today; `null` is never overdue. */
export function isOverdue(dueDate: string | null, today: string = todayIsoDate()): boolean {
  return dueDate !== null && dueDate < today;
}
