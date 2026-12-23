//! One catalog path: the open library, or the service when that library is busy.

use std::path::Path;

use sigy_service::{
    Error,
    control::{
        self, ClaimOperation, ClaimPage, DirectoryOperation, DvrOperation, ListenView,
        MonitorOperation, MonitorPage, Operation, RecordingOperation, ScheduleOperation, Snapshot,
        TaskOperation, TaskPage,
    },
    library::Library,
    storage::dvr::DvrStatus,
};

use crate::explorer::jobs::{CaptureJob, PageCursors, ScheduleJob, TaskJob};

#[cfg(test)]
use crate::explorer::state::Effect;
use crate::explorer::state::{
    BudgetLine, Desk, DirectoryView, Explorer, Health, Link, PlaybackView, QuotaView,
    RecentPublications, RecordingLine, RefreshView, SearchQuery, StationRow,
};
use crate::explorer::text::sanitize;

const PAGE: u32 = Explorer::page_limit();

#[cfg(test)]
pub(crate) mod random_tests;

pub async fn load_desk(
    directory: &Path,
    query: &SearchQuery,
    observed_ms: i64,
) -> Result<Desk, Error> {
    let (via_status, status) = fetch(directory, Operation::Status {}).await?;
    let (via_radio, radio) = fetch(directory, radio_status()).await?;
    let (via_search, search) = fetch(directory, search_operation(query)).await?;
    let page = search
        .ordered_station_page
        .as_ref()
        .ok_or(Error::Protocol("ordered station page missing"))?;
    if search.directory_catalog.as_ref() != Some(&page.catalog) {
        return Err(Error::Protocol("ordered station catalog mismatch"));
    }
    let (via_quota, quota) = fetch(directory, quota_operation()).await?;
    let (via_records, records) = fetch(directory, recording_operation()).await?;
    let changes = fetch(
        directory,
        Operation::Changes {
            since: None,
            limit: 32,
            allow_truncated: true,
        },
    )
    .await
    .ok()
    .and_then(|(_, snap)| snap.changes);
    let mut desk = assemble(
        via_status || via_radio || via_search || via_quota || via_records,
        observed_ms,
        &status,
        &radio,
        &search,
        &quota,
        &records,
    );
    desk.recent_publications = changes.as_ref().map(recent_publications_from);
    Ok(desk)
}

#[cfg(test)]
pub async fn perform(directory: &Path, model: &mut Explorer, effect: &Effect) -> Result<(), Error> {
    match effect {
        Effect::None
        | Effect::Detach
        | Effect::Play { .. }
        | Effect::PlayRecording { .. }
        | Effect::PlayFinding { .. }
        | Effect::PlayInterval { .. }
        | Effect::PlayRange { .. }
        | Effect::PlayLatest { .. }
        | Effect::HoldRetained
        | Effect::SeekRetained { .. }
        | Effect::StopListen
        | Effect::StopRetained
        | Effect::Fetch(_) => Ok(()),
        Effect::LinkedContext {
            generation,
            id,
            catalog,
        } => {
            let result = fetch(directory, linked_operation(id, catalog)).await;
            adopt_linked(model, *generation, id, catalog, result);
            Ok(())
        }
        Effect::Reload => Box::pin(reload(directory, model)).await,
        Effect::MonitorList => {
            let result = fetch(directory, monitor_operation(MonitorOperation::List {})).await;
            adopt_monitor_list(model, result);
            Ok(())
        }
        Effect::MonitorDetail { id } => {
            adopt_monitor_detail(model, monitor_detail_steps(directory, id).await);
            Ok(())
        }
        Effect::Finding { monitor, finding } => {
            let result = fetch(directory, finding_operation(monitor, finding)).await;
            adopt_finding(model, monitor, finding, result);
            Ok(())
        }
        Effect::FindingOriginal { recording } => {
            let result = fetch(directory, original_operation(recording)).await;
            adopt_original(model, recording, result);
            Ok(())
        }
        Effect::ClaimList => {
            let result = fetch(directory, claim_list_operation()).await;
            adopt_claim_list(model, result);
            Ok(())
        }
        Effect::ClaimShow { id } => {
            let result = fetch(directory, claim_show_operation(id)).await;
            adopt_claim_show(model, id, result);
            Ok(())
        }
        Effect::JobsList
        | Effect::JobCaptureShow { .. }
        | Effect::JobScheduleShow { .. }
        | Effect::JobTaskShow { .. } => perform_job(directory, model, effect).await,
        Effect::NewsLayerLoad => perform_news_layer(directory, model).await,
        Effect::Search(query) => {
            adopt_search(
                model,
                query,
                fetch(directory, search_operation(query)).await,
            );
            Ok(())
        }
        Effect::ExploreRandom(query) => {
            adopt_random(
                model,
                query,
                fetch(directory, random_operation(query)).await,
            );
            Ok(())
        }
        Effect::SetFavorite {
            generation,
            id,
            favorite,
        } => {
            let result = fetch(directory, favorite_operation(id, *favorite)).await;
            adopt_favorite(model, *generation, id, *favorite, result);
            Ok(())
        }
        Effect::ProtectInterval {
            generation,
            id,
            start_us,
            end_us,
        } => {
            let result = fetch(directory, protect_operation(id, *start_us, *end_us)).await;
            adopt_protect(model, *generation, id, *start_us, *end_us, result);
            Ok(())
        }
    }
}

#[cfg(test)]
async fn perform_news_layer(directory: &Path, model: &mut Explorer) -> Result<(), Error> {
    let result = fetch(
        directory,
        Operation::News {
            command: sigy_service::control::NewsOperation::ListSources {},
        },
    )
    .await;
    adopt_news_layer(model, result);
    Ok(())
}

#[cfg(test)]
async fn perform_job(directory: &Path, model: &mut Explorer, effect: &Effect) -> Result<(), Error> {
    match effect {
        Effect::JobsList => {
            let pages = load_jobs(directory, &model.jobs.cursors()).await;
            adopt_jobs_list(model, pages);
            Ok(())
        }
        Effect::JobCaptureShow { id } => {
            let result = fetch(
                directory,
                Operation::Record {
                    command: RecordingOperation::Show { id: id.clone() },
                },
            )
            .await;
            adopt_job_capture_show(model, id, result);
            Ok(())
        }
        Effect::JobScheduleShow { id } => {
            let result = fetch(
                directory,
                Operation::Schedule {
                    command: ScheduleOperation::Show { id: id.clone() },
                },
            )
            .await;
            adopt_job_schedule_show(model, id, result);
            Ok(())
        }
        Effect::JobTaskShow { id } => {
            let result = fetch(
                directory,
                Operation::Task {
                    command: TaskOperation::Show { id: id.clone() },
                },
            )
            .await;
            adopt_job_task_show(model, id, result);
            Ok(())
        }
        _ => Ok(()),
    }
}

