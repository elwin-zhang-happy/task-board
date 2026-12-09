# Lighthouse Task Board HTTP API reference

> This file is field-level reference material for reading and troubleshooting. Agents
> call the board through the MCP tools or `scripts/tb`; do not use the HTTP
> conventions below to send requests with curl, fetch, or another HTTP client.

Base URL: `http://127.0.0.1:<port>` — the desktop app binds the first free port
in `17820–17839`; the standalone server defaults to `17820`.

## Conventions

Every request except `GET /api/health` needs:

```
Authorization: Bearer <api-token>
X-Tenant-ID: <tenant-uuid>          # local installs: 00000000-0000-0000-0000-000000000001
Accept: application/json
```

JSON bodies use `Content-Type: application/json` and are capped at 1 MiB.
`X-Request-Id` is optional (must be a UUID); it is echoed on the response and in
error bodies. Every id is a UUID string. Every timestamp is RFC 3339 UTC.
Response bodies are plain JSON objects; there is no envelope on success.

## Enums

| Kind | Values |
| --- | --- |
| Issue status keys | `backlog`, `todo`, `in_progress`, `in_review`, `done`, `blocked`, `cancelled` |
| Status categories | `unstarted`, `started`, `done`, `closed` (`done` and `closed` count as completed) |
| Priorities | `urgent`, `high`, `medium`, `low`, `none` |
| Run statuses | `queued`, `running`, `succeeded`, `failed`, `cancelled` |
| Comment authors | `user`, `agent`, `system` |
| Activity kinds | `created`, `updated`, `moved`, `archived` |

Fetch the live status list (key, name, color, category, position) from
`GET /api/meta` rather than hard-coding it — the list is fixed today but
readable at runtime.

## Health and metadata

### `GET /api/health`

Public. No token or tenant header.

```json
{"status":"ok"}
```

### `GET /api/meta`

```json
{
  "tenant": {"id": "00000000-...-0001", "name": "Local"},
  "statuses": [
    {"key":"backlog","name":"待办池","color":"#94a3b8","category":"unstarted","position":1,"is_system":true}
  ],
  "priorities": ["urgent","high","medium","low","none"]
}
```

## Issues

Issue object:

```json
{
  "id": "019b...",
  "tenant_id": "00000000-...-0001",
  "number": 42,
  "title": "Fix login redirect",
  "description": "",
  "status": "todo",
  "priority": "high",
  "due_date": "2026-12-05",
  "position": 1024.0,
  "parent_id": null,
  "parent": null,
  "project_id": "default-00000000-0000-0000-0000-000000000001",
  "project": {"id": "default-...", "name": "默认项目", "color": "#64748b"},
  "subtask_progress": {"total": 0, "completed": 0},
  "revision": 3,
  "labels": [{"id": "...", "name": "bug", "color": "#ef4444"}],
  "archived_at": null,
  "created_at": "2026-11-29T01:02:03Z",
  "updated_at": "2026-11-29T01:02:03Z"
}
```

`parent` is `{id, number, title, archived_at}` when nested. `project` is always
present: every issue belongs to exactly one project. `revision` increments on
every write — the optimistic-concurrency guard.

### `GET /api/issues`

Query parameters:

| Name | Type | Notes |
| --- | --- | --- |
| `include_archived` | bool | default `false` |
| `status` | csv | any of the listed statuses matches |
| `priority` | csv | any of the listed priorities matches |
| `label_id` | csv | UUIDs; issues carrying any listed label match |
| `project_id` | csv | project ids; issues in any listed project match |
| `q` | string | case-insensitive substring over title + description, ≤200 chars |
| `sort` | enum | `board` (default), `number`, `title`, `status`, `priority`, `due_date`, `created_at`, `updated_at` |
| `order` | enum | `asc` (default), `desc` |
| `limit` | int | default 2000, capped at 2000 |
| `offset` | int | default 0 |

Response: `{"items": [Issue], "total": <n>}` where `total` ignores pagination.

Unknown status → `422 {"fields":{"status":"unknown"}}`.

### `POST /api/issues`

```json
{
  "title": "required, trimmed, ≤200 chars",
  "description": "≤20,000 chars",
  "status": "backlog (default)",
  "priority": "none (default)",
  "due_date": "YYYY-MM-DD or null",
  "label_ids": ["..."],
  "parent_id": "uuid or null",
  "project_id": "project id; omitted uses the tenant's default project"
}
```

