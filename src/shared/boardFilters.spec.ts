import { describe, expect, it } from "vitest";

import {
  emptyFilter,
  filterSearchParams,
  filterUrl,
  filtersEqual,
  isFilterActive,
  MAX_KEYWORD_LENGTH,
  normalizeFilter,
  parseFilter,
  toIssueFilters,
  toggleFilterValue,
} from "./boardFilters";

describe("board filters", () => {
  it("parses comma-separated and repeated parameters", () => {
    const filter = parseFilter(
      "?status=backlog,%20todo&status=done&priority=high&label_id=a,b&project_id=p1,p2&q=%20登录%20",
    );

    expect(filter).toEqual({
      status: ["backlog", "todo", "done"],
      priority: ["high"],
      label_id: ["a", "b"],
      project_id: ["p1", "p2"],
      q: "登录",
    });
  });

  it("defaults every condition when the URL has none", () => {
    expect(parseFilter("")).toEqual(emptyFilter());
  });

  it("serializes only active conditions", () => {
    const params = filterSearchParams({
      status: ["todo"],
      priority: [],
      label_id: ["label-1"],
      project_id: ["project-1"],
      q: "   ",
    });

    expect(params.get("status")).toBe("todo");
    expect(params.get("label_id")).toBe("label-1");
    expect(params.get("project_id")).toBe("project-1");
    expect(params.has("priority")).toBe(false);
    expect(params.has("q")).toBe(false);
  });

  it("rewrites filter parameters while keeping unrelated ones", () => {
    expect(
      filterUrl("http://localhost/?foo=1&status=todo", {
        ...emptyFilter(),
        priority: ["high"],
      }),
    ).toBe("/?foo=1&priority=high");

    expect(filterUrl("http://localhost/#board", emptyFilter())).toBe("/#board");
  });

  it("converts to API filters and drops empty values", () => {
    expect(
      toIssueFilters({
        status: ["todo"],
        priority: [],
        label_id: [],
        project_id: [],
        q: "  ",
      }),
    ).toEqual({ status: ["todo"] });
    expect(toIssueFilters({ ...emptyFilter(), q: "  登录  " })).toEqual({ q: "登录" });
  });

  it("toggles values and reports whether any condition is active", () => {
    const filtered = toggleFilterValue(emptyFilter(), "status", "todo");

    expect(filtered.status).toEqual(["todo"]);
    expect(isFilterActive(filtered)).toBe(true);
    expect(toggleFilterValue(filtered, "status", "todo").status).toEqual([]);
    expect(isFilterActive(emptyFilter())).toBe(false);
    expect(isFilterActive({ ...emptyFilter(), q: "  " })).toBe(false);
  });

  it("compares filters by selected values regardless of order", () => {
    expect(
      filtersEqual(
        { status: ["a", "b"], priority: [], label_id: [], project_id: [], q: "" },
        { status: ["b", "a"], priority: [], label_id: [], project_id: [], q: " " },
      ),
    ).toBe(true);
    expect(
      filtersEqual(
        { ...emptyFilter(), status: ["a"] },
        { ...emptyFilter(), status: ["b"] },
      ),
    ).toBe(false);
    expect(
      filtersEqual(
        { ...emptyFilter(), project_id: ["p1"] },
        { ...emptyFilter(), project_id: ["p2"] },
      ),
    ).toBe(false);
  });

  it("normalizes duplicates but keeps the query text verbatim", () => {
    expect(normalizeFilter({ status: ["todo", "todo", ""], q: "登录 " })).toEqual({
      status: ["todo"],
      priority: [],
      label_id: [],
      project_id: [],
      q: "登录 ",
    });
  });

  it("clamps keywords to the API limit before serializing", () => {
    const long = "a".repeat(MAX_KEYWORD_LENGTH + 20);

    expect(parseFilter(`?q=${long}`).q).toHaveLength(MAX_KEYWORD_LENGTH);
    expect(toIssueFilters({ ...emptyFilter(), q: long }).q).toHaveLength(
      MAX_KEYWORD_LENGTH,
    );
    expect(filterSearchParams({ ...emptyFilter(), q: long }).get("q")).toHaveLength(
      MAX_KEYWORD_LENGTH,
    );
  });
});
