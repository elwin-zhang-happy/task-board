// Comment endpoints and their request/response shapes.

import { apiFetch } from "./client";
import {
  commentListSchema,
  commentSchema,
  type Comment,
  type CommentList,
} from "./schemas";

/** Body accepted by `POST /api/issues/{id}/comments`. */
export interface CreateCommentInput {
  body: string;
  /** Top-level comment to reply to; replies cannot nest further. */
  parent_id?: string | null;
}

/** Body accepted by `PATCH /api/comments/{id}`. */
export interface UpdateCommentInput {
  body: string;
}

/** Lists every comment of an issue, oldest first. */
export function listComments(
  issueId: string,
  options: { signal?: AbortSignal } = {},
): Promise<CommentList> {
  return apiFetch(`/api/issues/${encodeURIComponent(issueId)}/comments`, {
    schema: commentListSchema,
    recover: (raw) => {
      const items = Array.isArray((raw as { items?: unknown })?.items)
        ? ((raw as { items: Comment[] }).items ?? [])
        : [];
      return { items, total: items.length };
    },
    signal: options.signal,
  });
}

/** Adds a comment or a one-level reply. */
export function createComment(
  issueId: string,
  input: CreateCommentInput,
): Promise<Comment> {
  return apiFetch(`/api/issues/${encodeURIComponent(issueId)}/comments`, {
    method: "POST",
    body: input,
    schema: commentSchema,
  });
}

/** Replaces a comment body. */
export function updateComment(
  id: string,
  input: UpdateCommentInput,
): Promise<Comment> {
  return apiFetch(`/api/comments/${encodeURIComponent(id)}`, {
    method: "PATCH",
    body: input,
    schema: commentSchema,
  });
}

/** Deletes a comment; its direct replies are removed with it. */
export function deleteComment(id: string): Promise<Comment> {
  return apiFetch(`/api/comments/${encodeURIComponent(id)}`, {
    method: "DELETE",
    schema: commentSchema,
  });
}
