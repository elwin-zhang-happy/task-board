//! Git worktree lifecycle for runs.
//!
//! Every run gets its own worktree under
//! `<data_dir>/tenants/<tenant>/worktrees/<run_id>` on a fresh `agent/…`
//! branch. The main working tree is never checked out or modified. Before a
//! worktree may be removed its changes must be committed or exported as a
//! patch; branches are never deleted automatically.

use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    process::Stdio,
    time::{Duration, SystemTime},
};

use serde::Serialize;
use thiserror::Error;
use tokio::{io::AsyncWriteExt, process::Command};

use crate::platform::tenant::TenantId;

/// Default age after which clean worktrees are collected at startup.
pub const DEFAULT_KEEP_DAYS: u32 = 7;

/// Refuse to create a worktree when the repository's filesystem is nearly full.
pub const MIN_FREE_BYTES: u64 = 1 << 30;

/// How many branch names to try when the base name is taken.
const MAX_BRANCH_ATTEMPTS: u32 = 5;

/// What happens to a worktree after a successful run.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CleanupPolicy {
    /// Keep for this many days, then collect clean worktrees at startup.
    KeepDays(u32),
    /// Remove immediately after a successful, persisted run.
    OnSuccess,
    /// Never remove automatically.
    Never,
}

impl Default for CleanupPolicy {
    fn default() -> Self {
        Self::KeepDays(DEFAULT_KEEP_DAYS)
    }
}

impl CleanupPolicy {
    /// Parses the value of `LIGHTHOUSE_TASK_BOARD_WORKTREE_CLEANUP`.
    ///
    /// Accepted forms are `keep` (default 7 days), `keep:<N>`, `keep_days:<N>`,
    /// a bare number of days, `on_success`, and `never`. Unknown values return
    /// `None` so the caller can log and keep the default.
    pub fn from_setting(value: &str) -> Option<Self> {
        let value = value.trim().to_ascii_lowercase();
        match value.as_str() {
            "" | "keep" | "keep_days" => Some(Self::default()),
            "on_success" | "on-success" => Some(Self::OnSuccess),
            "never" => Some(Self::Never),
            other => {
                let days = other
                    .strip_prefix("keep:")
                    .or_else(|| other.strip_prefix("keep_days:"))
                    .or_else(|| other.strip_prefix("keep="))
                    .or_else(|| other.strip_prefix("keep_days="))
                    .unwrap_or(other);
                days.parse::<u32>()
                    .ok()
                    .filter(|days| *days > 0)
                    .map(Self::KeepDays)
            }
        }
    }

    /// Age used by startup GC; `None` disables automatic collection.
    pub const fn gc_age(self) -> Option<u32> {
        match self {
            Self::KeepDays(days) => Some(days),
            // Failed and cancelled runs need eventual collection too.
            Self::OnSuccess => Some(DEFAULT_KEEP_DAYS),
            Self::Never => None,
        }
    }

    /// Whether a successful run may delete its worktree.
    pub const fn deletes_on_success(self) -> bool {
        matches!(self, Self::OnSuccess)
    }
}

/// Everything a run needs to know about its checkout.
#[derive(Clone, Debug)]
pub struct Worktree {
    /// Main repository the worktree was carved from.
    pub repo: PathBuf,
    /// Worktree path handed to the CLI as its working directory.
    pub path: PathBuf,
    /// Branch created for the run.
    pub branch: String,
    /// HEAD the worktree started from.
    pub base_head: String,
}

/// Result of trying to make a run's changes durable.
#[derive(Clone, Debug, Serialize)]
pub struct PersistedChanges {
    /// Whether the changes exist in a commit, a verified patch, or not at all.
    pub persisted: bool,
    /// Commit created by the runtime, when it committed.
    pub commit: Option<String>,
    /// Patch exported when committing failed.
    pub patch_path: Option<String>,
    /// Files changed relative to the worktree's base HEAD.
    pub changed_files: Vec<String>,
    /// Human-readable outcome for logs and run metadata.
    pub detail: String,
}

/// Summary of one startup sweep.
#[derive(Clone, Copy, Debug, Default, Serialize)]
pub struct GcReport {
    /// Worktrees removed.
    pub removed: usize,
    /// Run log directories removed.
    pub logs_removed: usize,
    /// Worktrees kept because they still had uncommitted changes.
    pub skipped_dirty: usize,
    /// Run log directories kept because they hold the only saved patch.
    pub skipped_patches: usize,
    /// Directories skipped because they are not readable git worktrees.
    pub skipped_invalid: usize,
    /// Worktrees or logs that could not be removed.
    pub failed: usize,
}

/// Errors raised while creating or removing a worktree.
#[derive(Debug, Error)]
pub enum WorktreeError {
    /// The configured repository path does not exist.
    #[error("repository {0} does not exist")]
    RepoMissing(PathBuf),
    /// The configured path is not a git working tree.
    #[error("repository {0} is not a git working tree")]
    NotGit(PathBuf),
    /// Less than [`MIN_FREE_BYTES`] is available.
    #[error("repository {0} has less than 1 GiB of free disk space")]
    LowDisk(PathBuf),
    /// The worktree root would land inside the source repository.
    #[error("worktree root {root} is inside repository {repo}")]
    RootInsideRepo { root: PathBuf, repo: PathBuf },
    /// A directory already exists at the target path.
    #[error("worktree {0} already exists")]
    AlreadyExists(PathBuf),
    /// An existing worktree cannot be restored safely.
    #[error("cannot restore worktree {path}: {message}")]
    ResumeUnavailable {
        /// Path that could not be restored.
        path: PathBuf,
        /// Why the path is unusable.
        message: String,
    },
    /// A git command failed.
    #[error("git command failed: {message}")]
    Git { message: String },
    /// Filesystem access failed.
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}

/// Creates, persists, and collects run worktrees.
#[derive(Clone, Debug)]
pub struct WorktreeManager {
    data_dir: PathBuf,
}

