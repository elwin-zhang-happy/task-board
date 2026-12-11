// Local sync settings, status, conflicts, and capture endpoints.
//
// The full device key is write-only: responses only carry `key_prefix`.

import { apiFetch } from "./client";
import {
  dismissSyncConflictSchema,
  syncConflictListSchema,
  syncRunResultSchema,
  syncSettingsSchema,
  syncStatusSchema,
  type SyncConflictList,
  type SyncRunResult,
  type SyncSettings,
  type SyncStatus,
} from "./schemas";

/** Body accepted by `PUT /api/sync/settings`. */
export interface UpdateSyncSettingsInput {
  enabled?: boolean;
  server_url?: string;
  device_name?: string;
  key?: string;
  /** Confirms a URL/identity switch that discards a non-empty outbox. */
  force?: boolean;
}

/** Temporary credentials accepted by `POST /api/sync/test` (M5). */
export interface TestSyncInput {
  server_url?: string;
  key?: string;
}

/** Reads the local sync configuration with the key masked. */
export function getSyncSettings(
  options: { signal?: AbortSignal } = {},
): Promise<SyncSettings> {
  return apiFetch("/api/sync/settings", {
    schema: syncSettingsSchema,
    signal: options.signal,
  });
}

/** Saves sync settings. Changing the URL requires a new key. */
export function updateSyncSettings(
  input: UpdateSyncSettingsInput,
): Promise<SyncSettings> {
  return apiFetch("/api/sync/settings", {
    method: "PUT",
    body: input,
    schema: syncSettingsSchema,
  });
}

/**
 * Stops synchronization and removes the stored key and settings files.
 * A non-empty outbox requires `force` after the user confirms the loss.
 */
export function deleteSyncSettings(force = false): Promise<SyncSettings> {
  return apiFetch(`/api/sync/settings${force ? "?force=true" : ""}`, {
    method: "DELETE",
    schema: syncSettingsSchema,
  });
}

/** Reads runtime state, outbox/dirty counts, and the last error. */
export function getSyncStatus(
  options: { signal?: AbortSignal } = {},
): Promise<SyncStatus> {
  return apiFetch("/api/sync/status", {
    schema: syncStatusSchema,
    signal: options.signal,
  });
}

/** Lists recent local conflicts. */
export function listSyncConflicts(
  options: { signal?: AbortSignal } = {},
): Promise<SyncConflictList> {
  return apiFetch("/api/sync/conflicts", {
    schema: syncConflictListSchema,
    signal: options.signal,
  });
}

/** Deletes one conflict record; an unknown id returns 404. */
export function dismissSyncConflict(id: string): Promise<{ dismissed: boolean }> {
  return apiFetch(`/api/sync/conflicts/${encodeURIComponent(id)}/dismiss`, {
    method: "POST",
    schema: dismissSyncConflictSchema,
  });
}

/** Tests server credentials. Returns `not_wired` until M5. */
export function testSync(input: TestSyncInput = {}): Promise<SyncRunResult> {
  return apiFetch("/api/sync/test", {
    method: "POST",
    body: input,
    schema: syncRunResultSchema,
  });
}

/** Captures local dirty rows into the outbox. */
export function runSync(): Promise<SyncRunResult> {
  return apiFetch("/api/sync/run", {
    method: "POST",
    schema: syncRunResultSchema,
  });
}

/** Uploads existing local data to an empty server. Returns `not_wired` in M4. */
export function bootstrapSync(): Promise<SyncRunResult> {
  return apiFetch("/api/sync/bootstrap", {
    method: "POST",
    schema: syncRunResultSchema,
  });
}

/** Restores from a server snapshot. Returns `not_wired` in M4. */
export function restoreSync(): Promise<SyncRunResult> {
  return apiFetch("/api/sync/restore", {
    method: "POST",
    schema: syncRunResultSchema,
  });
}
