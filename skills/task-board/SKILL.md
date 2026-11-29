---
name: task-board
description: Read and change tasks in the local Task Board app over its HTTP API — list, search, create, edit, move, and archive issues; manage labels, subtasks, comments, and agent runs. Use when the user asks about their board, backlog, or tasks, wants an issue filed or updated, or wants a run triggered or inspected.
---

# Task Board

Task Board is a local-first kanban desktop app (Tauri 2 + Axum + SQLite). Every
business operation is a JSON-over-HTTP call against a loopback server, so any
local agent can drive it without touching the GUI.

All commands below use `scripts/tb`, a thin curl wrapper that resolves the
address and credentials once. Drop to plain `curl` only when you need
something `tb` hides.

For card-workflow requests — file a feature card, read a card's requirements,
move it to 进行中 / 待验收 / 已完成 — prefer the `task-board-cards` skill. It
enforces complete acceptance criteria and deliberately offers no archive
command: a human archives cards.

## Connect

`tb` resolves each value in this order:

| Value | Source | Default |
| --- | --- | --- |
| base URL | `TASK_BOARD_API_URL`, then `TASK_BOARD_PORT`, then probe `17820–17839` | `http://127.0.0.1:17820` |
| token | `TASK_BOARD_API_TOKEN`, then `TASK_BOARD_TOKEN_FILE`, then `./api-token` (also repo root) | — |
| tenant | `TASK_BOARD_TENANT_ID` | `00000000-0000-0000-0000-000000000001` |

Check connectivity before doing anything else:

```sh
bash scripts/tb health     # {"status":"ok"} — public, no token needed
bash scripts/tb GET meta   # tenant, status keys, priorities
```

If `tb` reports no token:

- **Standalone server** (the agent-facing setup). `cargo run -p task-board-backend
  --bin server -- --port 17820` writes an `api-token` file next to its SQLite
  database (the repo root by default), which `tb` picks up automatically.
- **Desktop app.** Its token is generated in-process and handed only to the
  WebView through the `api_config` IPC command; other processes cannot read it.
  Either run the standalone server, or point it at the app's database
  (`~/Library/Application Support/com.taskboard.app/task-board.db` on macOS).
  Caveat: the desktop window does not receive SSE updates produced by the
  other process, so reload it to see changes.

Read the token from the environment or file — never print it in output.
`tb config` shows it redacted.

## Use it

Generic call: `tb <METHOD> <path> [body]`. The path may be `/api/issues` or the
shorthand `issues`; the body is a JSON string, `@file`, or `-` for stdin. `tb`
prints the response body on stdout and exits non-zero for HTTP >= 400.

```sh
bash scripts/tb GET  "issues?status=todo&priority=urgent"
bash scripts/tb POST issues '{"title":"Fix login redirect","priority":"high"}'
bash scripts/tb PATCH "issues/$ID" '{"description":"Repro steps ..."}'
```

Common flows:

```sh
# What is on the board?
bash scripts/tb GET "issues?status=backlog,todo&sort=priority&order=desc"
bash scripts/tb GET "search?q=redirect&limit=10"

# File a task; read the new id from .id in the response
bash scripts/tb POST issues '{"title":"...","description":"...","status":"todo"}'

# Edit fields — status is NOT editable here (see rule 1)
bash scripts/tb PATCH "issues/$ID" '{"priority":"high","due_date":"2026-12-05"}'

# Change status / reorder: pass the two neighbouring cards
bash scripts/tb POST "issues/$ID/move" \
  '{"status":"in_progress","before_id":null,"after_id":"<first-card-id>"}'

# Record progress and close out
bash scripts/tb POST "issues/$ID/comments" '{"body":"Done in commit abc123"}'
bash scripts/tb DELETE "issues/$ID"        # archive, idempotent
```

## Rules that bite

1. **Status changes only through move.** `PATCH /api/issues/{id}` rejects any
   `status` field, including `null`. Use `POST /api/issues/{id}/move`.
2. **Move anchors are the neighbours, not the card itself.** `before_id` is the
   card that will sit immediately *above* the moved card; `after_id` the card
   *below* it. They must be adjacent in the target column. An empty column
   takes both as `null`; top of a column is `before_id: null` plus the first
   card as `after_id`; bottom is the last card as `before_id` plus
   `after_id: null`. Fetch the column first: `GET issues?status=<key>`.
   Non-adjacent anchors, or anchors outside the target column, are
   `409 position_conflict`; an unknown anchor id is `404 not_found`.
3. **Stale writes are rejected.** `PATCH` and `/move` accept
   `expected_revision` (`409 revision_conflict` on mismatch); `/move` also
   accepts `expected_status`. Omit them for last-write-wins.
4. **Explicit `null` clears; omission leaves unchanged.** Nullable fields:
   `due_date`, `label_ids` (`null` or `[]` clears), `parent_id` (`null`
   detaches). `null` for a non-nullable field is `422 ... not_nullable`.
5. **Archive, don't delete.** `DELETE /api/issues/{id}` sets `archived_at`.
   Archived issues are hidden unless `include_archived=true`, and cannot be
   moved or run.
6. **List filters combine per key.** `status`, `priority`, and `label_id` are
   comma-separated and OR within a key, AND across keys. `limit` defaults to
   2000 (max 2000). `q` on the list endpoint is a case-insensitive substring
   search; `GET /api/search` is FTS5 with ranked `<mark>` snippets.
7. **Batch** applies one patch to at most 200 ids in one transaction and
   returns a per-item outcome (`updated`, `unchanged`, `skipped` + `code`).
8. **Comments nest one level.** A `parent_id` must name a top-level comment of
   the same issue; deeper nesting is `422 nested`.
9. **Subtasks are ordinary issues with `parent_id`.** `GET
   issues/{id}/children` lists direct active children. Progress is derived, not
   stored.

## Errors

Every non-2xx response has the same envelope:

```json
{"error":{"code":"validation_failed","message":"Validation failed","fields":{"title":"required"},"request_id":"01a2..."}}
```

| Status | `code` | Meaning |
| --- | --- | --- |
| 400 | `bad_request`, `tenant_required`, `tenant_not_found` | malformed JSON/query; missing or unknown tenant header |
| 401 | `unauthorized` | missing or wrong bearer token |
| 404 | `not_found` | unknown id, or an id from another tenant |
| 409 | `revision_conflict`, `position_conflict` | stale guard / non-adjacent anchors — refetch and retry |
| 409 | `agent_disabled`, `agent_cli_unavailable`, `run_already_active`, `issue_archived` | run preconditions |
| 422 | `validation_failed` | `fields` maps field name to a code |
| 500 | `internal` | include the `request_id` when reporting |

Quote the `request_id` in bug reports; it matches the server log line.

## Agent runs (optional, costs money)

Runs execute a configured CLI agent against an issue in an isolated git
worktree. Triggering one requires a configured agent (see `agents`).

```sh
bash scripts/tb GET agents
bash scripts/tb POST "issues/$ID/run" '{"agent_id":"<agent-id>"}'   # 202
bash scripts/tb GET "runs?issue_id=$ID"
bash scripts/tb GET "runs/$RUN_ID/events?after_seq=0"
bash scripts/tb POST "runs/$RUN_ID/cancel"
```

Live updates: `bash scripts/tb stream` follows `/api/events/stream` (events:
`snapshot`, `run.log`, `run.updated`, `issue.updated`, `resync`). The browser
`EventSource` cannot send a bearer token, so stream over `fetch` or curl.

Full endpoint and field reference: [reference.md](reference.md).
