import { defineStore } from "pinia";

import type { RunEvent } from "../../api/schemas";

/** Events kept per run; the timeline renders at most this many. */
export const MAX_RUN_EVENTS = 2_000;

/**
 * Runs whose events are kept in memory.
 *
 * Live events arrive for every run in the tenant. Only the runs a user opened
 * are worth keeping, and old ones are evicted so a long session cannot grow
 * without bound.
 */
export const MAX_TRACKED_RUNS = 20;

/**
 * Live run events keyed by run id.
 *
 * This is event-driven UI state rather than a Vue Query resource: events arrive
 * one at a time over SSE, so a store keeps merging them cheap while the
 * timeline stays mounted. Historical rows still come from the replay endpoint.
 */
export const useRunStore = defineStore("runs", {
  state: () => ({
    /** Events per run, ordered by `seq` and capped at `MAX_RUN_EVENTS`. */
    eventsByRun: {} as Record<string, RunEvent[]>,
    /** Runs whose history has been requested, oldest first. */
    trackedRunIds: [] as string[],
  }),
  getters: {
    /** Runs whose event history has been requested at least once. */
    loadedRunIds(state): string[] {
      return state.trackedRunIds;
    },
  },
  actions: {
    /**
     * Starts keeping events for one run.
     *
     * Called before the replay request so live events that race the response
     * are not dropped. Evicts the oldest tracked run when the cap is reached.
     */
    track(runId: string) {
      if (this.trackedRunIds.includes(runId)) {
        return;
      }
      this.trackedRunIds.push(runId);
      this.eventsByRun[runId] = this.eventsByRun[runId] ?? [];
      while (this.trackedRunIds.length > MAX_TRACKED_RUNS) {
        const evicted = this.trackedRunIds.shift();
        if (evicted) {
          delete this.eventsByRun[evicted];
        }
      }
    },
    /** Merges replayed rows into one run, dropping duplicate sequence numbers. */
    merge(runId: string, events: readonly RunEvent[]) {
      this.track(runId);
      const merged = mergeEvents(this.eventsByRun[runId] ?? [], events);
      this.eventsByRun[runId] = merged.slice(-MAX_RUN_EVENTS);
    },
    /**
     * Appends one live event, ignoring runs the user has not opened and rows
     * the replay already delivered.
     *
     * Dropping untracked events matters for two reasons: it keeps memory
     * proportional to what is on screen, and it keeps `lastSeq` meaningful, so
     * the first replay always starts from the beginning instead of skipping
     * events that arrived before the panel opened.
     */
    append(event: RunEvent) {
      if (!this.trackedRunIds.includes(event.run_id)) {
        return;
      }
      const current = this.eventsByRun[event.run_id] ?? [];
      const last = current[current.length - 1];
      // The stream preserves order per run and replay merges the rest, so a
      // sequence at or below the last one is a duplicate; no scan needed.
      if (last && event.seq <= last.seq) {
        return;
      }
      this.eventsByRun[event.run_id] = [...current, event].slice(-MAX_RUN_EVENTS);
    },
    /** Returns the last sequence delivered for a tracked run, or 0. */
    lastSeq(runId: string): number {
      const events = this.eventsByRun[runId];
      return events && events.length > 0 ? events[events.length - 1].seq : 0;
    },
  },
});

function mergeEvents(
  current: readonly RunEvent[],
  incoming: readonly RunEvent[],
): RunEvent[] {
  const bySeq = new Map<number, RunEvent>();
  for (const event of current) {
    bySeq.set(event.seq, event);
  }
  for (const event of incoming) {
    bySeq.set(event.seq, event);
  }
  return [...bySeq.values()].sort((left, right) => left.seq - right.seq);
}