#[cfg(test)]
pub fn operations_for(effect: &Effect, model: &Explorer) -> Vec<Operation> {
    match effect {
        Effect::None
        | Effect::Detach
        | Effect::Play { .. }
        | Effect::PlayRecording { .. }
        | Effect::PlayFinding { .. }
        | Effect::PlayInterval { .. }
        | Effect::PlayRange { .. }
        | Effect::PlayLatest { .. }
        | Effect::HoldRetained
        | Effect::SeekRetained { .. }
        | Effect::StopListen
        | Effect::StopRetained
        | Effect::Fetch(_) => Vec::new(),
        Effect::LinkedContext { id, catalog, .. } => vec![Operation::Radio {
            command: DirectoryOperation::Linked {
                id: id.clone(),
                catalog: Some(catalog.clone()),
            },
        }],
        Effect::Search(query) => vec![search_operation(query)],
        Effect::ExploreRandom(query) => vec![random_operation(query)],
        Effect::SetFavorite { id, favorite, .. } => vec![favorite_operation(id, *favorite)],
        Effect::ProtectInterval {
            id,
            start_us,
            end_us,
            ..
        } => vec![protect_operation(id, *start_us, *end_us)],
        Effect::MonitorList => vec![monitor_operation(MonitorOperation::List {})],
        Effect::MonitorDetail { id } => monitor_reads(id, model.now_ms()),
        Effect::Finding { monitor, finding } => vec![finding_operation(monitor, finding)],
        Effect::FindingOriginal { recording } => vec![original_operation(recording)],
        Effect::ClaimList => vec![claim_list_operation()],
        Effect::ClaimShow { id } => vec![claim_show_operation(id)],
        Effect::JobsList => {
            let cursors = model.jobs.cursors();
            vec![
                Operation::Record {
                    command: RecordingOperation::List {
                        after: cursors.captures,
                        limit: u32::try_from(crate::explorer::jobs::PAGE_LIMIT).unwrap_or(16),
                    },
                },
                Operation::Schedule {
                    command: ScheduleOperation::List {
                        after: cursors.schedules,
                        limit: u32::try_from(crate::explorer::jobs::PAGE_LIMIT).unwrap_or(16),
                    },
                },
                Operation::Task {
                    command: TaskOperation::List {
                        after: cursors.tasks,
                        limit: u32::try_from(crate::explorer::jobs::PAGE_LIMIT).unwrap_or(16),
                    },
                },
            ]
        }
        Effect::JobCaptureShow { id } => vec![Operation::Record {
            command: RecordingOperation::Show { id: id.clone() },
        }],
        Effect::JobScheduleShow { id } => vec![Operation::Schedule {
            command: ScheduleOperation::Show { id: id.clone() },
        }],
        Effect::JobTaskShow { id } => vec![Operation::Task {
            command: TaskOperation::Show { id: id.clone() },
        }],
        Effect::NewsLayerLoad => vec![Operation::News {
            command: sigy_service::control::NewsOperation::ListSources {},
        }],
        Effect::Reload => vec![
            Operation::Status {},
            radio_status(),
            search_operation(&model.current_search()),
            quota_operation(),
            recording_operation(),
        ],
    }
}

pub(super) fn monitor_operation(command: MonitorOperation) -> Operation {
    Operation::Monitor { command }
}

pub(super) fn finding_operation(monitor: &str, finding: &str) -> Operation {
    monitor_operation(MonitorOperation::ShowFinding {
        monitor: monitor.into(),
        finding: finding.into(),
    })
}

pub(super) fn claim_list_operation() -> Operation {
    Operation::Claim {
        command: ClaimOperation::List {},
    }
}

pub(super) fn claim_show_operation(id: &str) -> Operation {
    Operation::Claim {
        command: ClaimOperation::Show { id: id.into() },
    }
}

pub(super) fn original_operation(recording: &str) -> Operation {
    Operation::Record {
        command: RecordingOperation::Show {
            id: recording.into(),
        },
    }
}

#[cfg(test)]
fn linked_operation(id: &str, catalog: &sigy_service::control::DirectoryCatalog) -> Operation {
    Operation::Radio {
        command: DirectoryOperation::Linked {
            id: id.to_owned(),
            catalog: Some(catalog.clone()),
        },
    }
}

fn monitor_reads(id: &str, now: i64) -> Vec<Operation> {
    let to_ms = now.max(1);
    let from_ms = to_ms.saturating_sub(86_400_000).max(0);
    vec![
        monitor_operation(MonitorOperation::Show {
            id: id.to_owned(),
            version: None,
        }),
        monitor_operation(MonitorOperation::Coverage {
            id: id.to_owned(),
            from_ms,
            to_ms,
        }),
        monitor_operation(MonitorOperation::Matches {
            id: id.to_owned(),
            from_ms,
            to_ms,
        }),
    ]
}

fn monitor_clock() -> Result<i64, Error> {
    let elapsed = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|_| Error::InvalidInput("system clock"))?;
    i64::try_from(elapsed.as_millis()).map_err(|_| Error::InvalidInput("system clock"))
}

pub(super) async fn monitor_detail_steps(
    directory: &Path,
    id: &str,
) -> Vec<Result<(bool, Snapshot), Error>> {
    let now = match monitor_clock() {
        Ok(now) => now,
        Err(error) => return vec![Err(error)],
    };
    let mut steps = Vec::with_capacity(3);
    for operation in monitor_reads(id, now) {
        match fetch(directory, operation).await {
            Ok(result) => {
                let recognized = matches!(
                    result.1.monitor.as_deref(),
                    Some(
                        MonitorPage::Monitor { .. }
                            | MonitorPage::Coverage { .. }
                            | MonitorPage::Matches { .. }
                    )
                );
                steps.push(Ok(result));
                if !recognized {
                    break;
                }
            }
            Err(error) => {
                steps.push(Err(error));
                break;
            }
        }
    }
    steps
}

pub(super) fn adopt_monitor_detail(
    model: &mut Explorer,
    steps: Vec<Result<(bool, Snapshot), Error>>,
) {
    let mut monitor = None;
    let mut coverage = None;
    let mut matches = None;
    for step in steps {
        let (via_service, snapshot) = match step {
            Ok(result) => result,
            Err(error) => {
                report(model, &error);
                return;
            }
        };
        model.note_link(link_from(via_service, &snapshot));
        match snapshot.monitor.map(|page| *page) {
            Some(MonitorPage::Monitor { monitor: page, .. }) => monitor = Some(page),
            Some(MonitorPage::Coverage { coverage: page }) => coverage = Some(page),
            Some(MonitorPage::Matches { matches: page }) => matches = Some(page),
            _ => {
                model.note_message(
                    "The monitor read returned an unexpected page; previous snapshot kept.",
                );
                return;
            }
        }
    }
    if let (Some(monitor), Some(coverage), Some(matches)) = (monitor, coverage, matches) {
        if model.monitors.load_detail(&monitor, &coverage, &matches) {
            model.note_message(
                "Monitor snapshot loaded. Arrows scroll; Esc returns. No work was admitted.",
            );
        } else {
            model.note_message(
                "The monitor version changed during the read; previous snapshot kept. Enter retries.",
            );
        }
    }
}