impl WorktreeManager {
    /// Builds a manager rooted at the application data directory.
    pub fn new(data_dir: impl Into<PathBuf>) -> Self {
        Self {
            data_dir: data_dir.into(),
        }
    }

    /// Directory holding every tenant's worktrees.
    pub fn worktrees_root(&self, tenant: TenantId) -> PathBuf {
        self.data_dir
            .join("tenants")
            .join(tenant.to_string())
            .join("worktrees")
    }

    /// Directory holding one run's raw logs and metadata.
    pub fn runs_dir(&self, tenant: TenantId, run_id: &str) -> PathBuf {
        self.data_dir
            .join("tenants")
            .join(tenant.to_string())
            .join("runs")
            .join(run_id)
    }

    /// Returns the repository's canonical top level after validating it.
    ///
    /// Checks that the path exists, is a git working tree, and has enough disk
    /// space for another checkout.
    pub async fn validate_repo(&self, repo: &Path) -> Result<PathBuf, WorktreeError> {
        let metadata = tokio::fs::metadata(repo)
            .await
            .map_err(|_| WorktreeError::RepoMissing(repo.to_path_buf()))?;
        if !metadata.is_dir() {
            return Err(WorktreeError::RepoMissing(repo.to_path_buf()));
        }

        let canonical = tokio::fs::canonicalize(repo)
            .await
            .map_err(|_| WorktreeError::RepoMissing(repo.to_path_buf()))?;
        let output = run_git(&canonical, &["rev-parse", "--show-toplevel"]).await?;
        if !output.status.success() {
            return Err(WorktreeError::NotGit(canonical));
        }

        let top = String::from_utf8_lossy(&output.stdout).trim().to_owned();
        let top = tokio::fs::canonicalize(PathBuf::from(top))
            .await
            .unwrap_or(canonical);
        if available_bytes(&top).is_some_and(|bytes| bytes < MIN_FREE_BYTES) {
            return Err(WorktreeError::LowDisk(top));
        }

        Ok(top)
    }

    /// Validates the repository and creates a worktree on a new branch.
    pub async fn create(
        &self,
        repo: &Path,
        tenant: TenantId,
        run_id: &str,
        issue_number: i64,
    ) -> Result<Worktree, WorktreeError> {
        let repo = self.validate_repo(repo).await?;

        // Do not change permissions on the data directory itself: a standalone
        // server may use a project folder as its database directory.
        tokio::fs::create_dir_all(&self.data_dir).await?;
        let data_dir = tokio::fs::canonicalize(&self.data_dir)
            .await
            .unwrap_or_else(|_| self.data_dir.clone());
        if data_dir.starts_with(&repo) {
            return Err(WorktreeError::RootInsideRepo {
                root: data_dir,
                repo,
            });
        }

        let path = self.worktrees_root(tenant).join(run_id);
        if tokio::fs::try_exists(&path).await? {
            return Err(WorktreeError::AlreadyExists(path));
        }
        if let Some(parent) = path.parent() {
            create_private_dir(parent)?;
        }

        let branch_base = format!("agent/TASK-{issue_number}-{}", run_short(run_id));
        let branch = self.available_branch(&repo, &branch_base).await?;
        let path_string = path.to_string_lossy().into_owned();

        let output = run_git(
            &repo,
            &["worktree", "add", "-b", &branch, &path_string, "HEAD"],
        )
        .await?;
        if !output.status.success() {
            return Err(WorktreeError::Git {
                message: format!("worktree add failed: {}", stderr_tail(&output)),
            });
        }
        set_private_dir_permissions(&path)?;

        let output = run_git(&path, &["rev-parse", "HEAD"]).await?;
        if !output.status.success() {
            return Err(WorktreeError::Git {
                message: format!("cannot read worktree HEAD: {}", stderr_tail(&output)),
            });
        }
        let base_head = String::from_utf8_lossy(&output.stdout).trim().to_owned();

        tracing::info!(
            %tenant,
            run_id,
            repo = %repo.display(),
            worktree = %path.display(),
            branch,
            "created run worktree"
        );

        Ok(Worktree {
            repo,
            path,
            branch,
            base_head,
        })
    }