`201 Created` with the Issue. New issues go to the bottom of their column.
`parent_id` must exist, be top-level-neutral (no cycles), and is validated.
`project_id` must name a project of the tenant.

### `GET /api/issues/{id}`

Returns the Issue, including archived ones. `404 not_found` otherwise.

### `PATCH /api/issues/{id}`

Partial update; absent fields stay unchanged.

| Field | Nullable | Notes |
| --- | --- | --- |
| `title` | no | trimmed, 1–200 chars |
| `description` | no | ≤20,000 chars |
| `priority` | no | enum |
| `due_date` | yes | `YYYY-MM-DD`; `null` clears |
| `label_ids` | yes | full replacement set; `null` or `[]` clears |
| `parent_id` | yes | `null` detaches to top level |
| `project_id` | no | project id; `null` → `required`, unknown → `unknown` |
| `status` | — | **rejected whenever present** (use `/move`); `422 {"status":"not_allowed"}` |
| `expected_revision` | — | `409 revision_conflict` on mismatch |

`null` on a non-nullable field → `422 {"fields":{"<field>":"not_nullable"}}`.
Archived issues cannot be updated (`404 not_found`).

### `DELETE /api/issues/{id}`

Archives the issue, records `archived` activity, returns the archived Issue.
Archiving twice returns it unchanged.

### `POST /api/issues/{id}/move`

```json
{
  "status": "in_progress",
  "before_id": "<card above the slot, or null>",
  "after_id": "<card below the slot, or null>",
  "expected_revision": 3,
  "expected_status": "todo"
}
```

The server computes `position`; the client only names the neighbours. `before_id`
and `after_id` must be adjacent cards of the target column, and neither may be
the moved issue. Empty column: both `null`. Top: `before_id: null`,
`after_id: <first card>`. Bottom: `before_id: <last card>`, `after_id: null`.

Response:

```json
{
  "issue": { ... "status": "in_progress", "position": 2048.0 ... },
  "sibling_updates": [{"id": "...", "position": 1536.0}]
}
```

`sibling_updates` lists cards renumbered by a column rebalance; empty when none.
A request whose outcome already holds is a no-op. Stale guards →
`409 revision_conflict`; non-adjacent anchors or anchors outside the target
column → `409 position_conflict`; an anchor id that does not exist →
`404 not_found`; naming the moved issue as its own anchor → `422 self`; the
same card as both anchors → `422 duplicate`.

### `GET /api/issues/{id}/children`

Direct, non-archived subtasks ordered like the board:
`{"items": [Issue], "total": <n>}`. The parent may itself be archived.

### `POST /api/issues/batch`

```json
{
  "issue_ids": ["..."],
  "patch": {
    "status": "done",
    "priority": "low",
    "label_ids": ["..."],
    "archive": false
  }
}
```

At most 200 de-duplicated ids. `archive: true` cannot be combined with the other
fields. Each item is its own savepoint, so one rejection does not roll back the
rest.

```json
{
  "updated": 1,
  "unchanged": 0,
  "skipped": 1,
  "results": [
    {"issue_id": "...", "outcome": "updated", "issue": { }},
    {"issue_id": "...", "outcome": "skipped", "code": "not_found"}
  ]
}
```

Skip codes: `not_found`, `revision_conflict`, `position_conflict`,
`<code>_<field>` (for example `unknown_status`), `internal`, `failed`.

## Labels

Label object: `{id, tenant_id, name, color, created_at}`. Names are unique per
tenant and ≤40 chars; colors are `#RRGGBB`.

| Method | Path | Body | Result |
| --- | --- | --- | --- |
| GET | `/api/labels` | — | `{items, total}`, ordered by name |
| POST | `/api/labels` | `{name, color}` | `201` Label; duplicate name → `422 {"name":"duplicate"}` |
| PATCH | `/api/labels/{id}` | `{name?, color?}` | Label; `null` → `not_nullable` |
| DELETE | `/api/labels/{id}` | — | the deleted Label; issue associations cascade |

## Projects

Project object: `{id, tenant_id, name, color, is_default, created_at}`. Names
are unique per tenant and 1–60 chars; colors are `#RRGGBB` (a palette color is
assigned when omitted). Every issue belongs to exactly one project. The
tenant's default project (`is_default: true`) receives issues created without
`project_id` and cannot be deleted; a tenant always has exactly one.

