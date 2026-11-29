# Agent skills

Vendor-neutral skill packages shared by every coding agent working on this
repository (Claude Code, Codex, and any other CLI that understands the
`SKILL.md` format).

Each subdirectory is one self-contained package:

| Package | Purpose |
| --- | --- |
| `task-board-cards/` | Card workflow: file a card with complete acceptance criteria, move it through 进行中 / 待验收 / 已完成, record evidence in comments. Ships `scripts/tbcard` (Python 3 stdlib). |
| `task-board/` | Full Task Board HTTP API: issues, labels, subtasks, comments, search, agent runs. Ships `scripts/tb` (bash + curl). |

## Discovery

- **Codex** reads `.agents/skills/` natively.
- **Claude Code** reads `.claude/skills/`, which is a symlink to this directory —
  one copy, no drift. Do not add real files under `.claude/skills`.
- **Other agents** are pointed here from the root `AGENTS.md`.

## Adding a package

1. Create `.agents/skills/<name>/SKILL.md` with `name` and `description`
   frontmatter; put supporting files beside it and reference them with relative
   paths.
2. Keep it agent-neutral: no client-specific tool names in the instructions, and
   every step must be a shell command any agent can run.
3. Add a row to the table above.
