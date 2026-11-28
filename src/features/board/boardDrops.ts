//! Pure helpers for drag-and-drop: drop anchors, optimistic placement, and
//! merging the backend's move result back into the list.
//!
//! These live outside `useBoard` so the tricky parts — which neighbours a drop
//! reports, where the optimistic card lands, and how `sibling_updates` fold
//! into the cache — can be unit tested without mounting components or mocking
//! the network.
//!
//! A drop is keyed by `(issueId, status)` plus the index the card landed on,
//! not by a list index alone: `vue-draggable-plus` restores the source list's
//! DOM before `onEnd` runs, so the DOM already reads as it did before the drag.
//! The index is measured against the cache instead, and the visible order is
//! rebuilt from it when the optimistic update lands.

import type { Issue, MoveResult, SiblingUpdate } from "../../api/schemas";
import { sortByPosition } from "./boardGroups";

/** One card's drop, as the column's Sortable list reported it. */
export interface BoardDrop {
  /** Issue that was dragged. */
  issueId: string;
  /** Status key of the list the card left. */
  fromStatus: string;
  /** Status key of the list the card was dropped into. */
  toStatus: string;
  /**
   * Index the card occupies in the target list, counting only draggable cards.
   * Within the source list the card itself still counts; across columns the
   * target list is read without it.
   */
  newIndex: number;
}

/** Where one card was dropped, expressed as the neighbours it will sit between. */
export interface DropSlot {
  /** Issue being moved. */
  issueId: string;
  /** Status key of the list the card was dropped into. */
  status: string;
  /** Visible card that will precede the moved card; `null` at the top of the list. */
  beforeId: string | null;
  /** Visible card that will follow the moved card; `null` at the bottom of the list. */
  afterId: string | null;
  /**
   * Anchors sent to the move endpoint when a filter hides cards.
   *
   * The server requires its two anchors to be adjacent in the full column, so
   * visible neighbours are not always usable. These name the full column's
   * neighbours of the slot; absent when they equal `beforeId`/`afterId`.
   */
  requestBeforeId?: string | null;
  requestAfterId?: string | null;
}

/** Result of resolving a drop against the current cache. */
export type DropOutcome =
  | { kind: "move"; slot: DropSlot }
  | { kind: "noop" }
  | { kind: "stale"; reason: string };

/** Spacing used between optimistic positions, matching the backend's step. */
export const POSITION_STEP = 1024;

/**
 * Returns whether a card can be dragged and named as a drop anchor.
 *
 * Optimistic create placeholders (`number === 0`) render as cards but have no
 * server row, so they must neither start a drag nor become a neighbour the
 * backend would be asked to look up.
 */
export function isDraggableIssue(issue: Issue): boolean {
  return issue.number > 0;
}

/**
 * Resolves where a card landed, in terms of its new neighbours.
 *
 * The target list is read from the cache with the moved card taken out, then
 * the reported index is used to pick the cards on either side. When a filter
 * hides cards, the visible neighbours may not be adjacent in the full column;
 * passing `fullIssues` adds the adjacent anchors the move endpoint requires.
 * When the cache no longer matches the drag (another write landed mid-drag),
 * the drop is reported as stale rather than guessed at; the caller refetches.
 */
export function resolveDrop(
  issues: readonly Issue[],
  drop: BoardDrop,
  knownStatuses: readonly string[],
  fullIssues?: readonly Issue[],
): DropOutcome {
  const draggable = issues.filter(isDraggableIssue);
  const moving = draggable.find((issue) => issue.id === drop.issueId);
  if (!moving) {
    return { kind: "stale", reason: "要移动的任务已不在列表中" };
  }
  // The card left the column it was dragged from; the anchors would be wrong.
  if (moving.status !== drop.fromStatus) {
    return { kind: "stale", reason: "任务所在列已变化" };
  }
  // Dropping into a column meta does not know would send an unknown status.
  if (!knownStatuses.includes(drop.toStatus)) {
    return { kind: "stale", reason: "目标列不存在" };
  }

  const target = sortByPosition(draggable.filter((issue) => issue.status === drop.toStatus));
  const others = target.filter((issue) => issue.id !== drop.issueId);
  const index = Math.min(Math.max(drop.newIndex, 0), others.length);

  if (drop.toStatus === drop.fromStatus && target.indexOf(moving) === index) {
    return { kind: "noop" };
  }

  const beforeId = index > 0 ? others[index - 1]!.id : null;
  const afterId = index < others.length ? others[index]!.id : null;
  const slot: DropSlot = {
    issueId: drop.issueId,
    status: drop.toStatus,
    beforeId,
    afterId,
  };

  // The move endpoint inserts between adjacent full-column neighbours. Visible
  // anchors are only usable when no hidden card sits between them.
  const request = fullIssues
    ? fullColumnAnchors(fullIssues, drop.toStatus, drop.issueId, others[index])
    : null;
  if (request && (request.beforeId !== beforeId || request.afterId !== afterId)) {
    slot.requestBeforeId = request.beforeId;
    slot.requestAfterId = request.afterId;
  }

  return { kind: "move", slot };
}

