// Project endpoints and their request/response shapes.

import { apiFetch } from "./client";
import {
  projectListSchema,
  projectSchema,
  type Project,
  type ProjectList,
} from "./schemas";

/** Body accepted by `POST /api/projects`. */
export interface CreateProjectInput {
  name: string;
  /** Hex color; the backend assigns a palette color when omitted. */
  color?: string;
}

/** Body accepted by `PATCH /api/projects/{id}`; absent fields stay unchanged. */
export interface UpdateProjectInput {
  name?: string;
  color?: string;
}

/** Lists the current tenant's projects, default first. */
export function listProjects(options: { signal?: AbortSignal } = {}): Promise<ProjectList> {
  return apiFetch("/api/projects", {
    schema: projectListSchema,
    recover: (raw) => {
      const items = Array.isArray((raw as { items?: unknown })?.items)
        ? ((raw as { items: Project[] }).items ?? [])
        : [];
      return { items, total: items.length };
    },
    signal: options.signal,
  });
}

/** Creates a project; the name must be unique inside the tenant. */
export function createProject(input: CreateProjectInput): Promise<Project> {
  return apiFetch("/api/projects", {
    method: "POST",
    body: input,
    schema: projectSchema,
  });
}

/** Renames or recolors a project. */
export function updateProject(id: string, input: UpdateProjectInput): Promise<Project> {
  return apiFetch(`/api/projects/${encodeURIComponent(id)}`, {
    method: "PATCH",
    body: input,
    schema: projectSchema,
  });
}

/** Deletes an empty, non-default project. */
export function deleteProject(id: string): Promise<Project> {
  return apiFetch(`/api/projects/${encodeURIComponent(id)}`, {
    method: "DELETE",
    schema: projectSchema,
  });
}