pub(super) fn adopt_monitor_list(model: &mut Explorer, result: Result<(bool, Snapshot), Error>) {
    match result {
        Ok((via_service, snapshot)) => {
            model.note_link(link_from(via_service, &snapshot));
            if let Some(MonitorPage::List { ids }) = snapshot.monitor.as_deref() {
                model.monitors.load_ids(ids.clone());
            }
        }
        Err(error) => report(model, &error),
    }
}

pub(super) fn adopt_linked(
    model: &mut Explorer,
    generation: u64,
    id: &str,
    catalog: &sigy_service::control::DirectoryCatalog,
    result: Result<(bool, Snapshot), Error>,
) {
    match result {
        Ok((_, snapshot)) => {
            if snapshot.directory_catalog.as_ref() == Some(catalog)
                && let Some(page) = snapshot.linked_station_context
            {
                model.apply_linked_context(generation, id, catalog, page);
            } else {
                model.fail_linked_context(generation, "missing or mismatched catalog response");
            }
        }
        Err(error) => model.fail_linked_context(generation, &error.to_string()),
    }
}

pub(super) fn adopt_finding(
    model: &mut Explorer,
    monitor: &str,
    finding: &str,
    result: Result<(bool, Snapshot), Error>,
) {
    match result {
        Ok((via_service, snapshot)) => {
            model.note_link(link_from(via_service, &snapshot));
            if let Some(MonitorPage::Finding { finding: page }) = snapshot.monitor.as_deref()
                && model.findings.load(monitor, finding, page)
            {
                model.note_message(
                    "Stored citation read. Arrows scroll; o reads original recording metadata.",
                );
            } else {
                model.note_message("Unexpected finding page; previous citation kept.");
            }
        }
        Err(error) => report(model, &error),
    }
}

pub(super) fn adopt_claim_list(model: &mut Explorer, result: Result<(bool, Snapshot), Error>) {
    match result {
        Ok((via_service, snapshot)) => {
            model.note_link(link_from(via_service, &snapshot));
            if let Some(ClaimPage::List { ids }) = snapshot.claim.as_deref() {
                model.claims.load_ids(ids.clone());
                model.note_message(
                    "Stored claims read. Enter opens one. This page does not create a claim.",
                );
            } else {
                model.note_message("Unexpected claim list; previous claims kept.");
            }
        }
        Err(error) => report(model, &error),
    }
}

pub(super) fn adopt_claim_show(
    model: &mut Explorer,
    id: &str,
    result: Result<(bool, Snapshot), Error>,
) {
    match result {
        Ok((via_service, snapshot)) => {
            model.note_link(link_from(via_service, &snapshot));
            if let Some(ClaimPage::Claim { claim }) = snapshot.claim.as_deref()
                && model.claims.load_claim(id, claim)
            {
                model.note_message(
                    "Claim page read. Arrows scroll. Esc returns to the list. Nothing was written.",
                );
            } else {
                model.note_message("Unexpected claim page; previous claim kept.");
            }
        }
        Err(error) => report(model, &error),
    }
}

pub(super) fn adopt_original(
    model: &mut Explorer,
    recording: &str,
    result: Result<(bool, Snapshot), Error>,
) {
    match result {
        Ok((via_service, snapshot)) => {
            model.note_link(link_from(via_service, &snapshot));
            if let Some(page) = &snapshot.recording_page
                && page.entries.len() == 1
                && page.entries[0].id == recording
                && model.findings.load_original(&page.entries[0])
            {
                model.open_finding_recording(recording_from(&page.entries[0]));
            } else {
                model.note_message("Unexpected recording page; previous citation kept.");
            }
        }
        Err(error) => report(model, &error),
    }
}

pub(super) struct JobsPages {
    pub records: Result<(bool, Snapshot), Error>,
    pub schedules: Result<(bool, Snapshot), Error>,
    pub tasks: Result<(bool, Snapshot), Error>,
    pub task_views: Vec<sigy_service::task::TaskView>,
}

pub(super) async fn load_jobs(directory: &Path, cursors: &PageCursors) -> JobsPages {
    let limit = u32::try_from(crate::explorer::jobs::PAGE_LIMIT).unwrap_or(16);
    let records = fetch(
        directory,
        Operation::Record {
            command: RecordingOperation::List {
                after: cursors.captures.clone(),
                limit,
            },
        },
    )
    .await;
    let schedules = fetch(
        directory,
        Operation::Schedule {
            command: ScheduleOperation::List {
                after: cursors.schedules.clone(),
                limit,
            },
        },
    )
    .await;
    let tasks = fetch(
        directory,
        Operation::Task {
            command: TaskOperation::List {
                after: cursors.tasks.clone(),
                limit,
            },
        },
    )
    .await;
    let task_views = task_views(directory, &tasks).await;
    JobsPages {
        records,
        schedules,
        tasks,
        task_views,
    }
}

async fn task_views(
    directory: &Path,
    tasks: &Result<(bool, Snapshot), Error>,
) -> Vec<sigy_service::task::TaskView> {
    let Ok((_, snapshot)) = tasks else {
        return Vec::new();
    };
    let Some(TaskPage::List { ids, .. }) = snapshot.task.as_deref() else {
        return Vec::new();
    };
    let mut views = Vec::new();
    for id in ids.iter().take(crate::explorer::jobs::PAGE_LIMIT) {
        let Ok((_, shown)) = fetch(
            directory,
            Operation::Task {
                command: TaskOperation::Show { id: id.clone() },
            },
        )
        .await
        else {
            continue;
        };
        if let Some(TaskPage::Task { task, .. }) = shown.task.as_deref() {
            views.push(task.as_ref().clone());
        }
    }
    views
}

fn keep_jobs_snapshot(model: &mut Explorer) {
    model.jobs.mark_disconnected();
    model.note_message("Jobs read failed. The last snapshot stays. r retries.");
}

pub(super) fn adopt_jobs_list(model: &mut Explorer, pages: JobsPages) {
    let directory = model.explicit_data_dir().map(str::to_owned);
    let Ok((via_records, records)) = pages.records else {
        keep_jobs_snapshot(model);
        return;
    };
    let Ok((via_schedules, schedules)) = pages.schedules else {
        keep_jobs_snapshot(model);
        return;
    };
    let Ok((via_tasks, tasks)) = pages.tasks else {
        keep_jobs_snapshot(model);
        return;
    };
    let link = link_from(via_records || via_schedules || via_tasks, &records);
    let Some(record_page) = records.recording_page else {
        keep_jobs_snapshot(model);
        return;
    };
    let Some(schedule_page) = schedules.schedule else {
        keep_jobs_snapshot(model);
        return;
    };
    let Some(TaskPage::List { ids, next_after }) = tasks.task.map(|page| *page) else {
        keep_jobs_snapshot(model);
        return;
    };
    model.note_link(link);
    let captures = record_page
        .entries
        .iter()
        .map(|record| capture_job(record, directory.as_deref()))
        .collect();
    let schedule_rows = schedule_page
        .rules
        .iter()
        .map(|rule| schedule_job(rule, directory.as_deref()))
        .collect();
    let task_rows = ids
        .iter()
        .map(|id| {
            let view = pages.task_views.iter().find(|view| view.id == *id);
            task_job(id, view, directory.as_deref())
        })
        .collect();
    let capture_next = record_page.next_after;
    let schedule_next = schedule_page.next_after;
    model
        .jobs
        .load_data(captures, schedule_rows, task_rows, model.now_ms());
    model
        .jobs
        .commit_page(capture_next, schedule_next, next_after);
}

