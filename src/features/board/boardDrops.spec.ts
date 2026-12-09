import { describe, expect, it } from "vitest";

import type { Issue } from "../../api/schemas";
import {
  applyDrop,
  applyMoveResult,
  isDraggableIssue,
  resolveDrop,
  rollbackPlacement,
  type BoardDrop,
} from "./boardDrops";

function issue(
  overrides: Partial<Issue> & Pick<Issue, "id" | "status" | "position">,
): Issue {
  return {
    tenant_id: "tenant-1",
    number: 1,
    title: `Issue ${overrides.id}`,
    description: "",
    priority: "none",
    due_date: null,
    parent_id: null,
    parent: null,
    project_id: "project-1",
    project: { id: "project-1", name: "项目", color: "#3b82f6" },
    subtask_progress: { total: 0, completed: 0 },
    revision: 0,
    labels: [],
    archived_at: null,
    created_at: "2026-11-27T00:00:00Z",
    updated_at: "2026-11-27T00:00:00Z",
    ...overrides,
  };
}

/** Three cards stacked in `todo` at 1024, 2048, 3072. */
const BOARD: Issue[] = [
  issue({ id: "a", status: "todo", position: 1024, number: 1 }),
  issue({ id: "b", status: "todo", position: 2048, number: 2 }),
  issue({ id: "c", status: "todo", position: 3072, number: 3 }),
];

const STATUSES = ["backlog", "todo", "in_progress", "done"];

function drop(overrides: Partial<BoardDrop> & Pick<BoardDrop, "issueId">): BoardDrop {
  return { fromStatus: "todo", toStatus: "todo", newIndex: 0, ...overrides };
}

describe("isDraggableIssue", () => {
  it("rejects optimistic create placeholders", () => {
    expect(isDraggableIssue(issue({ id: "real", status: "todo", position: 1024 }))).toBe(true);
    expect(
      isDraggableIssue(issue({ id: "pending", status: "todo", position: 1024, number: 0 })),
    ).toBe(false);
  });
});