    /// Restores the worktree a resumed session ran in.
    ///
    /// An existing worktree at `path` is reused only when it belongs to `repo`
    /// and is checked out on `branch`. A missing path is recreated from the
    /// recorded branch at the same location. The path is never deleted,
    /// checked out, or reset: any mismatch is reported as
    /// [`WorktreeError::ResumeUnavailable`].
    pub async fn restore(
        &self,
        repo: &Path,
        tenant: TenantId,
        path: &Path,
        branch: &str,
    ) -> Result<Worktree, WorktreeError> {
        let repo = self.validate_repo(repo).await?;

        tokio::fs::create_dir_all(&self.data_dir).await?;
        let data_dir = tokio::fs::canonicalize(&self.data_dir)
            .await
            .unwrap_or_else(|_| self.data_dir.clone());
        if data_dir.starts_with(&repo) {
            return Err(WorktreeError::RootInsideRepo {
                root: data_dir,
                repo,
            });
        }

        let root = self.worktrees_root(tenant);
        create_private_dir(&root)?;
        let root = tokio::fs::canonicalize(&root).await.unwrap_or(root);

        if tokio::fs::try_exists(path).await? {
            let canonical = tokio::fs::canonicalize(path).await?;
            if !canonical.starts_with(&root) {
                return Err(WorktreeError::ResumeUnavailable {
                    path: path.to_path_buf(),
                    message: format!("path is outside {}", root.display()),
                });
            }

            let actual_repo = match worktree_repo(path).await {
                Some(found) => tokio::fs::canonicalize(&found).await.ok(),
                None => None,
            };
            if actual_repo.as_deref() != Some(repo.as_path()) {
                return Err(WorktreeError::ResumeUnavailable {
                    path: path.to_path_buf(),
                    message: "path is not a git worktree of the configured repository".to_owned(),
                });
            }

            let output = run_git(path, &["symbolic-ref", "--quiet", "--short", "HEAD"]).await?;
            if !output.status.success() {
                return Err(WorktreeError::ResumeUnavailable {
                    path: path.to_path_buf(),
                    message: "the worktree is not checked out on a branch".to_owned(),
                });
            }
            let current = String::from_utf8_lossy(&output.stdout).trim().to_owned();
            if current != branch {
                return Err(WorktreeError::ResumeUnavailable {
                    path: path.to_path_buf(),
                    message: format!("worktree is on branch {current}, expected {branch}"),
                });
            }

            let base_head = match self.worktree_head(path).await {
                Ok(head) => head,
                Err(error) => {
                    return Err(WorktreeError::ResumeUnavailable {
                        path: path.to_path_buf(),
                        message: error.to_string(),
                    });
                }
            };

            tracing::info!(
                %tenant,
                repo = %repo.display(),
                worktree = %path.display(),
                branch,
                "reused the session worktree"
            );

            return Ok(Worktree {
                repo,
                path: path.to_path_buf(),
                branch: branch.to_owned(),
                base_head,
            });
        }

        let parent = path
            .parent()
            .ok_or_else(|| WorktreeError::ResumeUnavailable {
                path: path.to_path_buf(),
                message: "worktree path has no parent directory".to_owned(),
            })?;
        // Validate containment before creating anything: a path outside the
        // tenant root must not cause a directory (or permission change) there.
        let Some(resolved) = resolve_with_missing_tail(path).await else {
            return Err(WorktreeError::ResumeUnavailable {
                path: path.to_path_buf(),
                message: "cannot resolve the worktree path".to_owned(),
            });
        };
        if !resolved.starts_with(&root) {
            return Err(WorktreeError::ResumeUnavailable {
                path: path.to_path_buf(),
                message: format!("path is outside {}", root.display()),
            });
        }
        create_private_dir(parent)?;

        let _ = run_git(&repo, &["worktree", "prune"]).await;

        let reference = format!("refs/heads/{branch}");
        let verified = run_git(&repo, &["rev-parse", "--verify", "--quiet", &reference]).await?;
        if !verified.status.success() {
            return Err(WorktreeError::ResumeUnavailable {
                path: path.to_path_buf(),
                message: format!(
                    "branch {branch} does not exist in repository {}",
                    repo.display()
                ),
            });
        }

        let path_string = path.to_string_lossy().into_owned();
        let output = run_git(&repo, &["worktree", "add", &path_string, branch]).await?;
        if !output.status.success() {
            return Err(WorktreeError::ResumeUnavailable {
                path: path.to_path_buf(),
                message: format!("git worktree add failed: {}", stderr_tail(&output)),
            });
        }
        set_private_dir_permissions(path)?;
        let base_head = match self.worktree_head(path).await {
            Ok(head) => head,
            Err(error) => {
                return Err(WorktreeError::ResumeUnavailable {
                    path: path.to_path_buf(),
                    message: error.to_string(),
                });
            }
        };

        tracing::info!(
            %tenant,
            repo = %repo.display(),
            worktree = %path.display(),
            branch,
            "recreated the session worktree from its branch"
        );

        Ok(Worktree {
            repo,
            path: path.to_path_buf(),
            branch: branch.to_owned(),
            base_head,
        })
    }

    /// Commits a worktree's changes, falling back to a verified patch export.
    ///
    /// Returns `persisted = false` when neither the commit nor the patch
    /// exists, which forbids cleanup.
    pub async fn persist(
        &self,
        worktree: &Worktree,
        tenant: TenantId,
        run_id: &str,
        commit_message: &str,
    ) -> PersistedChanges {
        match self
            .persist_inner(worktree, tenant, run_id, commit_message)
            .await
        {
            Ok(changes) => changes,
            Err(error) => PersistedChanges {
                persisted: false,
                commit: None,
                patch_path: None,
                changed_files: Vec::new(),
                detail: error.to_string(),
            },
        }
    }

    async fn persist_inner(
        &self,
        worktree: &Worktree,
        tenant: TenantId,
        run_id: &str,
        commit_message: &str,
    ) -> Result<PersistedChanges, WorktreeError> {
        let status = run_git(&worktree.path, &["status", "--porcelain"]).await?;
        if !status.status.success() {
            return Err(WorktreeError::Git {
                message: format!("git status failed: {}", stderr_tail(&status)),
            });
        }
        let dirty = !status.stdout.iter().all(u8::is_ascii_whitespace);

        if !dirty {
            let head = self.worktree_head(&worktree.path).await?;
            if head != worktree.base_head {
                return Ok(PersistedChanges {
                    persisted: true,
                    commit: Some(head.clone()),
                    patch_path: None,
                    changed_files: self.changed_files(worktree, &head).await?,
                    detail: "the agent committed its own changes".to_owned(),
                });
            }
            return Ok(PersistedChanges {
                persisted: true,
                commit: None,
                patch_path: None,
                changed_files: Vec::new(),
                detail: "no changes".to_owned(),
            });
        }

        let add = run_git(&worktree.path, &["add", "-A"]).await?;
        if !add.status.success() {
            return Ok(PersistedChanges {
                persisted: false,
                commit: None,
                patch_path: None,
                changed_files: self
                    .working_tree_files(&worktree.path)
                    .await
                    .unwrap_or_default(),
                detail: format!("git add failed: {}", stderr_tail(&add)),
            });
        }

        let commit = run_git(
            &worktree.path,
            &[
                "-c",
                "user.name=Lighthouse Task Board Agent",
                "-c",
                "user.email=agent@lighthouse-task-board.local",
                "commit",
                "-m",
                commit_message,
            ],
        )
        .await?;
        if commit.status.success() {
            let head = self.worktree_head(&worktree.path).await?;
            return Ok(PersistedChanges {
                persisted: true,
                commit: Some(head.clone()),
                patch_path: None,
                changed_files: self.changed_files(worktree, &head).await?,
                detail: "committed changes".to_owned(),
            });
        }

        // A failing commit hook must not lose work: export a binary-safe patch
        // next to the raw logs and verify it exists before allowing cleanup.
        let diff = run_git(&worktree.path, &["diff", "HEAD", "--binary"]).await?;
        if !diff.status.success() {
            return Ok(PersistedChanges {
                persisted: false,
                commit: None,
                patch_path: None,
                changed_files: self
                    .working_tree_files(&worktree.path)
                    .await
                    .unwrap_or_default(),
                detail: format!(
                    "commit failed ({}); exporting the patch also failed: {}",
                    stderr_tail(&commit),
                    stderr_tail(&diff)
                ),
            });
        }

        let runs_dir = self.runs_dir(tenant, run_id);
        create_private_dir(&runs_dir)?;
        let patch_path = runs_dir.join("changes.patch");
        write_private_file(&patch_path, &diff.stdout).await?;
        let saved = tokio::fs::metadata(&patch_path)
            .await
            .map(|metadata| metadata.len() > 0)
            .unwrap_or(false);
        let changed_files = self
            .working_tree_files(&worktree.path)
            .await
            .unwrap_or_default();

        Ok(PersistedChanges {
            persisted: saved,
            commit: None,
            patch_path: saved.then(|| patch_path.to_string_lossy().into_owned()),
            changed_files,
            detail: if saved {
                format!(
                    "commit failed ({}); changes saved to {}",
                    stderr_tail(&commit),
                    patch_path.display()
                )
            } else {
                format!(
                    "commit failed ({}); the exported patch was empty",
                    stderr_tail(&commit)
                )
            },
        })
    }