fn capture_job(
    record: &sigy_service::storage::dvr::Recording,
    directory: Option<&str>,
) -> CaptureJob {
    CaptureJob {
        id: record.id.clone(),
        source: record.source_revision.clone(),
        elapsed_seconds: record
            .decoded_microseconds
            .map_or(0, |microseconds| microseconds / 1_000_000),
        bound_seconds: record.duration_seconds,
        max_bytes: record.maximum_bytes,
        running: matches!(
            record.state.as_str(),
            "scheduled" | "starting" | "running" | "retrying" | "stopping"
        ),
        management_cmd: manage(directory, "record show", &record.id),
    }
}

fn schedule_job(
    rule: &sigy_service::control::ScheduleRuleView,
    directory: Option<&str>,
) -> ScheduleJob {
    let clock = format!("{:02}:{:02}", rule.hour, rule.minute);
    let rule_time = match rule.recurrence.as_str() {
        "once" => format!("once {}", rule.civil_date.as_deref().unwrap_or("unknown")),
        "weekly" => format!(
            "weekly {} {clock}",
            rule.weekday.as_deref().unwrap_or("unknown")
        ),
        other => format!("{other} {clock}"),
    };
    ScheduleJob {
        id: rule.id.clone(),
        source: rule.source_revision.clone(),
        zone: rule.zone.clone(),
        rule_time,
        management_cmd: manage(directory, "schedule show", &rule.id),
    }
}

fn task_job(
    id: &str,
    view: Option<&sigy_service::task::TaskView>,
    directory: Option<&str>,
) -> TaskJob {
    let (goal, scope_window, state_or_checkpoint) = view.map_or_else(
        || {
            (
                String::new(),
                "scope unread".to_owned(),
                "checkpoint unread".to_owned(),
            )
        },
        |task| {
            let state = task.latest_checkpoint.as_ref().map_or_else(
                || format!("checkpoint {}", task.checkpoint),
                |checkpoint| format!("checkpoint {}", checkpoint.ordinal),
            );
            (
                task.spec.goal.clone(),
                format!(
                    "{} to {}",
                    super::globe::utc_label(task.spec.from_ms),
                    super::globe::utc_label(task.spec.to_ms)
                ),
                state,
            )
        },
    );
    TaskJob {
        id: id.to_owned(),
        goal,
        scope_window,
        state_or_checkpoint,
        management_cmd: manage(directory, "task show", id),
    }
}

fn manage(directory: Option<&str>, verb: &str, id: &str) -> String {
    sigy_service::guidance::with_data_dir(
        &format!("sigy {verb} {}", sigy_service::guidance::shell_quote(id)),
        directory,
    )
}

pub(super) fn adopt_news_layer(model: &mut Explorer, result: Result<(bool, Snapshot), Error>) {
    match result {
        Ok((_, snapshot)) => {
            let Some(news) = snapshot.news else {
                model.fail_news_layer("News layer unavailable.");
                return;
            };
            let markers = news
                .sources
                .into_iter()
                .map(|src| {
                    let coordinates =
                        src.coverage
                            .lat_e5
                            .zip(src.coverage.lon_e5)
                            .map(|(lat, lon)| super::state::Coordinates {
                                latitude: f64::from(lat) / 100_000.0,
                                longitude: f64::from(lon) / 100_000.0,
                            });
                    super::state::NewsGlobeMarker {
                        id: src.id,
                        name: src.name,
                        country_code: src.coverage.country_code,
                        city: src.coverage.city,
                        coordinates,
                        geo_origin: src.coverage.geo_origin,
                    }
                })
                .collect();
            model.load_news_markers(markers);
        }
        Err(error) => report(model, &error),
    }
}

pub(super) fn adopt_job_capture_show(
    model: &mut Explorer,
    id: &str,
    result: Result<(bool, Snapshot), Error>,
) {
    match result {
        Ok((via_service, snapshot)) => {
            model.note_link(link_from(via_service, &snapshot));
            if let Some(page) = snapshot.recording_page
                && let Some(record) = page.entries.into_iter().find(|r| r.id == id)
            {
                model.jobs.load_capture_detail(record);
            }
        }
        Err(error) => report(model, &error),
    }
}

pub(super) fn adopt_job_schedule_show(
    model: &mut Explorer,
    id: &str,
    result: Result<(bool, Snapshot), Error>,
) {
    match result {
        Ok((via_service, snapshot)) => {
            model.note_link(link_from(via_service, &snapshot));
            if let Some(page) = snapshot.schedule
                && let Some(rule) = page.rules.into_iter().find(|r| r.id == id)
            {
                model.jobs.load_schedule_detail(rule, page.occurrences);
            }
        }
        Err(error) => report(model, &error),
    }
}

pub(super) fn adopt_job_task_show(
    model: &mut Explorer,
    id: &str,
    result: Result<(bool, Snapshot), Error>,
) {
    match result {
        Ok((via_service, snapshot)) => {
            model.note_link(link_from(via_service, &snapshot));
            if let Some(task_page) = snapshot.task
                && let TaskPage::Task { task, .. } = *task_page
                && task.id == id
            {
                model.jobs.load_task_detail(*task);
            }
        }
        Err(error) => report(model, &error),
    }
}

pub(super) fn adopt_favorite(
    model: &mut Explorer,
    generation: u64,
    id: &str,
    saved: bool,
    result: Result<(bool, Snapshot), Error>,
) {
    match result {
        Ok((via_service, snapshot)) => {
            let Some(catalog) = &snapshot.directory_catalog else {
                let _ = model.fail_favorite(generation, "Favorite reply omitted catalog identity; previous rows kept. g rereads cached page 1.");
                return;
            };
            if model.apply_ordered_favorite(
                generation,
                id,
                saved,
                snapshot.directory.as_ref().map(directory_status),
                catalog,
            ) {
                model.note_link(link_from(via_service, &snapshot));
            }
        }
        Err(error) => {
            if model.fail_favorite(generation, &error.to_string()) {
                report(model, &error);
            }
        }
    }
}

