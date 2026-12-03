# 03 · Worktree 复用与按 branch 恢复

## 背景

每次 run 都在 `<data_dir>/tenants/<tenant>/worktrees/<run_id>` 下新建 worktree，`create()` 在目标路径已存在时直接报 `AlreadyExists`。续聊必须回到父 run 的原路径，否则 Claude Code 的会话 cwd 变了，上下文和文件都不对。

worktree 可能已被 `OnSuccess` 清理、被启动 GC 回收，或仍在磁盘上。恢复逻辑必须覆盖这两种情况，且绝不覆盖/删除用户目录。

## 目标

新增 `WorktreeManager::restore(...)`：优先复用现有 worktree；路径不存在时按记录的 branch 在原路径重新 `git worktree add`；无法安全恢复时返回明确错误。

## 实现步骤

1. `crates/backend/src/modules/runs/worktree.rs`
   - `WorktreeError` 增加：

     ```rust
     #[error("cannot restore worktree {path}: {message}")]
     ResumeUnavailable { path: PathBuf, message: String },
     ```

   - 新增：

     ```rust
     pub async fn restore(
         &self,
         repo: &Path,
         tenant: TenantId,
         path: &Path,
         branch: &str,
     ) -> Result<Worktree, WorktreeError>
     ```

   - 前置校验（与 `create()` 保持一致）：
     - `validate_repo(repo)`；
     - 目标路径必须位于 `worktrees_root(tenant)` 下；
     - `data_dir` 不能位于 repo 内。
   - 路径已存在：
     - `git -C <path> rev-parse --path-format=absolute --git-common-dir` 必须与 repo 的 common dir 一致；
     - `git -C <path> symbolic-ref --quiet --short HEAD` 必须等于 `branch`；
     - `git -C <path> rev-parse HEAD` 得到 `base_head`；
     - 不匹配 → `ResumeUnavailable`，不要 checkout、不要改文件。
   - 路径不存在：
     - 创建父目录（私有权限）；
     - `git -C <repo> worktree prune`；
     - `git -C <repo> rev-parse --verify refs/heads/<branch>` 必须成功；失败时错误信息要同时带上 `repo` 路径和 `branch` 名——最常见的原因是智能体的「仓库路径」被改过，旧 branch 在新仓库里根本不存在，只说「分支不存在」用户无从判断；
     - `git -C <repo> worktree add <path> <branch>`；
     - 设置私有权限，`base_head = HEAD`。
   - 分支被其他 worktree 占用、branch 不存在、路径被普通目录占用 → `ResumeUnavailable`。

2. 不要修改 `create()` / `remove()` / `gc()` 的现有行为。

## 基线

- `create()` 总是 `worktree add -b <new-branch> <new-path> HEAD`，路径存在即失败。
- `remove()` 保留 branch，只删 worktree；GC 也不会删 dirty worktree。
- branch 名形如 `agent/TASK-<number>-<run-short>`。

## 验收标准

- [x] 现有 worktree 路径存在且 branch 匹配 → `restore` 直接复用，返回同一路径、同一 branch，`base_head` 为当前 HEAD。
- [x] 路径存在但 branch 不匹配 → `ResumeUnavailable`，不修改工作区。
- [x] 路径不存在但 branch 存在 → 在原路径重新创建 worktree，能读到上一轮 commit 的文件。
- [x] branch 不存在 → `ResumeUnavailable`。
- [x] 路径在 `worktrees_root` 之外 → `ResumeUnavailable`，绝不删除。
- [x] 路径存在但不是 git worktree（普通目录/坏链接）→ `ResumeUnavailable`。
- [x] 智能体的仓库路径被改过（旧 branch 在新 repo 里不存在）→ `ResumeUnavailable`，error message 同时包含仓库路径与 branch 名。
- [x] 现有 `worktree.rs` 的 create/persist/remove/gc 测试全部通过。

## 验证方式

```sh
cargo test -p lighthouse-task-board-backend worktree
cargo test --workspace
```

建议新增（`worktree.rs` 内联测试，使用真实临时 git 仓库）：

- `restore_reuses_an_existing_worktree`
- `restore_recreates_a_missing_worktree_from_the_branch`
- `restore_refuses_a_mismatched_branch`
- `restore_refuses_a_path_outside_the_tenant_root`
- `restore_refuses_a_missing_branch`

## 备注

- `--path-format=absolute` 需要 Git 2.31+；项目现有环境满足。若担心兼容性，可退化为比较 `rev-parse --git-common-dir` 后再拼接/规范化。
- 恢复时不要 `git checkout`、不要 `git reset`、不要删除路径；路径被占用就报错，让上层把 run 标为失败。
- 本任务可以独立于 02 开始；04 会调用它。
