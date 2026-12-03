# 04 · Claude 执行器续接同一会话

## 背景

02 已经把父 run 的 `session_id` / `worktree_path` / `branch` 复制到续聊 run；03 提供了 worktree 恢复。现在执行器仍然无脑 `create()` 新 worktree，并用新 UUID 走 `--session-id`，所以续聊 run 还是新会话。

## 目标

让执行器识别 `parent_run_id`：

- 用 03 的 `restore()` 回到父 run 的 worktree；
- Claude CLI 用 `--resume <session-id>`，且**不传** `--session-id`；
- 续聊 prompt 只发用户这一条消息（加简短规则），不重复整段任务描述；
- 正常 run 保持 `--session-id <new-uuid>` 不变。

## 实现步骤

1. `crates/backend/src/modules/runs/executor.rs`
   - 新增：

     ```rust
     #[derive(Clone, Debug)]
     pub struct ResumeTarget {
         pub session_id: String,
         pub worktree_path: String,
         pub branch: String,
     }
     ```

   - `RunContext` 增加 `pub resume: Option<ResumeTarget>`。
   - `HoldExecutor` 不需要改逻辑。

2. `crates/backend/src/modules/runs/service.rs` 的 `execute()`
   - 从 `started.run` 读取：
     - `parent_run_id` 为 `None` → `resume: None`；
     - `Some(_)` → 三个字段必须齐全，构造 `ResumeTarget`；
     - 缺字段 → 直接返回 `RunOutcome::failed("resume_unavailable", "…")`，不要调用 executor。
   - 把 `resume` 放进 `RunContext`。

3. `crates/backend/src/modules/runs/claude.rs`
   - `run()` 里准备 worktree：

     ```rust
     let worktree = if let Some(resume) = context.resume.as_ref() {
         let path = PathBuf::from(&resume.worktree_path);
         self.worktrees
             .restore(&repo, tenant, &path, &resume.branch)
             .await
             .map_err(|error| { /* 记录 warn */ })
     } else {
         self.worktrees
             .create(&repo, tenant, &context.run_id, context.issue_number)
             .await
     };
     ```

     续聊恢复失败 → `RunOutcome::failed("resume_unavailable", error.to_string())`；普通 run 仍返回 `worktree_failed`。

   - session 模式：

     ```rust
     enum SessionMode<'a> {
         New(&'a str),
         Resume(&'a str),
     }
     ```

     - 普通 run：`let id = Uuid::now_v7().to_string(); SessionMode::New(&id)`
     - 续聊 run：`SessionMode::Resume(&resume.session_id)`，不要生成新 UUID。

   - `command()` 根据 `SessionMode` 二选一：

     ```rust
     match session {
         SessionMode::New(id) => { command.arg("--session-id").arg(id); }
         SessionMode::Resume(id) => { command.arg("--resume").arg(id); }
     }
     ```

     **绝不能同时传 `--resume` 和 `--session-id`。**

   - **会话 id 必须一致**：run 结束时如果 CLI 回报的 `session_id` 与 `ResumeTarget.session_id` 不同（会话文件被清理后 CLI 另开了一条、或误加了 `--fork-session`），不要静默采用新 id，返回 `RunOutcome::failed("resume_mismatch", …)`。否则之后每次「继续会话」都续到新会话，链断了还没有任何提示。

   - prompt：
     - 普通 run 继续用 `build_prompt(context, worktree)`；
     - 续聊 run 用新的 `build_follow_up_prompt(context, worktree)`，内容包含任务编号/标题、当前 worktree、「同一会话的跟进消息」、用户消息，以及「只改 worktree、不要 commit/push、结束简要总结」的规则。
   - 运行结果继续回报 `session_id` / `worktree_path` / `branch`；续聊时 `session_id` 取 `ResumeTarget.session_id`（CLI 若回报同 id，以回报为准）。
   - 更新所有 `RunContext` 测试构造，补 `resume: None`。

## 基线

- `ClaudeRuntime::run()` 总是 `worktrees.create()`，session id 总是新 UUID。
- `command()` 固定传 `--session-id`。
- prompt 总是 `build_prompt()`，包含完整任务描述与 worktree 路径。
- 测试里已有 fake CLI 会记录 `"$@"` 和 `$PWD`。

## 验收标准

- [x] 普通 run 仍创建新 worktree、生成新 session、命令含 `--session-id`、不含 `--resume`。
- [x] 续聊 run 不创建新 worktree，cwd 与父 run 相同。
- [x] 续聊命令含 `--resume <父 session id>`，不含 `--session-id`。
- [x] 续聊 prompt 只包含用户消息与简短上下文，不重复整段任务描述。
- [x] 父 worktree 已被删除时，先按 03 恢复再执行；恢复失败时 run 为 `failed`、错误码 `resume_unavailable`，卡片进入 `blocked`。
- [x] 续聊 run 的 outcome 仍带回 session/worktree/branch；`finish()` 不会清空预填值。
- [x] 续聊 run 回报的 session id 与父会话不同 → run 失败、错误码 `resume_mismatch`，不会把新 id 写回该 run。
- [x] 取消/超时路径与普通 run 一致，不会误删 worktree。

## 验证方式

```sh
cargo test -p lighthouse-task-board-backend claude
cargo test -p lighthouse-task-board-backend runs::
cargo test --workspace
cargo clippy --workspace --all-targets --all-features -- -D warnings
```

建议新增：

- `follow_up_reuses_the_session_worktree_and_passes_resume`：fake CLI 记录两次调用的 `$@` / `$PWD`，断言第二次含 `--resume sess-fixed`、不含 `--session-id`、cwd 等于第一次。
- `follow_up_recreates_a_missing_worktree_from_the_branch`：跑完后删除 worktree + prune，再续聊，断言原路径恢复且能看到上一轮 commit。
- `normal_run_still_passes_session_id`：防止回归。

## 备注

- 父 run 失败但已产生 session（spawn 后失败、cancel）时可以续聊；spawn 前失败没有 session，02 已拦截。
- 续聊消息上限 20,000 字符。`PROMPT_STDIN_THRESHOLD` 比较的是**字节**（`prompt.len()`）：20,000 个汉字约 60 KB，必然走 stdin；只有纯 ASCII 短消息才走 argv。两条投递路径都要覆盖测试，不要假设「20,000 字符一定进 argv」。
- 成本口径：`--resume` 每轮都会把整段会话重新送进模型，开销随会话轮次增长；智能体的 `max_budget_usd` 是**单次 run** 的上限，不是会话累计。文档和 UI 都不要暗示「继续会话更便宜」。
- 不想重复任务上下文时，不要把 `build_prompt()` 直接复用给续聊。