pub(super) fn adopt_protect(
    model: &mut Explorer,
    generation: u64,
    id: &str,
    start_us: u64,
    end_us: u64,
    result: Result<(bool, Snapshot), Error>,
) {
    if !model.take_protect(generation) {
        return;
    }
    match result {
        Ok((via_service, snapshot)) => match listed_hold(&snapshot, id, start_us, end_us) {
            Ok(ordinal) => {
                let Some(record) = snapshot
                    .recording_page
                    .as_ref()
                    .and_then(|page| page.entries.first())
                else {
                    model.note_message(
                        "Unexpected recording page. The previous view was kept. Capture keeps running.",
                    );
                    return;
                };
                let line = recording_from(record);
                if model.install_protected_recording(line) {
                    model.note_link(link_from(via_service, &snapshot));
                    model.note_message(&format!(
                        "Hold {ordinal} recorded on [{start_us}, {end_us}). Capture keeps running. Another confirmation records another hold."
                    ));
                }
            }
            Err(message) => model.note_message(message),
        },
        Err(error) => report(model, &error),
    }
}

fn listed_hold(
    snapshot: &Snapshot,
    id: &str,
    start_us: u64,
    end_us: u64,
) -> Result<u32, &'static str> {
    let Some(page) = snapshot.recording_page.as_ref() else {
        return Err(
            "Unexpected recording page. The previous view was kept. Capture keeps running.",
        );
    };
    if page.entries.len() != 1 || page.entries[0].id != id {
        return Err(
            "Unexpected recording page. The previous view was kept. Capture keeps running.",
        );
    }
    page.entries[0]
        .holds
        .iter()
        .rev()
        .find(|hold| hold.start_us == start_us && hold.end_us == end_us)
        .map(|hold| hold.ordinal)
        .ok_or("Hold reply did not list that interval. The previous recording view was kept. Capture keeps running.")
}

#[cfg(test)]
async fn reload(directory: &Path, model: &mut Explorer) -> Result<(), Error> {
    if let Ok(now) = super::now_ms() {
        model.tick_clock(now);
    }
    match Box::pin(load_desk(
        directory,
        &model.current_search(),
        model.now_ms(),
    ))
    .await
    {
        Ok(desk) => model.apply_desk(desk),
        Err(error) => report(model, &error),
    }
    Ok(())
}

pub(super) fn adopt_search(
    model: &mut Explorer,
    query: &SearchQuery,
    result: Result<(bool, Snapshot), Error>,
) -> bool {
    match result {
        Ok((via_service, snapshot)) => {
            let Some(page) = snapshot.ordered_station_page.as_ref() else {
                let _ = model.fail_search(
                    query.generation,
                    "The search returned no page; the previous list is kept.",
                );
                return false;
            };
            if snapshot.directory_catalog.as_ref() != Some(&page.catalog) {
                let _ = model.fail_search(
                    query.generation,
                    "Catalog metadata disagrees; the previous list is kept.",
                );
                return false;
            }
            if model.apply_ordered_search(
                query.generation,
                rows_from(page),
                directory_from(&snapshot, model),
                page.next_after.clone(),
                &page.catalog,
            ) {
                model.note_link(link_from(via_service, &snapshot));
                return true;
            }
        }
        Err(error) => {
            if model.fail_search(query.generation, &error.to_string()) {
                report(model, &error);
            }
        }
    }
    false
}

pub(super) async fn fetch(
    directory: &Path,
    operation: Operation,
) -> Result<(bool, Snapshot), Error> {
    match Library::open(directory, false) {
        Ok(mut library) => {
            let snapshot = control::apply_library(&mut library, operation)?;
            drop(library);
            Ok((false, snapshot))
        }
        Err(Error::LibraryBusy) => Ok((true, control::request(directory, operation).await?)),
        Err(error) => Err(error),
    }
}

pub(super) fn report(model: &mut Explorer, error: &Error) {
    let message = error.to_string();
    if message.contains("ordered station cursor scope changed") {
        model.note_cursor_changed();
        return;
    }
    if lost(error) {
        model.note_disconnect(model.now_ms(), &message);
    } else {
        model.note_message(&message);
    }
}

fn lost(error: &Error) -> bool {
    matches!(
        error,
        Error::Io(_) | Error::Timeout | Error::ServiceStopped | Error::Protocol(_) | Error::Json(_)
    )
}

fn assemble(
    via_service: bool,
    observed_ms: i64,
    status: &Snapshot,
    radio: &Snapshot,
    search: &Snapshot,
    quota: &Snapshot,
    records: &Snapshot,
) -> Desk {
    let stations = search
        .ordered_station_page
        .as_ref()
        .map_or_default(rows_from);
    let next_after = search
        .ordered_station_page
        .as_ref()
        .and_then(|page| page.next_after.clone());
    Desk {
        link: link_from(via_service, records)
            .service()
            .or_else(|| link_from(via_service, search).service())
            .or_else(|| link_from(via_service, status).service())
            .unwrap_or(if via_service {
                Link::Disconnected
            } else {
                Link::LocalCatalog
            }),
        observed_ms,
        schema_version: status.schema_version,
        sqlite_version: status.sqlite_version.clone(),
        provider_dispatch_available: status.provider_dispatch_available,
        budgets: status
            .budgets
            .iter()
            .map(|budget| BudgetLine {
                scope: sanitize(&budget.scope, 64),
                limit_usd: budget.limit_usd.clone(),
                settled_usd: budget.settled_usd.clone(),
                reserved_usd: budget.reserved_usd.clone(),
                available_usd: budget.available_usd.clone(),
                frozen: budget.frozen,
            })
            .collect(),
        captures_active: status.captures.active,
        captures_scheduled: status.captures.scheduled,
        captures_interrupted: status.captures.interrupted,
        captures_terminal: status.captures.terminal,
        dispatch_available: status.captures.dispatch_available,
        dispatch_unavailable_reason: status.captures.dispatch_unavailable_reason,
        directory: search
            .directory
            .as_ref()
            .map(directory_status)
            .or_else(|| radio.directory.as_ref().map(directory_status)),
        stations,
        next_after,
        catalog: search
            .ordered_station_page
            .as_ref()
            .map(|page| page.catalog.clone()),
        quota: quota.dvr.as_ref().map(quota_from),
        recordings: records
            .recording_page
            .as_ref()
            .map_or_default(|page| page.entries.iter().map(recording_from).collect()),
        playback: records
            .listen
            .as_ref()
            .or(search.listen.as_ref())
            .map(playback_from),
        recent_publications: None,
    }
}

fn recent_publications_from(
    page: &sigy_service::storage::publication_log::ChangesPage,
) -> RecentPublications {
    RecentPublications {
        total: page.entries.len(),
        counts_by_kind: page
            .counts_by_kind
            .iter()
            .map(|(kind, count)| (sanitize(kind, 64), *count))
            .collect(),
        latest_cursor: sanitize(&page.latest_cursor, 96),
        truncated: page.truncated,
    }
}

fn link_from(via_service: bool, snapshot: &Snapshot) -> Link {
    if let Some(service) = &snapshot.service {
        Link::Service {
            process_id: service.process_id,
            stopping: service.stopping,
        }
    } else if via_service {
        Link::Disconnected
    } else {
        Link::LocalCatalog
    }
}

impl Link {
    fn service(self) -> Option<Self> {
        match self {
            Self::Service { .. } => Some(self),
            Self::LocalCatalog | Self::Disconnected => None,
        }
    }
}