| Method | Path | Body | Result |
| --- | --- | --- | --- |
| GET | `/api/projects` | — | `{items, total}`, default first |
| GET | `/api/projects/{id}` | — | Project; `404` otherwise |
| POST | `/api/projects` | `{name, color?}` | `201` Project; first project of a tenant becomes default |
| PATCH | `/api/projects/{id}` | `{name?, color?}` | Project; `null` → `not_nullable`, duplicate name → `422 {"name":"duplicate"}` |
| DELETE | `/api/projects/{id}` | — | the deleted Project; `409 project_default` for the default, `409 project_in_use` while any issue (archived included) references it |

## Comments

Comment object:

```json
{
  "id": "...", "tenant_id": "...", "issue_id": "...", "parent_id": null,
  "author_type": "user", "author_name": null,
  "body": "text", "created_at": "...", "updated_at": "..."
}
```

| Method | Path | Body | Notes |
| --- | --- | --- | --- |
| GET | `/api/issues/{id}/comments` | — | `{items, total}`, oldest first |
| POST | `/api/issues/{id}/comments` | `{body, parent_id?}` | `201`; body 1–20,000 chars |
| PATCH | `/api/comments/{id}` | `{body}` | replaces the body; `null` rejected |
| DELETE | `/api/comments/{id}` | — | deletes the comment and its replies |

API-created comments are stored as `author_type: "user"`. A `parent_id` must
name a top-level comment of the same issue: wrong issue or unknown →
`422 {"parent_id":"unknown"}`, reply-to-reply → `422 {"parent_id":"nested"}`.

## Activity

### `GET /api/issues/{id}/activity`

```json
{"items": [{"id":"...","tenant_id":"...","issue_id":"...","kind":"updated",
            "payload":{"changes":[{"field":"priority","from":"low","to":"high"}]},
            "created_at":"..."}], "total": 1}
```

`payload` shape depends on `kind`:

- `created` — `{"status": "...", "priority": "..."}` (the starting column and priority)
- `updated` — `{"changes": [{"field": "title", "from": "...", "to": "..."}]}`;
  `from`/`to` are omitted for noisy fields such as description and labels
- `moved` — `{"from": "<status>", "to": "<status>"}`
- `archived` — `{}`

## Search

### `GET /api/search?q=<terms>&limit=<1-100>`

`q` is required (`422 {"q":"required"}`). FTS5 over title + description of
non-archived issues; `limit` defaults to 20 and is clamped to 100.

```json
{"items": [{"issue": { }, "snippet": "Fix <mark>login</mark> redirect"}]}
```

The snippet is HTML-escaped with `<mark>` around matches — render it as HTML,
do not escape it again.

## Agents

Agent object:

```json
{
  "id": "...", "tenant_id": "...", "name": "Claude",
  "runtime": "claude-code", "model": null,
  "repo_path": "/absolute/git/worktree",
  "permission_mode": "acceptEdits",
  "max_turns": null, "timeout_secs": 1800, "concurrency": 1,
  "max_budget_usd": null, "cli_path": "/usr/local/bin/claude",
  "enabled": true, "created_at": "...", "updated_at": "..."
}
```

| Method | Path | Body | Notes |
| --- | --- | --- | --- |
| GET | `/api/agents` | — | `{items, total}`, ordered by name |
| POST | `/api/agents` | `{name, repo_path, runtime?, model?, permission_mode?, max_turns?, timeout_secs?, concurrency?, max_budget_usd?, cli_path?, enabled?}` | `201`; `repo_path` must exist and be a git working tree |
| PATCH | `/api/agents/{id}` | same fields | absent = unchanged; `null` clears `model`, `max_turns`, `max_budget_usd`, `cli_path` only |
| DELETE | `/api/agents/{id}` | — | `409 agent_has_active_runs` / `409 agent_has_runs` (disable instead) |
| POST | `/api/agents/{id}/probe` | none | resolves + `--version` checks the CLI |
| POST | `/api/agents/{id}/test` | none | one minimal model call; **incurs cost** |

Rules: `runtime` accepts only `claude-code`; `permission_mode` is `plan`,
`acceptEdits` (default), or `dontAsk`; name ≤80 chars; model ≤100 chars;
`max_turns` 1–1000; `timeout_secs` 1–86400 (default 1800); `concurrency` 1–4
(default 1); `max_budget_usd` >0 and ≤10,000.

Probe result: `{installed, path, version, error}` where `error` is one of
`not_found`, `spawn_failed`, `exit_status`, `timeout`. Probe never infers login
state.

Test result: `{ok, output, cost_usd, duration_ms, error}` where `error` is one
of `cli_not_found`, `repo_unavailable`, `spawn_failed`, `timeout`,
`exit_status`, `invalid_output`.

