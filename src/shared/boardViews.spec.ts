import { beforeEach, describe, expect, it } from "vitest";

import type { StatusDefinition } from "../api/schemas";
import { emptyFilter } from "./boardFilters";
import {
  HIDDEN_COLUMNS_STORAGE_KEY,
  MIN_VISIBLE_COLUMNS,
  VIEWS_STORAGE_KEY,
  builtinViews,
  canHideColumn,
  findMatchingView,
  parseViews,
  readStoredHiddenColumns,
  readStoredViews,
  sanitizeHiddenColumns,
  serializeViews,
  toggleHiddenColumn,
  writeStoredHiddenColumns,
  writeStoredViews,
  type SavedView,
} from "./boardViews";

const STATUSES: StatusDefinition[] = [
  { key: "backlog", name: "待办池", color: "#94a3b8", category: "unstarted", position: 1, is_system: true },
  { key: "todo", name: "待开始", color: "#64748b", category: "unstarted", position: 2, is_system: true },
  { key: "in_progress", name: "进行中", color: "#3b82f6", category: "started", position: 3, is_system: true },
  { key: "in_review", name: "待验收", color: "#f59e0b", category: "started", position: 4, is_system: true },
  { key: "done", name: "已完成", color: "#22c55e", category: "done", position: 5, is_system: true },
  { key: "blocked", name: "阻塞", color: "#ef4444", category: "started", position: 6, is_system: true },
  { key: "cancelled", name: "已取消", color: "#6b7280", category: "closed", position: 7, is_system: true },
];

const ALL_KEYS = STATUSES.map((status) => status.key);

const SAVED: SavedView = {
  name: "我的进行中",
  layout: "board",
  filter: { status: ["in_progress"], priority: ["high"], label_id: [], project_id: [], q: "" },
  display: { grouping: "status", showEmpty: false, hiddenColumns: ["backlog"] },
  builtin: false,
};

beforeEach(() => {
  localStorage.clear();
});

describe("saved views", () => {
  it("round-trips the documented local view shape", () => {
    const raw = serializeViews([SAVED]);

    expect(JSON.parse(raw)).toEqual([
      {
        name: "我的进行中",
        layout: "board",
        filter: { status: ["in_progress"], priority: ["high"], label_id: [], project_id: [], q: "" },
        display: { grouping: "status", showEmpty: false, hiddenColumns: ["backlog"] },
      },
    ]);
    expect(parseViews(raw)).toEqual([SAVED]);
  });

  it("drops malformed entries and fills display defaults", () => {
    const raw = JSON.stringify([
      null,
      "not a view",
      { name: "" },
      { name: "  压缩  ", filter: { status: "todo" }, display: { showEmpty: "yes" } },
    ]);

    expect(parseViews(raw)).toEqual([
      {
        name: "压缩",
        layout: "board",
        filter: emptyFilter(),
        display: { grouping: "status", showEmpty: true, hiddenColumns: [] },
        builtin: false,
      },
    ]);
  });

  it("returns no views for invalid storage", () => {
    expect(parseViews("{not json")).toEqual([]);
    expect(parseViews(null)).toEqual([]);
    expect(parseViews(JSON.stringify({ name: "object" }))).toEqual([]);
  });

  it("lets a later entry replace an earlier view with the same name", () => {
    const raw = JSON.stringify([
      { name: "重复", filter: { status: ["todo"] } },
      { name: "重复", filter: { status: ["done"] } },
    ]);

    const views = parseViews(raw);

    expect(views).toHaveLength(1);
    expect(views[0]!.filter.status).toEqual(["done"]);
  });

  it("persists and restores only user views", () => {
    const views = [...builtinViews(STATUSES), SAVED];

    writeStoredViews(views);

    const stored = JSON.parse(localStorage.getItem(VIEWS_STORAGE_KEY) ?? "[]") as unknown[];
    expect(stored).toHaveLength(1);
    expect(readStoredViews()).toEqual([SAVED]);
  });

  it("builds built-in views from status categories", () => {
    const views = builtinViews(STATUSES);

    expect(views.map((view) => view.name)).toEqual(["全部", "未完成", "已完成"]);
    expect(views[0]!.filter).toEqual(emptyFilter());
    expect(views[1]!.filter.status).toEqual([
      "backlog",
      "todo",
      "in_progress",
      "in_review",
      "blocked",
    ]);
    expect(views[2]!.filter.status).toEqual(["done"]);
    expect(views.every((view) => view.builtin)).toBe(true);
  });

  it("finds the view matching the current filter and display", () => {
    const views = builtinViews(STATUSES);
    const unfinished = views[1]!;

    expect(
      findMatchingView(
        views,
        { ...emptyFilter(), status: [...unfinished.filter.status].reverse() },
        unfinished.display,
      )?.name,
    ).toBe("未完成");

    expect(
      findMatchingView(
        views,
        unfinished.filter,
        { ...unfinished.display, hiddenColumns: ["backlog"] },
      ),
    ).toBeUndefined();

    // A user view that mirrors a built-in is still the selected one.
    const mirror: SavedView = {
      ...views[0]!,
      name: "我的全部",
      builtin: false,
    };
    expect(
      findMatchingView([...views, mirror], emptyFilter(), mirror.display)?.name,
    ).toBe("我的全部");
  });
});

describe("hidden columns", () => {
  it("drops unknown columns and reveals columns below the minimum", () => {
    expect(sanitizeHiddenColumns(["nope", "backlog"], ALL_KEYS)).toEqual(["backlog"]);

    // Five hidden leaves only two visible, so the first hidden column returns.
    expect(
      sanitizeHiddenColumns(
        ["backlog", "todo", "in_progress", "in_review", "blocked"],
        ALL_KEYS,
      ),
    ).toEqual(["todo", "in_progress", "in_review", "blocked"]);
  });

  it("keeps stored keys while status metadata is unavailable", () => {
    // A view applied before meta arrives must not lose its hidden columns.
    expect(sanitizeHiddenColumns(["backlog", "nope", "backlog"], [])).toEqual([
      "backlog",
      "nope",
    ]);
  });

  it("never hides when the board has only the minimum columns", () => {
    expect(sanitizeHiddenColumns(["a"], ["a", "b", "c"])).toEqual([]);
    expect(toggleHiddenColumn([], ["a", "b", "c"], "a")).toBeNull();
  });

  it("refuses to hide below the minimum but always allows revealing", () => {
    expect(canHideColumn([], ["a", "b", "c", "d"], "a")).toBe(true);
    expect(toggleHiddenColumn(["a"], ["a", "b", "c", "d"], "b")).toBeNull();
    expect(toggleHiddenColumn(["a"], ["a", "b", "c", "d"], "a")).toEqual([]);
    expect(canHideColumn([], ["a", "b", "c", "d"], "not-a-column")).toBe(false);
  });

  it("persists and restores hidden columns", () => {
    writeStoredHiddenColumns(["in_progress"]);

    expect(localStorage.getItem(HIDDEN_COLUMNS_STORAGE_KEY)).toBe('["in_progress"]');
    expect(readStoredHiddenColumns()).toEqual(["in_progress"]);

    localStorage.setItem(HIDDEN_COLUMNS_STORAGE_KEY, "not json");
    expect(readStoredHiddenColumns()).toEqual([]);
  });

  it("keeps the documented three-column minimum", () => {
    expect(MIN_VISIBLE_COLUMNS).toBe(3);
  });
});