fn directory_from(snapshot: &Snapshot, model: &Explorer) -> DirectoryView {
    snapshot.directory.as_ref().map_or(
        model
            .directory()
            .filter(|_| {
                model
                    .directory_catalog()
                    .zip(snapshot.directory_catalog.as_ref())
                    .is_some_and(|(known, incoming)| {
                        known.namespace == incoming.namespace
                            && known.comparison == incoming.comparison
                    })
            })
            .cloned()
            .unwrap_or(DirectoryView {
                cached_stations: 0,
                maximum_stations: 0,
                favorite_stations: 0,
                refresh: None,
            }),
        directory_status,
    )
}

fn directory_status(status: &sigy_service::storage::discovery::DirectoryStatus) -> DirectoryView {
    let refresh = status.latest_refresh.as_ref().map(|refresh| RefreshView {
        id: sanitize(&refresh.id, 64),
        state: sanitize(&refresh.state, 32),
        accepted: refresh.accepted,
        skipped: refresh.skipped,
        failure: refresh
            .failure
            .as_deref()
            .map(|detail| sanitize(detail, 120)),
    });
    DirectoryView {
        cached_stations: status.cached_stations,
        maximum_stations: status.maximum_stations,
        favorite_stations: status.favorite_stations,
        refresh,
    }
}

fn rows_from(page: &sigy_service::control::OrderedStationPage) -> Vec<StationRow> {
    page.entries
        .iter()
        .map(|station| {
            row_from(
                station,
                page.favorite_ids.iter().any(|id| id == &station.id),
            )
        })
        .collect()
}

fn row_from(station: &sigy_service::discovery::Station, favorite: bool) -> StationRow {
    StationRow {
        id: station.id.clone(),
        name: sanitize(&station.name, 80),
        favorite,
        directory_health: match station.last_check_ok {
            Some(true) => Health::Succeeded,
            Some(false) => Health::Failed,
            None => Health::Unknown,
        },
        directory_languages: sanitize(&station.languages.join(", "), 80),
        observed_ms: station.observed_ms,
        hls: station.hls,
        coordinates: match (station.latitude, station.longitude) {
            (Some(latitude), Some(longitude)) => Some(super::state::Coordinates {
                latitude,
                longitude,
            }),
            _ => None,
        },
        metadata: Some(station.clone()),
    }
}

pub(super) fn random_operation(query: &SearchQuery) -> Operation {
    Operation::Radio {
        command: DirectoryOperation::Explore {
            filter: query.filter.clone(),
            favorites_only: query.favorites_only,
        },
    }
}

pub(super) fn adopt_random(
    model: &mut Explorer,
    query: &SearchQuery,
    result: Result<(bool, Snapshot), Error>,
) -> bool {
    match result {
        Ok((via_service, snapshot)) => {
            let Some(result) = snapshot.random_station.as_ref() else {
                let _ = model.fail_search(
                    query.generation,
                    "Random station result missing; previous selection kept.",
                );
                return false;
            };
            if snapshot.directory_catalog.as_ref() != Some(&result.catalog) {
                let _ = model.fail_search(
                    query.generation,
                    "Random station catalog mismatch; previous selection kept.",
                );
                return false;
            }
            let rows = result
                .station
                .iter()
                .map(|station| row_from(station, result.favorite))
                .collect();
            if model.apply_random_station(
                query.generation,
                result,
                rows,
                directory_from(&snapshot, model),
            ) {
                model.note_link(link_from(via_service, &snapshot));
                return true;
            }
        }
        Err(error) => {
            if model.fail_search(query.generation, &error.to_string()) {
                report(model, &error);
            }
        }
    }
    false
}

fn quota_from(status: &DvrStatus) -> QuotaView {
    QuotaView {
        quota: status.quota_bytes,
        charged: status.charged_bytes,
        reserved: status.reserved_bytes,
        available: status.available_bytes,
    }
}

fn recording_from(record: &sigy_service::storage::dvr::Recording) -> RecordingLine {
    let (hold_total, shown_holds) = super::state::shown_holds(&record.holds);
    RecordingLine {
        id: record.id.clone(),
        source_revision: sanitize(&record.source_revision, 64),
        state: sanitize(&record.state, 32),
        storage_state: sanitize(&record.storage_state, 32),
        format: record.format.as_deref().map(|format| sanitize(format, 16)),
        timeline: super::timeline::Timeline::from_recording(record),
        seal: super::state::SealMap::from_recording(record),
        hold_total,
        shown_holds,
    }
}

pub(super) fn playback_from(listen: &ListenView) -> PlaybackView {
    PlaybackView {
        id: sanitize(&listen.id, 64),
        state: sanitize(&listen.state, 32),
        format: listen.format.as_deref().map(|format| sanitize(format, 16)),
        source_revision: sanitize(&listen.source_revision, 64),
        failure: listen
            .failure
            .as_deref()
            .map(|detail| sanitize(detail, 120)),
        started_ms: listen.started_ms,
        completed_ms: listen.completed_ms,
    }
}

fn radio_status() -> Operation {
    Operation::Radio {
        command: DirectoryOperation::Status {},
    }
}

pub(super) fn search_operation(query: &SearchQuery) -> Operation {
    Operation::Radio {
        command: DirectoryOperation::SearchOrdered {
            filter: query.filter.clone(),
            favorites_only: query.favorites_only,
            after: query.after.clone(),
            limit: PAGE,
        },
    }
}

pub(super) fn favorite_operation(id: &str, favorite: bool) -> Operation {
    Operation::Radio {
        command: DirectoryOperation::SetFavorite {
            id: id.to_owned(),
            favorite,
        },
    }
}

pub(super) fn protect_operation(id: &str, start_us: u64, end_us: u64) -> Operation {
    Operation::Record {
        command: RecordingOperation::Hold {
            id: id.to_owned(),
            start_us,
            end_us,
        },
    }
}

fn quota_operation() -> Operation {
    Operation::Dvr {
        command: DvrOperation::Status {},
    }
}

