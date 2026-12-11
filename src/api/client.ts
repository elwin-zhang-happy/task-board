//! The single HTTP entry point for business calls.
//!
//! `invoke` is only allowed in `src/platform/tauri.ts`; everything else talks to
//! the local backend through `apiFetch`, which injects credentials, parses error
//! bodies, and validates successful responses with the zod schemas.

import type { z } from "zod";

import { resolveApiConfig } from "./config";
import { toApiError } from "./errors";
import { newRequestId } from "./requestId";

/** Options accepted by `apiFetch`. */
export interface ApiRequestOptions<T> {
  /** HTTP method; defaults to `GET`. */
  method?: "GET" | "POST" | "PUT" | "PATCH" | "DELETE";
  /** JSON body; serialized and sent with `Content-Type: application/json`. */
  body?: unknown;
  /** Schema used to validate the successful response. */
  schema: z.ZodType<T>;
  /** Best-effort value used when the response does not match the schema. */
  recover?: (raw: unknown) => T;
  /** Abort signal, typically the query's `signal`. */
  signal?: AbortSignal;
}

/**
 * Calls the local API and returns a validated response body.
 *
 * Headers added to every request: `Authorization`, `X-Tenant-ID`, and
 * `X-Request-Id`. Non-2xx responses throw an `ApiError` carrying the backend's
 * machine-readable code, field errors, and request id. A 2xx response that
 * fails schema validation is logged and degraded through `recover`, never
 * turned into a thrown error: a shape mismatch should not blank the board.
 */
export async function apiFetch<T>(
  path: string,
  options: ApiRequestOptions<T>,
): Promise<T> {
  const config = await resolveApiConfig();
  const requestId = newRequestId();

  const headers: Record<string, string> = {
    Authorization: `Bearer ${config.token}`,
    "X-Tenant-ID": config.tenantId,
    "X-Request-Id": requestId,
    Accept: "application/json",
  };

  let body: string | undefined;
  if (options.body !== undefined) {
    headers["Content-Type"] = "application/json";
    body = JSON.stringify(options.body);
  }

  const response = await fetch(`${config.baseUrl}${path}`, {
    method: options.method ?? "GET",
    headers,
    body,
    signal: options.signal,
  });

  if (!response.ok) {
    throw await toApiError(response, requestId);
  }

  const raw: unknown = await response.json();
  const parsed = options.schema.safeParse(raw);

  if (!parsed.success) {
    console.warn(
      `[api] ${options.method ?? "GET"} ${path} 响应不符合 schema，已降级处理`,
      parsed.error.issues,
    );
    if (options.recover) {
      return options.recover(raw);
    }
    return raw as T;
  }

  return parsed.data;
}