## Runs

Run object:

```json
{
  "id": "...", "tenant_id": "...", "issue_id": "...", "parent_run_id": null,
  "agent_id": "...",
  "status": "queued",
  "prompt": "immutable issue snapshot used as the run prompt",
  "previous_status": "todo",
  "issue_revision": 3,
  "session_id": null, "worktree_path": null, "branch": null,
  "exit_code": null, "error_code": null, "error_message": null,
  "cost_usd": null, "cancel_requested_at": null,
  "started_at": null, "ended_at": null,
  "created_at": "...", "updated_at": "..."
}
```

| Method | Path | Body / query | Notes |
| --- | --- | --- | --- |
| POST | `/api/issues/{id}/run` | `{agent_id}` | `202` with the queued Run |
| POST | `/api/runs/{id}/follow-up` | `{message}` | `202`; resumes the parent run's session in the same worktree |
| GET | `/api/runs` | `?issue_id=&status=csv` | `{items, total}`, newest first |
| GET | `/api/runs/{id}` | — | one Run |
| POST | `/api/runs/{id}/cancel` | — | terminal runs return unchanged; queued runs cancel immediately |
| GET | `/api/runs/{id}/events` | `?after_seq=<n>` | `{items, total}`; newest 2,000 events after the sequence, ascending |

Trigger preconditions (`409`): `issue_archived`, `agent_disabled`,
`agent_cli_unavailable`, `run_already_active`. An issue has at most one
`queued`/`running` run.

`parent_run_id` is `null` for a fresh run. A follow-up run copies the parent's
`agent_id`, `session_id`, `worktree_path`, and `branch`; its `prompt` is the
trimmed message (1–20,000 characters).

Follow-up rules: the parent run must be `succeeded`, `failed`, or `cancelled`
and must have a session; the issue must be active and have no queued/running
run. Errors (`409`): `parent_run_not_terminal`, `parent_run_missing_session`,
`issue_archived`, `run_already_active`, `agent_disabled`,
`agent_cli_unavailable`; an unknown or cross-tenant run → `404`. A malformed
body → `400 bad_request`; an empty or oversized `message` → `422
validation_failed`. Runtime failures recorded on the run: `resume_unavailable`
(the worktree cannot be restored) and `resume_mismatch` (the CLI reported a
different session id; the run fails instead of silently switching sessions).

This endpoint needs no dedicated MCP tool or `tb` subcommand: call it through
the generic `api` tool (`api POST runs/<id>/follow-up`) or `tb POST`. There is
no way to speak into a run that is still queued or running.

Issue status side effects: when a queued run starts it moves the issue to
`in_progress`. When the run finishes, a success moves it to `in_review`, a
failure to `blocked`, and a cancellation restores `previous_status` (unless the
issue was already `in_progress`). These transitions only apply while the issue
is still `in_progress` and not archived; otherwise the run leaves the status
alone and writes an explanatory comment.

Run event record:

```json
{"run_id": "...", "seq": 1, "kind": "assistant", "payload": { }, "created_at": "..."}
```

Event kinds: `init`, `assistant`, `tool_result`, `delta`, `result`, `stderr`,
`raw`, `warning`. Payloads are already redacted. Each run keeps at most 50,000
events; past that cap low-value events are dropped and one `warning` event is
emitted (`result` and `warning` are always kept).

Replay is bounded: `GET /api/runs/{id}/events` returns at most the newest 2,000
events after `after_seq`. For a long run, poll with `after_seq=<last seq>`
rather than expecting the whole history in one response, or subscribe to the
stream below.

If the app or server exits while a run is still active, that run is finalized as
`failed` with `error_code: "interrupted"`; its issue moves to `blocked` when it
is still `in_progress` and not archived.

## Server-sent events

### `GET /api/events/stream`

`Accept: text/event-stream`. Sends one `snapshot` event first, then live
events for the authenticated tenant; a heartbeat comment every 15 s.

```text
event: snapshot
data: {"issues": [Issue], "runs": [active Run]}

event: issue.updated
data: {"issue": Issue}

event: run.updated
data: {"run": Run}

event: run.log
data: {"run_id":"...","seq":7,"kind":"assistant","payload":{...},"created_at":"..."}

event: resync
data: {"skipped": 12}
```

`resync` means the client fell behind and should refetch state; then continue
reading. `EventSource` cannot attach the bearer token, so agents must use
`scripts/tb stream`; do not call the endpoint with `fetch`/curl.