    /// Removes a worktree without touching its branch or the main working tree.
    pub async fn remove(&self, worktree: &Worktree) -> Result<(), WorktreeError> {
        let root = self
            .data_dir
            .canonicalize()
            .unwrap_or_else(|_| self.data_dir.clone());
        let path = worktree
            .path
            .canonicalize()
            .unwrap_or_else(|_| worktree.path.clone());
        if !path.starts_with(&root) {
            return Err(WorktreeError::Git {
                message: format!("refusing to remove worktree outside {}", root.display()),
            });
        }

        let path_string = path.to_string_lossy().into_owned();
        let output = run_git(
            &worktree.repo,
            &["worktree", "remove", "--force", &path_string],
        )
        .await?;
        if !output.status.success() {
            let _ = run_git(&worktree.repo, &["worktree", "prune"]).await;
            if tokio::fs::try_exists(&path).await? {
                tokio::fs::remove_dir_all(&path).await?;
            }
        }
        let _ = run_git(&worktree.repo, &["worktree", "prune"]).await;
        tracing::info!(
            worktree = %path.display(),
            branch = worktree.branch,
            "removed run worktree; branch retained"
        );
        Ok(())
    }

    /// Collects clean worktrees older than `older_than`.
    ///
    /// Dirty worktrees are left untouched. Branches are never deleted.
    pub async fn gc(&self, older_than: Duration) -> GcReport {
        let mut report = GcReport::default();
        let cutoff = SystemTime::now()
            .checked_sub(older_than)
            .unwrap_or(SystemTime::UNIX_EPOCH);

        let tenants_root = self.data_dir.join("tenants");
        let Ok(mut tenants) = tokio::fs::read_dir(&tenants_root).await else {
            return report;
        };
        let mut repos = HashSet::new();

        while let Ok(Some(tenant_entry)) = tenants.next_entry().await {
            if !tenant_entry
                .file_type()
                .await
                .map(|kind| kind.is_dir())
                .unwrap_or(false)
            {
                continue;
            }

            let worktrees = tenant_entry.path().join("worktrees");
            if let Ok(mut entries) = tokio::fs::read_dir(&worktrees).await {
                while let Ok(Some(entry)) = entries.next_entry().await {
                    let path = entry.path();
                    let Ok(metadata) = entry.metadata().await else {
                        continue;
                    };
                    if !metadata.is_dir() {
                        continue;
                    }
                    if metadata.modified().unwrap_or(SystemTime::UNIX_EPOCH) > cutoff {
                        continue;
                    }

                    let Some(clean) = worktree_is_clean(&path).await else {
                        report.skipped_invalid += 1;
                        continue;
                    };
                    if !clean {
                        report.skipped_dirty += 1;
                        continue;
                    }

                    let Some(repo) = worktree_repo(&path).await else {
                        report.skipped_invalid += 1;
                        continue;
                    };

                    let path_string = path.to_string_lossy().into_owned();
                    let removed = run_git(&repo, &["worktree", "remove", "--force", &path_string])
                        .await
                        .map(|output| output.status.success())
                        .unwrap_or(false);

                    if removed || tokio::fs::remove_dir_all(&path).await.is_ok() {
                        report.removed += 1;
                        repos.insert(repo);
                    } else {
                        report.failed += 1;
                    }
                }
            }

            // Raw logs follow the same retention window. They contain no
            // worktree state, so an expired directory is normally removed --
            // except when it holds `changes.patch`. That patch is the only
            // durable copy of a run whose commit failed, so it must survive
            // even after the log retention window.
            let logs = tenant_entry.path().join("runs");
            if let Ok(mut entries) = tokio::fs::read_dir(&logs).await {
                while let Ok(Some(entry)) = entries.next_entry().await {
                    let Ok(metadata) = entry.metadata().await else {
                        continue;
                    };
                    if !metadata.is_dir()
                        || metadata.modified().unwrap_or(SystemTime::UNIX_EPOCH) > cutoff
                    {
                        continue;
                    }
                    if tokio::fs::try_exists(entry.path().join("changes.patch"))
                        .await
                        .unwrap_or(false)
                    {
                        report.skipped_patches += 1;
                        continue;
                    }
                    if tokio::fs::remove_dir_all(entry.path()).await.is_ok() {
                        report.logs_removed += 1;
                    } else {
                        report.failed += 1;
                    }
                }
            }
        }

        for repo in repos {
            let _ = run_git(&repo, &["worktree", "prune"]).await;
        }

        tracing::info!(
            removed = report.removed,
            logs_removed = report.logs_removed,
            skipped_dirty = report.skipped_dirty,
            skipped_patches = report.skipped_patches,
            skipped_invalid = report.skipped_invalid,
            failed = report.failed,
            "worktree garbage collection finished"
        );
        report
    }

