// System metadata and health endpoints.

import { z } from "zod";

import { apiFetch } from "./client";
import { metaResponseSchema, type MetaResponse } from "./schemas";

/** Response body of `GET /api/health`. */
export const healthSchema = z.object({ status: z.string() });

/** Result of the health probe. */
export type Health = z.infer<typeof healthSchema>;

/**
 * Loads the tenant, workflow statuses, and accepted priorities.
 *
 * A response that fails validation degrades to an empty status list rather than
 * throwing, so the board can still render the error banner instead of a blank
 * page. A failed request (backend down) still rejects, which is what the banner
 * reacts to.
 */
export function getMeta(options: { signal?: AbortSignal } = {}): Promise<MetaResponse> {
  return apiFetch("/api/meta", {
    schema: metaResponseSchema,
    recover: () => ({ tenant: { id: "", name: "" }, statuses: [], priorities: [] }),
    signal: options.signal,
  });
}

/** Probes the local API; used to decide when to show the error banner. */
export function getHealth(options: { signal?: AbortSignal } = {}): Promise<Health> {
  return apiFetch("/api/health", {
    schema: healthSchema,
    recover: () => ({ status: "unknown" }),
    signal: options.signal,
  });
}
