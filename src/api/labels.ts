// Label endpoints and their request/response shapes.

import { apiFetch } from "./client";
import { labelListSchema, labelSchema, type Label, type LabelList } from "./schemas";

/** Body accepted by `POST /api/labels`. */
export interface CreateLabelInput {
  name: string;
  color: string;
}

/** Body accepted by `PATCH /api/labels/{id}`; absent fields stay unchanged. */
export interface UpdateLabelInput {
  name?: string;
  color?: string;
}

/** Lists the current tenant's labels, ordered by name. */
export function listLabels(options: { signal?: AbortSignal } = {}): Promise<LabelList> {
  return apiFetch("/api/labels", {
    schema: labelListSchema,
    recover: (raw) => {
      const items = Array.isArray((raw as { items?: unknown })?.items)
        ? ((raw as { items: Label[] }).items ?? [])
        : [];
      return { items, total: items.length };
    },
    signal: options.signal,
  });
}

/** Creates a label; the name must be unique inside the tenant. */
export function createLabel(input: CreateLabelInput): Promise<Label> {
  return apiFetch("/api/labels", {
    method: "POST",
    body: input,
    schema: labelSchema,
  });
}

/** Renames or recolors a label. */
export function updateLabel(id: string, input: UpdateLabelInput): Promise<Label> {
  return apiFetch(`/api/labels/${encodeURIComponent(id)}`, {
    method: "PATCH",
    body: input,
    schema: labelSchema,
  });
}

/** Deletes a label; every task association is removed with it. */
export function deleteLabel(id: string): Promise<Label> {
  return apiFetch(`/api/labels/${encodeURIComponent(id)}`, {
    method: "DELETE",
    schema: labelSchema,
  });
}