    async fn available_branch(&self, repo: &Path, base: &str) -> Result<String, WorktreeError> {
        for attempt in 1..=MAX_BRANCH_ATTEMPTS {
            let candidate = if attempt == 1 {
                base.to_owned()
            } else {
                format!("{base}-{attempt}")
            };
            let reference = format!("refs/heads/{candidate}");
            let output = run_git(repo, &["rev-parse", "--verify", "--quiet", &reference]).await?;
            if !output.status.success() {
                return Ok(candidate);
            }
        }

        Err(WorktreeError::Git {
            message: format!("every branch name based on {base} is taken"),
        })
    }

    async fn worktree_head(&self, worktree: &Path) -> Result<String, WorktreeError> {
        let output = run_git(worktree, &["rev-parse", "HEAD"]).await?;
        if !output.status.success() {
            return Err(WorktreeError::Git {
                message: format!("git rev-parse HEAD failed: {}", stderr_tail(&output)),
            });
        }
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
    }

    async fn changed_files(
        &self,
        worktree: &Worktree,
        head: &str,
    ) -> Result<Vec<String>, WorktreeError> {
        if head == worktree.base_head {
            return Ok(Vec::new());
        }
        let output = run_git(
            &worktree.path,
            &["diff", "--name-only", &worktree.base_head, head],
        )
        .await?;
        if !output.status.success() {
            return Err(WorktreeError::Git {
                message: format!("git diff failed: {}", stderr_tail(&output)),
            });
        }
        Ok(lines(&output.stdout))
    }

    async fn working_tree_files(&self, worktree: &Path) -> Result<Vec<String>, WorktreeError> {
        let output = run_git(worktree, &["status", "--porcelain"]).await?;
        if !output.status.success() {
            return Err(WorktreeError::Git {
                message: format!("git status failed: {}", stderr_tail(&output)),
            });
        }
        Ok(lines(&output.stdout)
            .into_iter()
            .map(|line| {
                let path = line.get(3..).unwrap_or(&line);
                path.rsplit(" -> ")
                    .next()
                    .unwrap_or(path)
                    .trim_matches('"')
                    .to_owned()
            })
            .collect())
    }
}

/// Builds a commit message for a run.
pub fn commit_message(issue_number: i64, issue_title: &str) -> String {
    let title = issue_title.split_whitespace().collect::<Vec<_>>().join(" ");
    let title: String = title.chars().take(60).collect();
    if title.is_empty() {
        format!("agent: TASK-{issue_number}")
    } else {
        format!("agent: TASK-{issue_number} {title}")
    }
}

async fn run_git(cwd: &Path, args: &[&str]) -> Result<std::process::Output, WorktreeError> {
    Command::new("git")
        .arg("-C")
        .arg(cwd)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .await
        .map_err(WorktreeError::Io)
}

fn lines(bytes: &[u8]) -> Vec<String> {
    String::from_utf8_lossy(bytes)
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect()
}

fn stderr_tail(output: &std::process::Output) -> String {
    let text = String::from_utf8_lossy(&output.stderr);
    let trimmed = text.trim();
    let mut tail: Vec<char> = trimmed.chars().rev().take(2_000).collect();
    tail.reverse();
    tail.into_iter().collect()
}

fn run_short(run_id: &str) -> String {
    let short: String = run_id
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .take(8)
        .collect();
    if short.is_empty() {
        "run".to_owned()
    } else {
        short.to_ascii_lowercase()
    }
}

async fn worktree_is_clean(path: &Path) -> Option<bool> {
    let output = run_git(path, &["status", "--porcelain"]).await.ok()?;
    output
        .status
        .success()
        .then(|| output.stdout.iter().all(u8::is_ascii_whitespace))
}

/// Resolves a path whose final components may not exist yet.
///
/// The nearest existing ancestor is canonicalized (so symlinked data
/// directories compare correctly), then the missing components are appended
/// without touching the filesystem.
async fn resolve_with_missing_tail(path: &Path) -> Option<PathBuf> {
    let mut ancestor = path.to_path_buf();
    let mut missing: Vec<std::ffi::OsString> = Vec::new();
    loop {
        if tokio::fs::symlink_metadata(&ancestor).await.is_ok() {
            let mut resolved = tokio::fs::canonicalize(&ancestor).await.ok()?;
            for part in missing.iter().rev() {
                resolved.push(part);
            }
            return Some(resolved);
        }
        missing.push(ancestor.file_name()?.to_os_string());
        if !ancestor.pop() {
            return None;
        }
    }
}

async fn worktree_repo(path: &Path) -> Option<PathBuf> {
    let mut output = run_git(
        path,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )
    .await
    .ok()?;
    if !output.status.success() {
        output = run_git(path, &["rev-parse", "--git-common-dir"])
            .await
            .ok()?;
        if !output.status.success() {
            return None;
        }
    }

    let common = PathBuf::from(String::from_utf8_lossy(&output.stdout).trim());
    let common = if common.is_absolute() {
        common
    } else {
        path.join(common)
    };
    common.parent().map(Path::to_path_buf)
}

/// Creates a directory tree readable only by the current user.
pub(crate) fn create_private_dir(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};

        let mut builder = std::fs::DirBuilder::new();
        builder.recursive(true).mode(0o700).create(path)?;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))?;
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir_all(path)?;
    }
    Ok(())
}

fn set_private_dir_permissions(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))?;
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
    Ok(())
}

/// Opens a file that only the current user may read or write.
pub(crate) fn open_private_file(path: &Path) -> std::io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)
}

