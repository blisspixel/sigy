-- Finite local task planner profiles, bounded plan grants, and append-only step log (S-08).
-- `resource_claims` is widened to include 'planning' by `migrate_059` before this script runs.

CREATE TABLE planner_profiles (
    id TEXT PRIMARY KEY CHECK(
        length(id) BETWEEN 1 AND 64 AND id NOT GLOB '*[^A-Za-z0-9_.:-]*'
    ),
    engine TEXT NOT NULL CHECK(engine = 'llama-cpp-completion'),
    runtime_dir TEXT NOT NULL CHECK(length(runtime_dir) BETWEEN 1 AND 4096),
    executable TEXT NOT NULL CHECK(length(executable) BETWEEN 1 AND 256),
    runtime_sha256 TEXT NOT NULL CHECK(
        length(runtime_sha256) = 64 AND runtime_sha256 NOT GLOB '*[^0-9a-f]*'
    ),
    runtime_files INTEGER NOT NULL CHECK(runtime_files BETWEEN 1 AND 1024),
    runtime_bytes INTEGER NOT NULL CHECK(runtime_bytes BETWEEN 1 AND 17179869184),
    model_path TEXT NOT NULL CHECK(length(model_path) BETWEEN 1 AND 4096),
    model_sha256 TEXT NOT NULL CHECK(
        length(model_sha256) = 64 AND model_sha256 NOT GLOB '*[^0-9a-f]*'
    ),
    model_bytes INTEGER NOT NULL CHECK(model_bytes BETWEEN 1 AND 68719476736),
    skill_id TEXT NOT NULL CHECK(
        length(skill_id) BETWEEN 1 AND 64 AND skill_id NOT GLOB '*[^A-Za-z0-9_.:-]*'
    ),
    skill_version TEXT NOT NULL CHECK(
        length(skill_version) BETWEEN 1 AND 32 AND skill_version NOT GLOB '*[^A-Za-z0-9_.:-]*'
    ),
    skill_sha256 TEXT NOT NULL CHECK(
        length(skill_sha256) = 64 AND skill_sha256 NOT GLOB '*[^0-9a-f]*'
    ),
    threads INTEGER NOT NULL CHECK(threads BETWEEN 1 AND 64),
    memory_bytes INTEGER NOT NULL CHECK(memory_bytes BETWEEN 268435456 AND 17179869184),
    wall_ms INTEGER NOT NULL CHECK(wall_ms BETWEEN 1000 AND 60000),
    max_output_bytes INTEGER NOT NULL CHECK(max_output_bytes BETWEEN 256 AND 16384),
    profile_sha256 TEXT NOT NULL CHECK(
        length(profile_sha256) = 64 AND profile_sha256 NOT GLOB '*[^0-9a-f]*'
    ),
    created_ms INTEGER NOT NULL CHECK(created_ms >= 0)
) STRICT;

CREATE TRIGGER planner_profiles_no_update
BEFORE UPDATE ON planner_profiles
BEGIN
    SELECT RAISE(ABORT, 'planner profiles are immutable');
END;

CREATE TRIGGER planner_profiles_no_delete
BEFORE DELETE ON planner_profiles
BEGIN
    SELECT RAISE(ABORT, 'planner profiles are retained');
END;

CREATE TABLE task_plans (
    id TEXT PRIMARY KEY CHECK(
        length(id) BETWEEN 1 AND 64 AND id NOT GLOB '*[^A-Za-z0-9_.:-]*'
    ),
    task_id TEXT NOT NULL REFERENCES tasks(id),
    request_id TEXT NOT NULL CHECK(
        length(request_id) BETWEEN 1 AND 64 AND request_id NOT GLOB '*[^A-Za-z0-9_.:-]*'
    ),
    planner_profile_id TEXT NOT NULL REFERENCES planner_profiles(id),
    profile_sha256 TEXT NOT NULL CHECK(
        length(profile_sha256) = 64 AND profile_sha256 NOT GLOB '*[^0-9a-f]*'
    ),
    skill_id TEXT NOT NULL CHECK(
        length(skill_id) BETWEEN 1 AND 64 AND skill_id NOT GLOB '*[^A-Za-z0-9_.:-]*'
    ),
    skill_sha256 TEXT NOT NULL CHECK(
        length(skill_sha256) = 64 AND skill_sha256 NOT GLOB '*[^0-9a-f]*'
    ),
    scope_sha256 TEXT NOT NULL CHECK(
        length(scope_sha256) = 64 AND scope_sha256 NOT GLOB '*[^0-9a-f]*'
    ),
    max_steps INTEGER NOT NULL CHECK(max_steps BETWEEN 1 AND 16),
    max_calls INTEGER NOT NULL CHECK(max_calls BETWEEN 1 AND 16),
    max_no_progress INTEGER NOT NULL CHECK(max_no_progress BETWEEN 1 AND 4),
    amount_micros INTEGER NOT NULL CHECK(amount_micros = 0),
    generation INTEGER NOT NULL CHECK(generation BETWEEN 1 AND 64),
    state TEXT NOT NULL CHECK(
        state IN (
            'running',
            'completed',
            'partial',
            'abstained',
            'no_progress',
            'cancelled',
            'failed',
            'interrupted'
        )
    ),
    no_progress_streak INTEGER NOT NULL CHECK(no_progress_streak BETWEEN 0 AND 4),
    started_ms INTEGER NOT NULL CHECK(started_ms >= 0),
    completed_ms INTEGER CHECK(completed_ms IS NULL OR completed_ms >= started_ms),
    summary TEXT CHECK(summary IS NULL OR length(CAST(summary AS BLOB)) <= 1024),
    failure TEXT CHECK(failure IS NULL OR length(CAST(failure AS BLOB)) <= 512),
    CHECK(
        (state = 'running' AND completed_ms IS NULL)
        OR (state != 'running' AND completed_ms IS NOT NULL)
    )
) STRICT;

