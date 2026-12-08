-- Target-aware local translation triggers and target index.
-- Tables `translation_profiles`, `translation_jobs`, `translations`, and `task_processing`
-- are widened in Rust immediately before this file executes inside the same transaction.

CREATE INDEX translation_by_target
ON translations(transcript_id, transcript_revision, target, revision);

DROP TRIGGER translation_job_request_immutable;
CREATE TRIGGER translation_job_request_immutable
BEFORE UPDATE OF id, transcript_id, transcript_revision, profile, profile_sha256, target, created_ms, lineage ON translation_jobs
BEGIN SELECT RAISE(ABORT, 'translation request is immutable'); END;

DROP TRIGGER translation_publish;
CREATE TRIGGER translation_publish BEFORE INSERT ON translations
WHEN NOT EXISTS (
    SELECT 1 FROM translation_jobs j WHERE j.id = NEW.job_id AND j.generation = NEW.job_generation
      AND j.state = 'running' AND j.transcript_id = NEW.transcript_id
      AND j.transcript_revision = NEW.transcript_revision AND j.profile = NEW.profile
      AND j.profile_sha256 = NEW.profile_sha256 AND j.target = NEW.target)
  OR NEW.revision != coalesce((SELECT max(revision) + 1 FROM translations WHERE transcript_id = NEW.transcript_id AND transcript_revision = NEW.transcript_revision), 1)
  OR NEW.cue_count != (SELECT count(*) FROM transcript_cues WHERE transcript_id = NEW.transcript_id AND revision = NEW.transcript_revision)
BEGIN SELECT RAISE(ABORT, 'translation publication'); END;

DROP TRIGGER task_processing_translation_binding;
CREATE TRIGGER task_processing_translation_binding BEFORE INSERT ON task_processing_steps
WHEN NEW.stage = 'translation' AND NEW.decision = 'queued' AND NOT EXISTS (
    SELECT 1 FROM translation_jobs j JOIN task_processing p ON p.task_id = NEW.task_id
      JOIN transcripts t ON t.id = j.transcript_id AND t.revision = j.transcript_revision
      JOIN task_processing_steps s ON s.task_id = NEW.task_id AND s.ordinal = NEW.ordinal
        AND s.stage = 'recognition' AND s.decision = 'queued' AND t.job_id = s.job_id
    WHERE j.id = NEW.job_id AND j.transcript_id = NEW.input_id AND j.transcript_revision = NEW.input_revision
      AND j.profile = p.translation_profile AND j.profile_sha256 = p.translation_profile_sha256
      AND j.target = p.translation_target
      AND t.recording_id = NEW.recording_id AND t.kind = 'recognition' AND t.outcome = 'text')
BEGIN SELECT RAISE(ABORT, 'task translation binding'); END;

PRAGMA user_version = 57;