describe("resolveDrop", () => {
  it("reports the neighbours when a card moves between two others", () => {
    // "a" dropped after "b" but before "c": index 1 in the list without "a".
    const outcome = resolveDrop(BOARD, drop({ issueId: "a", newIndex: 1 }), STATUSES);

    expect(outcome).toEqual({
      kind: "move",
      slot: { issueId: "a", status: "todo", beforeId: "b", afterId: "c" },
    });
  });

  it("uses only the lower neighbour at the top of a list", () => {
    const outcome = resolveDrop(BOARD, drop({ issueId: "c", newIndex: 0 }), STATUSES);

    expect(outcome).toMatchObject({
      kind: "move",
      slot: { beforeId: null, afterId: "a" },
    });
  });

  it("uses only the upper neighbour at the bottom of a list", () => {
    const outcome = resolveDrop(BOARD, drop({ issueId: "a", newIndex: 2 }), STATUSES);

    expect(outcome).toMatchObject({
      kind: "move",
      slot: { beforeId: "c", afterId: null },
    });
  });

  it("reports both anchors as null when dropping into an empty column", () => {
    const outcome = resolveDrop(
      BOARD,
      drop({ issueId: "a", toStatus: "backlog", newIndex: 0 }),
      STATUSES,
    );

    expect(outcome).toMatchObject({
      kind: "move",
      slot: { status: "backlog", beforeId: null, afterId: null },
    });
  });

  it("treats dropping a card back where it started as a no-op", () => {
    const outcome = resolveDrop(BOARD, drop({ issueId: "b", newIndex: 1 }), STATUSES);

    expect(outcome).toEqual({ kind: "noop" });
  });

  it("treats a card moved to its own index in another column as a real move", () => {
    const outcome = resolveDrop(
      BOARD,
      drop({ issueId: "a", toStatus: "in_progress", newIndex: 0 }),
      STATUSES,
    );

    expect(outcome).toMatchObject({ kind: "move", slot: { status: "in_progress" } });
  });

  it("refuses a drop into a column meta does not describe", () => {
    const outcome = resolveDrop(BOARD, drop({ issueId: "a", toStatus: "ghost" }), STATUSES);

    expect(outcome).toMatchObject({ kind: "stale" });
  });

  it("refuses a drop when the card is no longer in the list", () => {
    const outcome = resolveDrop(BOARD, drop({ issueId: "gone" }), STATUSES);

    expect(outcome).toMatchObject({ kind: "stale" });
  });

  it("refuses a drop once the card's column changed under the drag", () => {
    const outcome = resolveDrop(
      BOARD,
      drop({ issueId: "a", fromStatus: "backlog", toStatus: "done" }),
      STATUSES,
    );

    expect(outcome).toMatchObject({ kind: "stale" });
  });

  it("clamps an out-of-range index to the end of the list", () => {
    const outcome = resolveDrop(BOARD, drop({ issueId: "a", newIndex: 99 }), STATUSES);

    expect(outcome).toMatchObject({ kind: "move", slot: { beforeId: "c", afterId: null } });
  });

  it("never anchors on an optimistic placeholder", () => {
    const withDraft = [
      ...BOARD,
      issue({ id: "draft", status: "todo", position: 4096, number: 0 }),
    ];
    const outcome = resolveDrop(
      withDraft,
      drop({ issueId: "a", newIndex: 99 }),
      STATUSES,
    );

    expect(outcome).toMatchObject({ kind: "move", slot: { beforeId: "c", afterId: null } });
  });

  it("keeps the visible anchors when the full column matches", () => {
    const outcome = resolveDrop(BOARD, drop({ issueId: "a", newIndex: 1 }), STATUSES, BOARD);

    expect(outcome).toEqual({
      kind: "move",
      slot: { issueId: "a", status: "todo", beforeId: "b", afterId: "c" },
    });
  });

  it("expands a visible slot to adjacent anchors in the full column", () => {
    // The filter hides "b"; "d" is dropped between the visible "a" and "c".
    const d = issue({ id: "d", status: "todo", position: 4096, number: 4 });
    const visible = [BOARD[0]!, BOARD[2]!, d];
    const outcome = resolveDrop(
      visible,
      drop({ issueId: "d", newIndex: 1 }),
      STATUSES,
      [...BOARD, d],
    );

    expect(outcome).toEqual({
      kind: "move",
      slot: {
        issueId: "d",
        status: "todo",
        beforeId: "a",
        afterId: "c",
        requestBeforeId: "b",
        requestAfterId: "c",
      },
    });
  });

  it("lands at the true bottom when hidden cards follow the last visible one", () => {
    // Visible order is "c", "a"; "b" sits between them in the full column and
    // "hidden" follows "a", so the visible bottom is not the column's bottom.
    const c = issue({ id: "c", status: "todo", position: 1024, number: 1 });
    const a = issue({ id: "a", status: "todo", position: 3072, number: 2 });
    const b = issue({ id: "b", status: "todo", position: 2048, number: 3 });
    const hidden = issue({ id: "hidden", status: "todo", position: 4096, number: 4 });
    const outcome = resolveDrop(
      [c, a],
      drop({ issueId: "c", newIndex: 1 }),
      STATUSES,
      [c, b, a, hidden],
    );

    expect(outcome).toEqual({
      kind: "move",
      slot: {
        issueId: "c",
        status: "todo",
        beforeId: "a",
        afterId: null,
        requestBeforeId: "hidden",
        requestAfterId: null,
      },
    });
  });

  it("uses a hidden card above the first visible one when dropping at the top", () => {
    const hidden = issue({ id: "hidden", status: "todo", position: 512, number: 4 });
    const outcome = resolveDrop(
      BOARD,
      drop({ issueId: "c", newIndex: 0 }),
      STATUSES,
      [hidden, ...BOARD],
    );

    expect(outcome).toEqual({
      kind: "move",
      slot: {
        issueId: "c",
        status: "todo",
        beforeId: null,
        afterId: "a",
        requestBeforeId: "hidden",
        requestAfterId: "a",
      },
    });
  });

  it("falls back to visible anchors when the snapshot lacks the neighbour", () => {
    const outcome = resolveDrop(
      BOARD,
      drop({ issueId: "a", newIndex: 1 }),
      STATUSES,
      [BOARD[1]!],
    );

    expect(outcome).toEqual({
      kind: "move",
      slot: { issueId: "a", status: "todo", beforeId: "b", afterId: "c" },
    });
  });
});