CREATE UNIQUE INDEX one_running_task_plan
    ON task_plans(task_id)
    WHERE state = 'running';

CREATE INDEX task_plans_by_task
    ON task_plans(task_id, started_ms, id);

CREATE TRIGGER task_plans_no_delete
BEFORE DELETE ON task_plans
BEGIN
    SELECT RAISE(ABORT, 'task plans are retained');
END;

CREATE TRIGGER task_plans_terminal_immutable
BEFORE UPDATE ON task_plans
WHEN OLD.state != 'running'
BEGIN
    SELECT RAISE(ABORT, 'terminal task plans are immutable');
END;

CREATE TRIGGER task_plans_identity_immutable
BEFORE UPDATE ON task_plans
WHEN NEW.id != OLD.id
    OR NEW.task_id != OLD.task_id
    OR NEW.request_id != OLD.request_id
    OR NEW.planner_profile_id != OLD.planner_profile_id
    OR NEW.profile_sha256 != OLD.profile_sha256
    OR NEW.skill_id != OLD.skill_id
    OR NEW.skill_sha256 != OLD.skill_sha256
    OR NEW.scope_sha256 != OLD.scope_sha256
    OR NEW.max_steps != OLD.max_steps
    OR NEW.max_calls != OLD.max_calls
    OR NEW.max_no_progress != OLD.max_no_progress
    OR NEW.amount_micros != OLD.amount_micros
    OR NEW.generation != OLD.generation
    OR NEW.started_ms != OLD.started_ms
BEGIN
    SELECT RAISE(ABORT, 'task plan identity is immutable');
END;

CREATE TABLE task_plan_steps (
    plan_id TEXT NOT NULL REFERENCES task_plans(id),
    ordinal INTEGER NOT NULL CHECK(ordinal BETWEEN 1 AND 16),
    generation INTEGER NOT NULL CHECK(generation BETWEEN 1 AND 64),
    request_id TEXT NOT NULL CHECK(
        length(request_id) BETWEEN 1 AND 64 AND request_id NOT GLOB '*[^A-Za-z0-9_.:-]*'
    ),
    context_sha256 TEXT NOT NULL CHECK(
        length(context_sha256) = 64 AND context_sha256 NOT GLOB '*[^0-9a-f]*'
    ),
    state_before_sha256 TEXT NOT NULL CHECK(
        length(state_before_sha256) = 64 AND state_before_sha256 NOT GLOB '*[^0-9a-f]*'
    ),
    state_after_sha256 TEXT NOT NULL CHECK(
        length(state_after_sha256) = 64 AND state_after_sha256 NOT GLOB '*[^0-9a-f]*'
    ),
    proposal_kind TEXT NOT NULL CHECK(
        proposal_kind IN (
            'observe_checkpoint',
            'freeze_evidence',
            'publish_briefing',
            'abstain',
            'done',
            'malformed'
        )
    ),
    proposal_json TEXT NOT NULL CHECK(
        length(CAST(proposal_json AS BLOB)) BETWEEN 2 AND 16384 AND json_valid(proposal_json)
    ),
    validation_outcome TEXT NOT NULL CHECK(
        validation_outcome IN (
            'accepted',
            'refused',
            'abstained',
            'no_progress',
            'malformed',
            'failed'
        )
    ),
    refusal_reason TEXT CHECK(refusal_reason IS NULL OR length(CAST(refusal_reason AS BLOB)) <= 256),
    dispatched_operation TEXT CHECK(
        dispatched_operation IS NULL OR length(CAST(dispatched_operation AS BLOB)) <= 128
    ),
    effect_id TEXT CHECK(effect_id IS NULL OR length(CAST(effect_id AS BLOB)) <= 128),
    recorded_ms INTEGER NOT NULL CHECK(recorded_ms >= 0),
    PRIMARY KEY (plan_id, ordinal)
) STRICT;

CREATE TRIGGER task_plan_steps_no_update
BEFORE UPDATE ON task_plan_steps
BEGIN
    SELECT RAISE(ABORT, 'task plan steps are immutable');
END;

CREATE TRIGGER task_plan_steps_no_delete
BEFORE DELETE ON task_plan_steps
BEGIN
    SELECT RAISE(ABORT, 'task plan steps are retained');
END;

PRAGMA user_version = 59;
