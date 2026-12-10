# Repository Guidelines

## Project Structure & Module Organization

Lighthouse Task Board is a Tauri 2 desktop application with a Vue 3 and TypeScript frontend.

- `src/`: Vue entry point (`main.ts`), root component (`App.vue`), and local assets.
- `src-tauri/`: Rust shell, Tauri configuration, capabilities, and icons.
- `public/`, `docs/`, `refs/`: static assets, project documentation, and read-only references.
- `skills/`: vendor-neutral skill packages shared by Claude Code, Codex, and
  other CLIs. `.claude/skills` and `.agents/skills` are symlinks to it — edit
  packages here only.
- `dist/`: generated frontend bundle; do not edit manually.

The Axum/SQLite backend lives in `crates/backend`; the desktop app and the standalone server share one Router. Keep business rules out of Vue. Do not hand-edit `dist/`, `src-tauri/gen/`, or `src-tauri/target/`.

## Agent Workflow (Lighthouse Task Board skill)

Agents (Claude Code, Codex, other CLIs) drive the board through the skill's CLI
`tb` (Rust, built from `crates/tb`), never by calling the local HTTP API
directly. The skill lives in `skills/lighthouse-task-board/`:

- `SKILL.md` — when to create/read/move a card, the CLI invocation, the general API rules, and the hard rules.
- `contract.md` — command inputs/outputs, exit codes, timeouts, permissions.
- `reference.md` — the full endpoint and field reference.
- `crates/tb` — the Rust CLI source. General calls (`GET`/`POST`/`PATCH`/
  `DELETE`, `health`, `config`, `stream`) and card commands (`doctor`, `add`,
  `show`, `ls`, `find`, `move`, `start`/`test`/`done`, `comment`, `edit`).
- `templates/card.md` — description template with the required sections (background,
  goal, implementation steps, baseline, acceptance criteria).

There is no MCP adapter: the CLI is the only agent-facing entry, so no tool
definitions are injected into agent context. The desktop app bundles the CLI as a
sidecar and installs it on startup (Windows user PATH; macOS/Linux app-data
`bin/` with `~/.local/bin` links), so `tb ...` works after one launch. For
development without the app, use
`cargo run -q -p lighthouse-task-board-tb -- ...` or
`cargo install --path crates/tb`. If a command sandbox blocks loopback
connections, allow local binding; otherwise the CLI cannot reach the board.

Read that `SKILL.md` before creating or moving a card. Cards must carry complete
background, goal, implementation steps, baseline, and acceptance criteria. Never archive or delete cards — a human archives manually
(the client refuses issue archiving unless a human sets `LIGHTHOUSE_TASK_BOARD_ALLOW_ARCHIVE=1`).

## Build, Test, and Development Commands

Install Node.js, npm, Rust, and the platform-specific Tauri dependencies first.

```sh
npm ci                 # Install locked dependencies
npm run dev            # Run the browser-based Vite dev server
npm run build          # Type-check with vue-tsc, then build for production
npm run tauri dev      # Run Vite and the Tauri desktop window
npm run tauri build    # Build distributable desktop bundles
cd src-tauri && cargo test
```

Vite uses port `1420` with `strictPort`; do not change it. Rust checks include `cargo check`, `cargo fmt --check`, and `cargo clippy --all-targets --all-features -- -D warnings`.

## Coding Style & Naming Conventions

- Use two-space indentation and the existing double-quote, semicolon TypeScript style.
- Use `<script setup lang="ts">` SFCs; name components in PascalCase, composables `useXxx`, and functions/variables in camelCase.
- Use standard Rust formatting and naming: `snake_case` items, `PascalCase` types, four spaces.
- No JavaScript linter or formatter is configured; preserve local style and rely on `npm run build`, `cargo fmt`, and `clippy`.

## Testing Guidelines

Vitest is configured for Vue/TypeScript (`vitest.config.ts`, `src/**/*.spec.ts`); no coverage target is enforced. Prefer colocated Rust `#[cfg(test)]` tests. Name tests by observable behavior, such as `adds_issue_to_matching_column`. Before submitting, run `npm run build`, `npm test`, `cargo test`, and `cargo clippy`; manually smoke-test desktop UI changes.

## Commit & Pull Request Guidelines

This checkout has no Git metadata, so no project-specific history is available. Use focused Conventional Commits such as `feat(board): add task drag-and-drop` or `fix(tauri): restore window startup`.

Pull requests should explain the change, link the relevant issue or requirement, list verification commands, and include screenshots for UI changes. Call out configuration, capability, migration, and security impacts.

## Configuration & Security

Update `src-tauri/tauri.conf.json` and `src-tauri/capabilities/default.json` deliberately; do not broaden permissions without documenting why. Never commit credentials, local data, or build artifacts.
