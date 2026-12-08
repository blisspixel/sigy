-- Durable record of permanent or retry-exhausted failures while writing
-- recognizer language evidence after recognition publication commits.
-- Rows are immutable and visible to doctor so failed evidence writes are
-- never silently discarded even when language_evidence cannot accept a row.

CREATE TABLE recognition_evidence_failures (
    job_id TEXT PRIMARY KEY CHECK(
        length(job_id) BETWEEN 1 AND 128 AND job_id NOT GLOB '*[^A-Za-z0-9_.:-]*'
    ),
    analysis_id TEXT NOT NULL CHECK(
        length(analysis_id) BETWEEN 1 AND 128 AND analysis_id NOT GLOB '*[^A-Za-z0-9_.:-]*'
    ),
    analysis_revision INTEGER NOT NULL CHECK(analysis_revision BETWEEN 1 AND 64),
    transcript_id TEXT NOT NULL CHECK(
        length(transcript_id) BETWEEN 1 AND 128 AND transcript_id NOT GLOB '*[^A-Za-z0-9_.:-]*'
    ),
    transcript_revision INTEGER NOT NULL CHECK(transcript_revision BETWEEN 1 AND 64),
    reason TEXT NOT NULL CHECK(
        length(reason) BETWEEN 1 AND 128 AND reason NOT GLOB '*[^A-Za-z0-9_.:-]*'
    ),
    created_ms INTEGER NOT NULL CHECK(created_ms >= 0),
    FOREIGN KEY (job_id) REFERENCES analysis_jobs(id),
    FOREIGN KEY (analysis_id, analysis_revision) REFERENCES analysis_inputs(id, revision),
    FOREIGN KEY (transcript_id, transcript_revision) REFERENCES transcripts(id, revision)
) STRICT;

CREATE INDEX recognition_evidence_failures_transcript
    ON recognition_evidence_failures(transcript_id, transcript_revision);

CREATE TRIGGER recognition_evidence_failure_matches_job
BEFORE INSERT ON recognition_evidence_failures
WHEN NOT EXISTS (
    SELECT 1 FROM analysis_jobs j
    JOIN transcripts t
      ON t.id = NEW.transcript_id
     AND t.revision = NEW.transcript_revision
     AND t.job_id = j.id
    WHERE j.id = NEW.job_id
      AND j.kind = 'local_asr'
      AND j.state = 'succeeded'
      AND j.analysis_id = NEW.analysis_id
      AND j.analysis_revision = NEW.analysis_revision
)
BEGIN
    SELECT RAISE(ABORT, 'recognition evidence failure does not match succeeded job');
END;

CREATE TRIGGER recognition_evidence_failures_no_update
BEFORE UPDATE ON recognition_evidence_failures
BEGIN
    SELECT RAISE(ABORT, 'recognition evidence failures are immutable');
END;

CREATE TRIGGER recognition_evidence_failures_no_delete
BEFORE DELETE ON recognition_evidence_failures
BEGIN
    SELECT RAISE(ABORT, 'recognition evidence failures are retained');
END;

PRAGMA user_version = 55;