/// Writes a file that only the current user may read or write.
pub(crate) async fn write_private_file(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let file = open_private_file(path)?;
    let mut file = tokio::fs::File::from_std(file);
    file.write_all(bytes).await?;
    file.flush().await?;
    Ok(())
}

#[cfg(unix)]
fn available_bytes(path: &Path) -> Option<u64> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};

    let path = CString::new(path.as_os_str().as_bytes()).ok()?;
    // SAFETY: `path` is a valid NUL-terminated string and `stats` points at
    // writable memory of the right size for `statvfs`.
    let mut stats = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    let result = unsafe { libc::statvfs(path.as_ptr(), stats.as_mut_ptr()) };
    if result != 0 {
        return None;
    }
    // SAFETY: the call succeeded, so `statvfs` initialized the structure.
    let stats = unsafe { stats.assume_init() };
    let blocks = u128::from(stats.f_bavail);
    let block_size = u128::from(stats.f_frsize);
    Some(u64::try_from(blocks.saturating_mul(block_size)).unwrap_or(u64::MAX))
}

#[cfg(not(unix))]
fn available_bytes(_path: &Path) -> Option<u64> {
    // Windows has no dependency for this yet; skip the threshold rather than
    // blocking runs because the check is unavailable.
    None
}

#[cfg(all(test, unix))]
mod tests {
    use std::fs;

    use tempfile::TempDir;

    use super::*;
    use crate::platform::tenant::LOCAL_TENANT_ID;

    struct Fixture {
        _temp: TempDir,
        repo: PathBuf,
        data: PathBuf,
    }

    impl Fixture {
        fn new() -> Self {
            let temp = tempfile::tempdir().expect("temporary directory should be created");
            let repo = temp.path().join("repo");
            fs::create_dir_all(&repo).expect("repo directory should be created");
            git(&repo, &["init", "-q"]);
            git(&repo, &["config", "user.email", "test@example.com"]);
            git(&repo, &["config", "user.name", "Test"]);
            fs::write(repo.join("README.md"), "hello\n").expect("seed file should be written");
            git(&repo, &["add", "."]);
            git(&repo, &["commit", "-q", "-m", "init"]);

            Self {
                data: temp.path().join("data"),
                _temp: temp,
                repo,
            }
        }

        fn manager(&self) -> WorktreeManager {
            WorktreeManager::new(&self.data)
        }
    }

    fn git(repo: &Path, args: &[&str]) -> std::process::Output {
        std::process::Command::new("git")
            .arg("-C")
            .arg(repo)
            .args(args)
            .output()
            .expect("git should run")
    }

    fn git_ok(repo: &Path, args: &[&str]) -> String {
        let output = git(repo, args);
        assert!(
            output.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).trim().to_owned()
    }

    #[tokio::test]
    async fn creates_worktree_under_the_tenant_directory() {
        let fixture = Fixture::new();
        let manager = fixture.manager();

        let worktree = manager
            .create(&fixture.repo, LOCAL_TENANT_ID, "run-abc", 12)
            .await
            .expect("worktree should be created");

        assert_eq!(worktree.branch, "agent/TASK-12-runabc");
        assert_eq!(worktree.repo, fixture.repo.canonicalize().expect("repo"));
        assert!(
            worktree.path.starts_with(
                fixture
                    .data
                    .join("tenants")
                    .join(LOCAL_TENANT_ID.to_string())
                    .join("worktrees")
            )
        );
        assert!(worktree.path.join("README.md").is_file());
        git_ok(
            &fixture.repo,
            &["rev-parse", "--verify", "refs/heads/agent/TASK-12-runabc"],
        );
    }

    #[tokio::test]
    async fn rejects_a_path_that_is_not_a_git_worktree() {
        let temp = tempfile::tempdir().expect("temporary directory should be created");
        let repo = temp.path().join("plain");
        fs::create_dir_all(&repo).expect("directory should be created");
        let manager = WorktreeManager::new(temp.path().join("data"));

        let error = manager
            .create(&repo, LOCAL_TENANT_ID, "run-abc", 1)
            .await
            .expect_err("plain directory should be rejected");

        assert!(matches!(error, WorktreeError::NotGit(_)), "{error:?}");
    }

    #[tokio::test]
    async fn branch_conflict_uses_a_suffix() {
        let fixture = Fixture::new();
        git(&fixture.repo, &["branch", "agent/TASK-12-runabc"]);

        let worktree = fixture
            .manager()
            .create(&fixture.repo, LOCAL_TENANT_ID, "run-abc", 12)
            .await
            .expect("worktree should be created");

        assert_eq!(worktree.branch, "agent/TASK-12-runabc-2");
    }

    #[tokio::test]
    async fn commits_changes_and_leaves_the_main_repo_clean() {
        let fixture = Fixture::new();
        let manager = fixture.manager();
        let worktree = manager
            .create(&fixture.repo, LOCAL_TENANT_ID, "run-commit", 7)
            .await
            .expect("worktree should be created");
        fs::write(worktree.path.join("README.md"), "changed\n").expect("file should change");
        fs::write(worktree.path.join("new.txt"), "new\n").expect("file should be added");

        let changes = manager
            .persist(
                &worktree,
                LOCAL_TENANT_ID,
                "run-commit",
                "agent: TASK-7 test",
            )
            .await;

        assert!(changes.persisted);
        assert!(changes.commit.is_some());
        assert!(changes.changed_files.contains(&"README.md".to_owned()));
        assert!(changes.changed_files.contains(&"new.txt".to_owned()));
        assert_eq!(git_ok(&worktree.path, &["status", "--porcelain"]), "");
        assert_eq!(git_ok(&fixture.repo, &["status", "--porcelain"]), "");
        assert!(git_ok(&worktree.path, &["log", "-1", "--pretty=%s"]).contains("TASK-7"));
        git_ok(
            &fixture.repo,
            &["rev-parse", "--verify", "refs/heads/agent/TASK-7-runcommi"],
        );
    }

