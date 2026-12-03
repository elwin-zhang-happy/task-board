-- Records the run whose Claude Code session this run resumes.
ALTER TABLE run ADD COLUMN parent_run_id TEXT;