describe("applyDrop", () => {
  it("places a card in the midpoint between its neighbours", () => {
    const next = applyDrop(
      BOARD,
      { issueId: "c", status: "todo", beforeId: null, afterId: "a" },
    );

    expect(next.map((item) => item.id)).toEqual(["c", "a", "b"]);
    expect(next.find((item) => item.id === "c")?.position).toBe(0);
  });

  it("places a card one step past the lower neighbour at the bottom", () => {
    const next = applyDrop(
      BOARD,
      { issueId: "a", status: "todo", beforeId: "c", afterId: null },
    );

    expect(next.map((item) => item.id)).toEqual(["b", "c", "a"]);
    expect(next.find((item) => item.id === "a")?.position).toBe(4096);
  });

  it("moves a card into an empty column at the initial position", () => {
    const next = applyDrop(
      BOARD,
      { issueId: "a", status: "done", beforeId: null, afterId: null },
    );

    const moved = next.find((item) => item.id === "a");
    expect(moved?.status).toBe("done");
    expect(moved?.position).toBe(1024);
  });

  it("keeps every other card where it was", () => {
    const next = applyDrop(
      BOARD,
      { issueId: "c", status: "todo", beforeId: null, afterId: "a" },
    );

    const others = next.filter((item) => item.id !== "c");
    expect(others.map((item) => [item.id, item.status, item.position])).toEqual(
      BOARD.slice(0, 2).map((item) => [item.id, item.status, item.position]),
    );
  });
});

describe("applyMoveResult", () => {
  it("takes the server's placement and renumbers siblings", () => {
    const moved = issue({ id: "a", status: "done", position: 1024, revision: 3 });
    const next = applyMoveResult(BOARD, moved, [{ id: "b", position: 1024 }]);

    expect(next.find((item) => item.id === "a")).toMatchObject({
      status: "done",
      position: 1024,
      revision: 3,
    });
    expect(next.find((item) => item.id === "b")?.position).toBe(1024);
    expect(next.find((item) => item.id === "c")?.position).toBe(3072);
  });

  it("does not clobber an edit the move response did not carry", () => {
    // A concurrent inline edit changed "c" after the move read its copy.
    const editedC = { ...BOARD[2]!, title: "改过的标题", revision: 2 };
    const moved = issue({ id: "c", status: "todo", position: 4096, revision: 1 });
    const next = applyMoveResult([BOARD[0]!, BOARD[1]!, editedC], moved, []);

    expect(next.find((item) => item.id === "c")?.title).toBe("改过的标题");
  });

  it("orders the list by the server's positions rather than the client's", () => {
    const moved = issue({ id: "c", status: "todo", position: 0, number: 3 });
    const next = applyMoveResult(BOARD, moved, [{ id: "a", position: 1024 }]);

    expect(next.map((item) => item.id)).toEqual(["c", "a", "b"]);
  });
});

describe("rollbackPlacement", () => {
  it("restores the card's column and position", () => {
    const moved = { ...BOARD[0]!, status: "done", position: 1024 };
    const list = [moved, BOARD[1]!, BOARD[2]!];

    const next = rollbackPlacement(list, BOARD[0]!);

    expect(next.find((item) => item.id === "a")).toMatchObject({
      status: "todo",
      position: 1024,
    });
    expect(next.map((item) => item.id)).toEqual(["a", "b", "c"]);
  });

  it("leaves fields other than placement alone", () => {
    const edited = { ...BOARD[0]!, title: "新标题" };
    const next = rollbackPlacement([{ ...edited, status: "done" }], edited);

    expect(next[0]?.title).toBe("新标题");
  });
});