    #[tokio::test]
    async fn exports_a_patch_when_commit_fails() {
        use std::os::unix::fs::PermissionsExt;

        let fixture = Fixture::new();
        let manager = fixture.manager();
        let hook = fixture.repo.join(".git/hooks/pre-commit");
        fs::write(&hook, "#!/bin/sh\nexit 1\n").expect("hook should be written");
        let mut permissions = fs::metadata(&hook).expect("hook").permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(&hook, permissions).expect("hook should be executable");

        let worktree = manager
            .create(&fixture.repo, LOCAL_TENANT_ID, "run-patch", 8)
            .await
            .expect("worktree should be created");
        fs::write(worktree.path.join("work.txt"), "work\n").expect("file should be written");

        let changes = manager
            .persist(
                &worktree,
                LOCAL_TENANT_ID,
                "run-patch",
                "agent: TASK-8 test",
            )
            .await;

        assert!(changes.persisted);
        assert!(changes.commit.is_none());
        let patch_path = changes.patch_path.expect("patch should be saved");
        let patch = fs::read_to_string(&patch_path).expect("patch should be readable");
        assert!(patch.contains("work.txt"));
        assert!(fs::metadata(&patch_path).expect("patch metadata").len() > 0);
        assert_eq!(git_ok(&fixture.repo, &["status", "--porcelain"]), "");
    }

    #[tokio::test]
    async fn gc_keeps_dirty_worktrees_and_removes_clean_ones() {
        let fixture = Fixture::new();
        let manager = fixture.manager();
        let clean = manager
            .create(&fixture.repo, LOCAL_TENANT_ID, "run-clean", 1)
            .await
            .expect("clean worktree should be created");
        let dirty = manager
            .create(&fixture.repo, LOCAL_TENANT_ID, "run-dirty", 2)
            .await
            .expect("dirty worktree should be created");
        fs::write(dirty.path.join("uncommitted.txt"), "keep me\n")
            .expect("dirty file should be written");
        let logs = manager.runs_dir(LOCAL_TENANT_ID, "run-clean");
        create_private_dir(&logs).expect("run directory should be created");
        fs::write(logs.join("stderr.log"), "old log\n").expect("log should be written");

        let report = manager.gc(Duration::ZERO).await;

        assert!(!clean.path.exists(), "clean worktree should be collected");
        assert!(dirty.path.exists(), "dirty worktree must be kept");
        assert!(!logs.exists(), "expired run logs should be collected");
        assert_eq!(report.removed, 1);
        assert_eq!(report.logs_removed, 1);
        assert_eq!(report.skipped_dirty, 1);
        git_ok(
            &fixture.repo,
            &["rev-parse", "--verify", "refs/heads/agent/TASK-1-runclean"],
        );
        git_ok(
            &fixture.repo,
            &["rev-parse", "--verify", "refs/heads/agent/TASK-2-rundirty"],
        );
    }

    #[tokio::test]
    async fn gc_keeps_run_directories_that_hold_the_only_saved_patch() {
        let fixture = Fixture::new();
        let manager = fixture.manager();
        let patch_run = manager.runs_dir(LOCAL_TENANT_ID, "run-patch-kept");
        create_private_dir(&patch_run).expect("run directory should be created");
        write_private_file(&patch_run.join("changes.patch"), b"diff --git a b\n")
            .await
            .expect("patch should be written");
        let plain_run = manager.runs_dir(LOCAL_TENANT_ID, "run-logs-only");
        create_private_dir(&plain_run).expect("run directory should be created");
        fs::write(plain_run.join("stderr.log"), "old log\n").expect("log should be written");

        let report = manager.gc(Duration::ZERO).await;

        assert!(
            patch_run.join("changes.patch").is_file(),
            "the only saved patch must survive log collection"
        );
        assert!(
            !plain_run.exists(),
            "expired logs should still be collected"
        );
        assert_eq!(report.skipped_patches, 1);
        assert_eq!(report.logs_removed, 1);
    }

    #[tokio::test]
    async fn remove_keeps_the_branch() {
        let fixture = Fixture::new();
        let manager = fixture.manager();
        let worktree = manager
            .create(&fixture.repo, LOCAL_TENANT_ID, "run-remove", 9)
            .await
            .expect("worktree should be created");

        manager.remove(&worktree).await.expect("remove should work");

        assert!(!worktree.path.exists());
        git_ok(
            &fixture.repo,
            &["rev-parse", "--verify", "refs/heads/agent/TASK-9-runremov"],
        );
        let list = git_ok(&fixture.repo, &["worktree", "list", "--porcelain"]);
        assert!(!list.contains(&worktree.path.to_string_lossy().into_owned()));
    }

    #[tokio::test]
    async fn restore_reuses_an_existing_worktree() {
        let fixture = Fixture::new();
        let manager = fixture.manager();
        let worktree = manager
            .create(&fixture.repo, LOCAL_TENANT_ID, "run-reuse", 11)
            .await
            .expect("worktree should be created");
        fs::write(worktree.path.join("changed.txt"), "changed\n").expect("file should be written");

        let restored = manager
            .restore(
                &fixture.repo,
                LOCAL_TENANT_ID,
                &worktree.path,
                &worktree.branch,
            )
            .await
            .expect("existing worktree should be reused");

        assert_eq!(restored.path, worktree.path);
        assert_eq!(restored.branch, worktree.branch);
        assert_eq!(
            restored.base_head,
            git_ok(&restored.path, &["rev-parse", "HEAD"])
        );
        assert_eq!(
            fs::read_to_string(restored.path.join("changed.txt")).expect("file should survive"),
            "changed\n"
        );
    }

