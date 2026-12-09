# Agent skills

Vendor-neutral skill packages shared by every coding agent working on this
repository (Claude Code, Codex, and any other CLI that understands the
`SKILL.md` format).

Each subdirectory is one self-contained package.

| Package | Purpose |
| --- | --- |
| `lighthouse-task-board/` | Lighthouse Task Board over its local HTTP API through the `tb` Rust CLI (built from `crates/tb`, no runtime dependency). It covers generic calls (issues, labels, subtasks, comments, search, activity, agent runs, SSE) and the guarded card workflow (complete acceptance criteria, 进行中 / 待验收 / 已完成 moves, evidence in comments, no archiving). There is no MCP adapter: the skill package and the CLI are the whole agent-facing entry. |

## Discovery

This directory is the single source of truth. The agent-specific paths are
relative symlinks to it, so every CLI sees one copy with no drift.

- **Claude Code** reads `.claude/skills/` → `../skills`.
- **Codex** reads `.agents/skills/` → `../skills`.
- **Other agents** are pointed here from the root `AGENTS.md`.

Do not add real files under `.claude/skills` or `.agents/skills`; edit packages
in this directory only.

## Adding a package

1. Create `skills/<name>/SKILL.md` with `name` and `description`
   frontmatter; put supporting files beside it and reference them with relative
   paths.
2. Keep it agent-neutral: no client-specific tool names in the instructions, and
   every step must be a shell command any agent can run.
3. Add a row to the table above.