fn recording_operation() -> Operation {
    Operation::Record {
        command: RecordingOperation::List {
            after: None,
            limit: PAGE,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::{favorite_operation, operations_for, protect_operation, search_operation};
    use crate::explorer::state::{Effect, Explorer, Modes, SearchQuery};
    use sigy_service::control::{
        ClaimOperation, DirectoryOperation, DvrOperation, MonitorOperation, Operation,
        RecordingOperation,
    };
    use sigy_service::discovery::StationFilter;

    fn model() -> Explorer {
        Explorer::new(
            Modes {
                reduced_motion: true,
                linear: true,
                monochrome: true,
                emphasis: crate::explorer::state::Emphasis::Standard,
            },
            0,
        )
    }

    fn forbidden_stage_op(operation: &Operation) -> Option<bool> {
        use sigy_service::control::{
            AnomalyOperation, CryptoOperation, KnowledgeOperation, MusicOperation, NewsOperation,
            SignalOperation, StorageOperation, WorkbenchOperation, WorkerOperation,
        };
        Some(match operation {
            Operation::Storage { command } => !matches!(
                command,
                StorageOperation::Placement {} | StorageOperation::ProjectionStatus {}
            ),
            Operation::Knowledge { command } => !matches!(
                command,
                KnowledgeOperation::TopicProjection { .. } | KnowledgeOperation::ShowContext { .. }
            ),
            Operation::Worker { command } => !matches!(
                command,
                WorkerOperation::Status {}
                    | WorkerOperation::List {}
                    | WorkerOperation::MemoStats {}
            ),
            Operation::News { command } => !matches!(
                command,
                NewsOperation::ListSources {}
                    | NewsOperation::ShowSource { .. }
                    | NewsOperation::ListItems { .. }
                    | NewsOperation::ShowItem { .. }
                    | NewsOperation::MatchPassages { .. }
                    | NewsOperation::ListTranslations { .. }
                    | NewsOperation::ShowFinding { .. }
                    | NewsOperation::ListFindings { .. }
                    | NewsOperation::ListGeoInferences { .. }
                    | NewsOperation::Corroborate { .. }
            ),
            Operation::Music { command } => !matches!(
                command,
                MusicOperation::ListObservations { .. } | MusicOperation::WeeklyReport { .. }
            ),
            Operation::Signal { command } => !matches!(
                command,
                SignalOperation::ListArtifacts { .. }
                    | SignalOperation::ShowArtifact { .. }
                    | SignalOperation::ListBands {}
                    | SignalOperation::InspectLoraFrame { .. }
                    | SignalOperation::RenderWaterfall { .. }
                    | SignalOperation::RfiCheck { .. }
            ),
            Operation::Anomaly { command } => !matches!(
                command,
                AnomalyOperation::Status {} | AnomalyOperation::List { .. }
            ),
            Operation::Workbench { command } => !matches!(
                command,
                WorkbenchOperation::MorseEncode { .. }
                    | WorkbenchOperation::MorseDecode { .. }
                    | WorkbenchOperation::EnigmaTrace { .. }
                    | WorkbenchOperation::ListChallenges { .. }
                    | WorkbenchOperation::ListLessons {}
                    | WorkbenchOperation::GetGuidance {}
            ),
            Operation::Crypto { command } => !matches!(
                command,
                CryptoOperation::ListProfiles {}
                    | CryptoOperation::ListKeys { .. }
                    | CryptoOperation::VerifyDemo { .. }
            ),
            _ => return None,
        })
    }

    fn forbidden(operation: &Operation) -> bool {
        if let Some(flag) = forbidden_stage_op(operation) {
            return flag;
        }
        match operation {
            Operation::Stop {}
            | Operation::Listen { .. }
            | Operation::Retained { .. }
            | Operation::Playback { .. }
            | Operation::Podcast { .. }
            | Operation::Schedule { .. }
            | Operation::Analysis { .. }
            | Operation::Provider { .. }
            | Operation::SetBudget { .. }
            | Operation::RegisterSource { .. }
            | Operation::Playlist { .. }
            | Operation::SourceMaintenance { .. }
            | Operation::Diagnostics { .. }
            | Operation::Task { .. } => true,
            Operation::Claim { command } => !matches!(
                command,
                ClaimOperation::List {} | ClaimOperation::Show { .. }
            ),
            Operation::Monitor { command } => !matches!(
                command,
                MonitorOperation::List {}
                    | MonitorOperation::Show { .. }
                    | MonitorOperation::Coverage { .. }
                    | MonitorOperation::Matches { .. }
                    | MonitorOperation::ShowFinding { .. }
            ),
            Operation::Record { command } => !matches!(
                command,
                RecordingOperation::List { .. }
                    | RecordingOperation::Show { .. }
                    | RecordingOperation::Hold { .. }
            ),
            Operation::Radio { command } => !matches!(
                command,
                DirectoryOperation::Status {}
                    | DirectoryOperation::Linked { .. }
                    | DirectoryOperation::SearchOrdered { .. }
                    | DirectoryOperation::SetFavorite { .. }
            ),
            Operation::Dvr { command } => !matches!(command, DvrOperation::Status {}),
            Operation::Storage { .. }
            | Operation::Knowledge { .. }
            | Operation::Worker { .. }
            | Operation::News { .. }
            | Operation::Music { .. }
            | Operation::Signal { .. }
            | Operation::Anomaly { .. }
            | Operation::Workbench { .. }
            | Operation::Crypto { .. } => unreachable!("handled above"),
            Operation::Status {}
            | Operation::ListSources { .. }
            | Operation::ShowSource { .. }
            | Operation::Doctor {}
            | Operation::Events { .. }
            | Operation::Changes { .. } => false,
        }
    }

    #[test]
    fn explorer_effects_use_existing_reads_and_favorite_only() {
        let explorer = model();
        let search = Effect::Search(SearchQuery {
            generation: 2,
            filter: StationFilter {
                name: "navajo".into(),
                ..StationFilter::default()
            },
            favorites_only: true,
            after: None,
        });
        let favorite = Effect::SetFavorite {
            generation: 1,
            id: "station".into(),
            favorite: true,
        };
        for effect in [
            Effect::None,
            Effect::Detach,
            search,
            favorite,
            Effect::Reload,
            Effect::MonitorList,
            Effect::MonitorDetail { id: "news".into() },
            Effect::Finding {
                monitor: "news".into(),
                finding: "one".into(),
            },
            Effect::FindingOriginal {
                recording: "rec".into(),
            },
            Effect::ClaimList,
            Effect::ClaimShow { id: "dam".into() },
            Effect::Play {
                station: "station".into(),
            },
            Effect::PlayRecording {
                id: "rec".into(),
                request: "reader-1".into(),
            },
            Effect::PlayFinding {
                monitor: "news".into(),
                finding: "one".into(),
                request: "reader-2".into(),
                recording: "rec".into(),
                start_us: 100,
                end_us: 900,
            },
            Effect::PlayInterval {
                id: "rec".into(),
                request: "reader-3".into(),
                start_us: 0,
                end_us: 5_000_000,
            },
            Effect::HoldRetained,
            Effect::SeekRetained { forward: true },
            Effect::StopListen,
            Effect::StopRetained,
            Effect::LinkedContext {
                generation: 1,
                id: "00000000-0000-0000-0000-000000000001".into(),
                catalog: sigy_service::control::DirectoryCatalog {
                    namespace: "a".repeat(32),
                    revision: 1,
                    comparison: "fixture".into(),
                },
            },
        ] {
            for operation in operations_for(&effect, &explorer) {
                assert!(!forbidden(&operation), "{operation:?}");
            }
        }
        assert!(matches!(
            search_operation(&SearchQuery {
                generation: 1,
                filter: StationFilter {
                    name: "navajo".into(),
                    ..StationFilter::default()
                },
                favorites_only: false,
                after: None,
            }),
            Operation::Radio {
                command: DirectoryOperation::SearchOrdered { .. }
            }
        ));
        assert!(matches!(
            favorite_operation("station", false),
            Operation::Radio {
                command: DirectoryOperation::SetFavorite {
                    favorite: false,
                    ..
                }
            }
        ));
    }

    #[test]
    fn latest_interval_play_dispatches_no_catalog_command() {
        let explorer = model();
        let effect = Effect::PlayLatest {
            id: "rec".into(),
            request: "reader-1".into(),
            start_us: 5_000_000,
        };
        assert!(operations_for(&effect, &explorer).is_empty());
    }

    #[test]
    fn interval_hold_is_one_existing_record_command() {
        let explorer = model();
        let effect = Effect::ProtectInterval {
            generation: 1,
            id: "rec".into(),
            start_us: 0,
            end_us: 5_000_000,
        };
        for operation in operations_for(&effect, &explorer) {
            assert!(!forbidden(&operation), "{operation:?}");
        }
        assert!(matches!(
            protect_operation("rec", 5_000_000, 9_000_000),
            Operation::Record {
                command: RecordingOperation::Hold {
                    start_us: 5_000_000,
                    end_us: 9_000_000,
                    ..
                }
            }
        ));
    }

    #[test]
    fn reload_reads_the_page_on_screen_with_the_existing_cursor() {
        use crate::explorer::state::{DirectoryView, Key, Link};
        let mut explorer = model();
        explorer.note_link(Link::LocalCatalog);
        let directory = DirectoryView {
            cached_stations: 40,
            maximum_stations: 10_000,
            favorite_stations: 0,
            refresh: None,
        };
        for after in [None, Some("cursor-1")] {
            let Effect::Search(query) = explorer.handle(if after.is_none() {
                Key::Char('v')
            } else {
                Key::Char('n')
            }) else {
                panic!("a page request is a search");
            };
            assert!(explorer.apply_search(
                query.generation,
                Vec::new(),
                directory.clone(),
                Some("cursor-1".into())
            ));
        }
        let reload = operations_for(&Effect::Reload, &explorer);
        assert!(reload.iter().any(|operation| matches!(
            operation,
            Operation::Radio {
                command: DirectoryOperation::SearchOrdered { after: Some(after), favorites_only: true, .. }
            } if after == "cursor-1"
        )));
        assert!(reload.iter().all(|operation| !forbidden(operation)));
    }

    #[tokio::test]
    async fn replacement_catalog_cannot_inherit_previous_directory_statistics()
    -> Result<(), Box<dyn std::error::Error>> {
        let directory = tempfile::tempdir()?;
        drop(sigy_service::library::Library::open(
            directory.path(),
            true,
        )?);
        let mut explorer = model();
        explorer.apply_desk(
            Box::pin(super::load_desk(
                directory.path(),
                &explorer.current_search(),
                0,
            ))
            .await?,
        );
        let (_, mut snapshot) = super::fetch(
            directory.path(),
            super::search_operation(&explorer.current_search()),
        )
        .await?;
        assert!(snapshot.directory.is_none());
        assert_eq!(
            super::directory_from(&snapshot, &explorer).maximum_stations,
            10_000
        );
        let Some(catalog) = &mut snapshot.directory_catalog else {
            panic!("catalog");
        };
        catalog.namespace = if catalog.namespace == "a".repeat(32) {
            "b".repeat(32)
        } else {
            "a".repeat(32)
        };
        assert_eq!(
            super::directory_from(&snapshot, &explorer).maximum_stations,
            0
        );
        snapshot.directory_catalog = None;
        assert_eq!(
            super::directory_from(&snapshot, &explorer).maximum_stations,
            0
        );
        Ok(())
    }

    #[tokio::test]
    async fn actual_cache_reads_apply_filters_and_validation_failure_ends_pending_state()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::explorer::state::{Key, Link};
        let directory = tempfile::tempdir()?;
        drop(sigy_service::library::Library::open(
            directory.path(),
            true,
        )?);
        let mut explorer = model();
        explorer.note_link(Link::LocalCatalog);
        let desk = Box::pin(super::load_desk(
            directory.path(),
            &explorer.current_search(),
            0,
        ))
        .await?;
        explorer.apply_desk(desk);
        let previous_directory = explorer.directory().cloned();
        explorer.handle(Key::Char('F'));
        explorer.handle(Key::Tab);
        explorer.handle(Key::Paste("ca".into()));
        let Effect::Search(query) = explorer.handle(Key::Enter) else {
            panic!("valid filters read cache");
        };
        super::perform(directory.path(), &mut explorer, &Effect::Search(query)).await?;
        assert_eq!(explorer.current_search().filter.country, "CA");
        assert_eq!(explorer.directory().cloned(), previous_directory);
        assert!(!explorer.search.pending());
        explorer.handle(Key::ClearInput);
        explorer.handle(Key::Paste("fr".into()));
        let Effect::Search(mut invalid) = explorer.handle(Key::Enter) else {
            panic!("next valid draft reads");
        };
        invalid.filter.country = "France".into();
        super::perform(directory.path(), &mut explorer, &Effect::Search(invalid)).await?;
        assert_eq!(explorer.current_search().filter.country, "CA");
        assert_eq!(explorer.search.draft.filter.country, "fr");
        assert!(!explorer.search.pending());
        assert!(explorer.search.failed);
        assert_eq!(explorer.link(), &Link::LocalCatalog);
        let (_, status) = super::fetch(directory.path(), Operation::Status {}).await?;
        assert_eq!(status.captures.active, 0);
        assert_eq!(status.captures.scheduled, 0);
        assert!(explorer.playback().is_none());
        Ok(())
    }

    #[tokio::test]
    async fn failed_finding_reads_preserve_citation_and_admit_nothing()
    -> Result<(), Box<dyn std::error::Error>> {
        let directory = tempfile::tempdir()?;
        drop(sigy_service::library::Library::open(
            directory.path(),
            true,
        )?);
        let mut explorer = model();
        let finding = crate::explorer::finding::fixture();
        assert!(explorer.findings.load("world-news", "one", &finding));
        for effect in [
            Effect::Finding {
                monitor: "missing".into(),
                finding: "missing".into(),
            },
            Effect::FindingOriginal {
                recording: "recording-one".into(),
            },
        ] {
            super::perform(directory.path(), &mut explorer, &effect).await?;
            assert!(
                explorer
                    .findings
                    .lines(20, 132, 0)
                    .join("\n")
                    .contains("world-news / one")
            );
        }
        let (_, status) = super::fetch(directory.path(), Operation::Status {}).await?;
        assert_eq!(status.captures.active, 0);
        assert_eq!(status.captures.scheduled, 0);
        assert!(explorer.playback().is_none());
        assert_eq!(
            explorer
                .findings
                .handle(&crate::explorer::state::Key::Char('d')),
            Some(crate::explorer::state::Effect::None)
        );
        assert!(
            explorer
                .findings
                .lines(40, 132, 0)
                .join("\n")
                .contains("Current media unread")
        );
        Ok(())
    }
}