    #[tokio::test]
    async fn restore_recreates_a_missing_worktree_from_the_branch() {
        let fixture = Fixture::new();
        let manager = fixture.manager();
        let worktree = manager
            .create(&fixture.repo, LOCAL_TENANT_ID, "run-restore", 12)
            .await
            .expect("worktree should be created");
        fs::write(worktree.path.join("restored.txt"), "kept\n").expect("file should be written");
        git_ok(&worktree.path, &["add", "."]);
        git_ok(&worktree.path, &["commit", "-q", "-m", "keep me"]);
        let head = git_ok(&worktree.path, &["rev-parse", "HEAD"]);

        manager.remove(&worktree).await.expect("remove should work");
        assert!(!worktree.path.exists());

        let restored = manager
            .restore(
                &fixture.repo,
                LOCAL_TENANT_ID,
                &worktree.path,
                &worktree.branch,
            )
            .await
            .expect("worktree should be recreated from its branch");

        assert_eq!(restored.path, worktree.path);
        assert_eq!(restored.branch, worktree.branch);
        assert_eq!(restored.base_head, head);
        assert_eq!(
            fs::read_to_string(restored.path.join("restored.txt")).expect("file should survive"),
            "kept\n"
        );
        assert_eq!(git_ok(&restored.path, &["rev-parse", "HEAD"]), head);
    }

    #[tokio::test]
    async fn restore_refuses_a_mismatched_branch() {
        let fixture = Fixture::new();
        let manager = fixture.manager();
        let worktree = manager
            .create(&fixture.repo, LOCAL_TENANT_ID, "run-mismatch", 13)
            .await
            .expect("worktree should be created");
        git_ok(&worktree.path, &["checkout", "-q", "-b", "other-branch"]);

        let error = manager
            .restore(
                &fixture.repo,
                LOCAL_TENANT_ID,
                &worktree.path,
                &worktree.branch,
            )
            .await
            .expect_err("a different branch must not be restored");

        assert!(
            matches!(error, WorktreeError::ResumeUnavailable { .. }),
            "{error:?}"
        );
        assert_eq!(
            git_ok(
                &worktree.path,
                &["symbolic-ref", "--quiet", "--short", "HEAD"]
            ),
            "other-branch",
            "a refused restore must not touch the worktree"
        );
    }

    #[tokio::test]
    async fn restore_refuses_a_path_outside_the_tenant_root() {
        let fixture = Fixture::new();
        let manager = fixture.manager();
        let outside = fixture._temp.path().join("outside");

        let error = manager
            .restore(
                &fixture.repo,
                LOCAL_TENANT_ID,
                &outside,
                "agent/TASK-1-outside",
            )
            .await
            .expect_err("a path outside the tenant root must be refused");

        assert!(
            matches!(error, WorktreeError::ResumeUnavailable { .. }),
            "{error:?}"
        );
        assert!(!outside.exists(), "a refused path must not be created");
    }

    #[tokio::test]
    async fn restore_refuses_a_missing_branch_and_names_it() {
        let fixture = Fixture::new();
        let manager = fixture.manager();
        let path = manager
            .worktrees_root(LOCAL_TENANT_ID)
            .join("run-missing-branch");
        let branch = "agent/TASK-404-missing";

        let error = manager
            .restore(&fixture.repo, LOCAL_TENANT_ID, &path, branch)
            .await
            .expect_err("a missing branch must be refused");

        match error {
            WorktreeError::ResumeUnavailable { message, .. } => {
                assert!(message.contains(branch), "{message}");
                assert!(
                    message.contains(
                        &fixture
                            .repo
                            .canonicalize()
                            .expect("repo")
                            .display()
                            .to_string()
                    ),
                    "the message must name the repository: {message}"
                );
            }
            other => panic!("unexpected error: {other:?}"),
        }
        assert!(!path.exists(), "a failed restore must not leave a worktree");
    }

    #[tokio::test]
    async fn restore_refuses_a_plain_directory() {
        let fixture = Fixture::new();
        let manager = fixture.manager();
        let path = manager.worktrees_root(LOCAL_TENANT_ID).join("run-plain");
        fs::create_dir_all(&path).expect("plain directory should be created");

        let error = manager
            .restore(&fixture.repo, LOCAL_TENANT_ID, &path, "agent/TASK-1-plain")
            .await
            .expect_err("a plain directory must not be treated as a worktree");

        assert!(
            matches!(error, WorktreeError::ResumeUnavailable { .. }),
            "{error:?}"
        );
        assert!(path.exists(), "a refused path must never be deleted");
    }

    #[test]
    fn parses_cleanup_policy_settings() {
        assert_eq!(
            CleanupPolicy::from_setting("keep"),
            Some(CleanupPolicy::KeepDays(7))
        );
        assert_eq!(
            CleanupPolicy::from_setting("on_success"),
            Some(CleanupPolicy::OnSuccess)
        );
        assert_eq!(
            CleanupPolicy::from_setting("never"),
            Some(CleanupPolicy::Never)
        );
        assert_eq!(
            CleanupPolicy::from_setting("keep:14"),
            Some(CleanupPolicy::KeepDays(14))
        );
        assert_eq!(
            CleanupPolicy::from_setting("keep_days=3"),
            Some(CleanupPolicy::KeepDays(3))
        );
        assert_eq!(
            CleanupPolicy::from_setting("30"),
            Some(CleanupPolicy::KeepDays(30))
        );
        assert_eq!(CleanupPolicy::from_setting("keep:0"), None);
        assert_eq!(CleanupPolicy::from_setting("sometimes"), None);
    }

    #[test]
    fn private_files_and_directories_are_owner_only() {
        use std::os::unix::fs::PermissionsExt;

        let temp = tempfile::tempdir().expect("temporary directory should be created");
        let dir = temp.path().join("nested/private");
        create_private_dir(&dir).expect("directory should be created");
        let file_path = dir.join("log");
        let file = open_private_file(&file_path).expect("file should be created");
        drop(file);

        let dir_mode = fs::metadata(&dir)
            .expect("directory metadata")
            .permissions()
            .mode()
            & 0o777;
        let file_mode = fs::metadata(&file_path)
            .expect("file metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(dir_mode, 0o700);
        assert_eq!(file_mode, 0o600);
    }
}
