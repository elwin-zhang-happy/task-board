import { beforeEach, describe, expect, it } from "vitest";
import { createPinia, setActivePinia } from "pinia";

import type { RunEvent } from "../../api/schemas";
import { MAX_RUN_EVENTS, MAX_TRACKED_RUNS, useRunStore } from "./runStore";

function event(seq: number, kind = "assistant"): RunEvent {
  return {
    run_id: "run-1",
    seq,
    kind,
    payload: { seq },
    created_at: "2026-11-29T00:00:00Z",
  };
}

beforeEach(() => {
  setActivePinia(createPinia());
});

describe("run event store", () => {
  it("keeps only the newest 2000 events per run", () => {
    const store = useRunStore();

    store.merge(
      "run-1",
      Array.from({ length: MAX_RUN_EVENTS + 100 }, (_, index) => event(index + 1)),
    );

    const kept = store.eventsByRun["run-1"] ?? [];
    expect(kept).toHaveLength(MAX_RUN_EVENTS);
    expect(kept[0]?.seq).toBe(101);
    expect(kept[kept.length - 1]?.seq).toBe(2100);
  });

  it("deduplicates appended events by sequence number", () => {
    const store = useRunStore();
    store.track("run-1");
    store.append(event(1));
    store.append(event(2));
    store.append(event(2, "result"));

    expect(store.eventsByRun["run-1"]?.map((item) => item.seq)).toEqual([1, 2]);
    expect(store.eventsByRun["run-1"]?.[1]?.kind).toBe("assistant");
    expect(store.lastSeq("run-1")).toBe(2);
  });

  it("drops live events for a run the user has not opened", () => {
    const store = useRunStore();

    store.append(event(1));
    store.track("run-1");
    store.append(event(2));

    expect(store.eventsByRun["run-1"]?.map((item) => item.seq)).toEqual([2]);
    expect(store.lastSeq("run-1")).toBe(2);
    expect(store.eventsByRun["run-unopened"]).toBeUndefined();
  });

  it("evicts the oldest tracked run when the cap is reached", () => {
    const store = useRunStore();
    for (let index = 0; index < MAX_TRACKED_RUNS + 1; index += 1) {
      store.merge(`run-${index}`, [event(1)]);
    }

    expect(store.trackedRunIds).toHaveLength(MAX_TRACKED_RUNS);
    expect(store.eventsByRun["run-0"]).toBeUndefined();
    expect(store.eventsByRun[`run-${MAX_TRACKED_RUNS}`]).toHaveLength(1);
  });

  it("merges replay out of order and keeps the newest copy", () => {
    const store = useRunStore();
    store.merge("run-1", [event(3), event(1)]);
    store.merge("run-1", [event(2), event(3, "result")]);

    const kept = store.eventsByRun["run-1"] ?? [];
    expect(kept.map((item) => item.seq)).toEqual([1, 2, 3]);
    expect(kept[2]?.kind).toBe("result");
  });
});