/**
 * Returns the full column's slot bounded by the drop's visible neighbours.
 *
 * `belowVisible` is the visible card that will follow the moved card, or
 * `undefined` at the end of the filtered list; dropping there lands at the
 * column's true bottom so hidden cards never stay stranded below the card.
 * `null` means the snapshot cannot describe the slot, so the caller must keep
 * the visible anchors.
 */
function fullColumnAnchors(
  issues: readonly Issue[],
  status: string,
  movedId: string,
  belowVisible: Issue | undefined,
): { beforeId: string | null; afterId: string | null } | null {
  const column = sortByPosition(
    issues.filter(
      (issue) =>
        issue.status === status && issue.id !== movedId && isDraggableIssue(issue),
    ),
  );
  if (!belowVisible) {
    return { beforeId: column[column.length - 1]?.id ?? null, afterId: null };
  }
  const index = column.findIndex((issue) => issue.id === belowVisible.id);
  if (index < 0) {
    return null;
  }
  return {
    beforeId: index > 0 ? column[index - 1]!.id : null,
    afterId: belowVisible.id,
  };
}

/**
 * Applies a drop to the list optimistically.
 *
 * The moved card takes the midpoint between its neighbours, or one step past
 * the single neighbour present at a list's edge, so its rendered order is right
 * before the backend answers. The backend recomputes the real position and
 * renumbers the column if the gap is exhausted; this value never leaves the
 * client.
 */
export function applyDrop(issues: readonly Issue[], slot: DropSlot): Issue[] {
  const moving = issues.find((issue) => issue.id === slot.issueId);
  if (!moving) {
    return [...issues];
  }

  const before = slot.beforeId
    ? issues.find((issue) => issue.id === slot.beforeId)
    : undefined;
  const after = slot.afterId
    ? issues.find((issue) => issue.id === slot.afterId)
    : undefined;

  let position: number;
  if (before && after) {
    position = (before.position + after.position) / 2;
  } else if (before) {
    position = before.position + POSITION_STEP;
  } else if (after) {
    position = after.position - POSITION_STEP;
  } else {
    position = POSITION_STEP;
  }

  const next = issues.map((issue) =>
    issue.id === slot.issueId ? { ...issue, status: slot.status, position } : issue,
  );
  return sortByPosition(next);
}

/**
 * Folds a confirmed move into the list.
 *
 * `authoritative` is the moved issue in its server state; `siblings` carries
 * the positions of cards a rebalance renumbered. Both overwrite only the fields
 * they own, so a concurrent edit is not clobbered by a move that read an older
 * copy of the issue.
 */
export function applyMoveResult(
  issues: readonly Issue[],
  authoritative: Issue,
  siblings: readonly SiblingUpdate[],
): Issue[] {
  const positions = new Map(siblings.map((sibling) => [sibling.id, sibling.position]));
  const next = issues.map((issue) => {
    if (issue.id === authoritative.id) {
      return { ...issue, status: authoritative.status, position: authoritative.position,
        revision: authoritative.revision };
    }
    const position = positions.get(issue.id);
    return position === undefined ? issue : { ...issue, position };
  });
  return sortByPosition(next);
}

/** Convenience wrapper for `applyMoveResult` given the API's response shape. */
export function applyMoveResponse(issues: readonly Issue[], result: MoveResult): Issue[] {
  return applyMoveResult(issues, result.issue, result.sibling_updates);
}

/** Restores one card's placement after a rejected move, keeping other fields. */
export function rollbackPlacement(
  issues: readonly Issue[],
  previous: Issue,
): Issue[] {
  const next = issues.map((issue) =>
    issue.id === previous.id
      ? { ...issue, status: previous.status, position: previous.position }
      : issue,
  );
  return sortByPosition(next);
}
