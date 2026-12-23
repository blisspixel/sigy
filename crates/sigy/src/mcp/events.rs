//! Read-only MCP SEP-3415 publication events (`events/list` and `events/poll`, #88).
//!
//! Translates the bounded identity-only `publication_log` (`sigy changes --allow-truncated`)
//! into MCP `2026-07-28` events without leaking transcript text, adding library switches,
//! or holding direct SQLite catalog handles inside the MCP server process.

use std::{path::Path, time::Duration};

use serde_json::{Map, Value, json};
use sigy_service::storage::publication_log::{ChangesPage, PublicationEntry, PublicationKind};

use super::tools;
use crate::explorer::text::sanitize;

const POLL_TIMEOUT: Duration = Duration::from_secs(15);
const DEFAULT_LIMIT: u64 = 32;
const MAX_LIMIT: u64 = 64;
const MAX_CURSOR_BYTES: usize = 128;

struct Descriptor {
    kind: PublicationKind,
    description: &'static str,
}

const DESCRIPTORS: &[Descriptor] = &[
    Descriptor {
        kind: PublicationKind::TranscriptRevision,
        description: "A new immutable original-language transcript revision committed.",
    },
    Descriptor {
        kind: PublicationKind::TranslationRevision,
        description: "A new immutable targeted translation revision committed.",
    },
    Descriptor {
        kind: PublicationKind::TranscriptCorrection,
        description: "An explicit user transcript cue correction revision committed.",
    },
    Descriptor {
        kind: PublicationKind::Finding,
        description: "A monitor finding citation was stored in the catalog.",
    },
    Descriptor {
        kind: PublicationKind::Briefing,
        description: "A monitor or task briefing publication committed.",
    },
    Descriptor {
        kind: PublicationKind::ClaimRevision,
        description: "A manual claim, revision, sighting, or evidence update committed.",
    },
    Descriptor {
        kind: PublicationKind::TaskPublication,
        description: "A delegated task run reached a terminal publication state.",
    },
    Descriptor {
        kind: PublicationKind::TaskWithdrawal,
        description: "A task publication withdrawal or revocation record committed.",
    },
    Descriptor {
        kind: PublicationKind::JobFailed,
        description: "A background recognition, translation, or planner job failed terminally.",
    },
    Descriptor {
        kind: PublicationKind::JobInterrupted,
        description: "A background recognition, translation, or planner job was interrupted across restart.",
    },
];

pub(super) fn event_list() -> Value {
    let events = DESCRIPTORS
        .iter()
        .map(|entry| {
            let kind = entry.kind.as_str();
            json!({
                "name": format!("publication.{kind}"),
                "description": entry.description,
                "dataSchema": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["seq", "kind", "entity_id", "origin", "committed_at_us"],
                    "properties": {
                        "seq": {"type": "integer", "minimum": 1},
                        "kind": {"type": "string", "const": kind},
                        "entity_id": {"type": "string", "minLength": 1, "maxLength": 128},
                        "revision": {"type": "string", "maxLength": 128},
                        "parent_id": {"type": "string", "maxLength": 128},
                        "origin": {"type": "string", "enum": ["user", "monitor", "task", "system"]},
                        "committed_at_us": {"type": "integer", "minimum": 0},
                    }
                }
            })
        })
        .collect::<Vec<_>>();
    json!({
        "resultType": "complete",
        "events": events,
        "ttlMs": 300_000,
        "cacheScope": "public",
        "_meta": tools::server_meta(),
    })
}

pub(super) fn poll(
    directory: &Path,
    executable: &Path,
    id: Option<&Value>,
    message: &Value,
) -> Value {
    let (cursor, limit) = match parse_poll_params(message.get("params")) {
        Ok(parsed) => parsed,
        Err(reason) => return super::error(id, -32602, &reason, None),
    };
    if !super::allow() {
        return super::error(id, -32029, "rate limit: 60 calls in 60 seconds", None);
    }

    let mut args = vec![
        "changes".to_owned(),
        "--allow-truncated".to_owned(),
        "--limit".to_owned(),
        limit.to_string(),
    ];
    if let Some(cursor) = cursor {
        args.push("--since".to_owned());
        args.push(cursor);
    }

    let (success, stdout, stderr) = match tools::run_raw(executable, directory, &args, POLL_TIMEOUT)
    {
        Ok(output) => output,
        Err(message) => return super::error(id, -32000, &message, None),
    };
    if !success {
        return map_cli_error(id, &stdout, &stderr);
    }
    let page = match decode_changes_page(&stdout) {
        Ok(page) => page,
        Err(message) => return super::error(id, -32603, &message, None),
    };
    let events = page.entries.iter().map(map_entry).collect::<Vec<_>>();
    super::result(
        id,
        &json!({
            "resultType": "complete",
            "events": events,
            "nextCursor": sanitize(&page.next_cursor, MAX_CURSOR_BYTES),
            "earliestCursor": sanitize(&page.earliest_cursor, MAX_CURSOR_BYTES),
            "latestCursor": sanitize(&page.latest_cursor, MAX_CURSOR_BYTES),
            "truncated": page.truncated,
            "_meta": tools::server_meta(),
        }),
    )
}

fn parse_poll_params(raw: Option<&Value>) -> Result<(Option<String>, u64), String> {
    let object = match raw {
        None | Some(Value::Null) => Map::new(),
        Some(Value::Object(map)) => map.clone(),
        Some(_) => return Err("events/poll params must be an object".into()),
    };
    for key in object.keys() {
        if !matches!(key.as_str(), "cursor" | "limit" | "_meta") {
            return Err(format!("unexpected parameter: {key}"));
        }
    }
    let cursor = match object.get("cursor") {
        None | Some(Value::Null) => None,
        Some(Value::String(raw)) => {
            if raw.is_empty()
                || raw.len() > MAX_CURSOR_BYTES
                || raw.starts_with('-')
                || raw.chars().any(char::is_control)
            {
                return Err("cursor must be a non-empty bounded cursor string".into());
            }
            Some(raw.clone())
        }
        Some(_) => return Err("cursor must be a string".into()),
    };
    let limit = match object.get("limit") {
        None | Some(Value::Null) => DEFAULT_LIMIT,
        Some(value) => value
            .as_u64()
            .filter(|count| (1..=MAX_LIMIT).contains(count))
            .ok_or_else(|| "limit must be an integer from 1 to 64".to_owned())?,
    };
    Ok((cursor, limit))
}

fn map_cli_error(id: Option<&Value>, stdout: &str, stderr: &str) -> Value {
    let source = if stderr.trim().is_empty() {
        stdout
    } else {
        stderr
    };
    if let Ok(doc) = serde_json::from_str::<Value>(source.trim()) {
        let message = doc
            .get("error")
            .and_then(Value::as_str)
            .map_or_else(|| sanitize(source.trim(), 256), |s| sanitize(s, 256));
        let rpc_code = if message.contains("invalid") {
            -32602
        } else {
            -32000
        };
        return super::error(id, rpc_code, &message, None);
    }
    let detail = sanitize(source.trim(), 256);
    super::error(
        id,
        -32000,
        if detail.is_empty() {
            "changes command failed"
        } else {
            &detail
        },
        None,
    )
}

fn decode_changes_page(stdout: &str) -> Result<ChangesPage, String> {
    let snapshot: Value = serde_json::from_str(stdout.trim())
        .map_err(|_| "invalid changes JSON output".to_owned())?;
    let changes = snapshot
        .get("changes")
        .cloned()
        .ok_or_else(|| "changes payload missing from sigy output".to_owned())?;
    serde_json::from_value(changes).map_err(|_| "malformed changes payload".to_owned())
}

fn map_entry(entry: &PublicationEntry) -> Value {
    let kind = entry.kind.as_str();
    let mut data = Map::new();
    data.insert("seq".to_owned(), json!(entry.seq));
    data.insert("kind".to_owned(), json!(kind));
    data.insert(
        "entity_id".to_owned(),
        json!(sanitize(&entry.entity_id, MAX_CURSOR_BYTES)),
    );
    if !entry.revision.is_empty() {
        data.insert(
            "revision".to_owned(),
            json!(sanitize(&entry.revision, MAX_CURSOR_BYTES)),
        );
    }
    if !entry.parent_id.is_empty() {
        data.insert(
            "parent_id".to_owned(),
            json!(sanitize(&entry.parent_id, MAX_CURSOR_BYTES)),
        );
    }
    data.insert("origin".to_owned(), json!(entry.origin.as_str()));
    data.insert("committed_at_us".to_owned(), json!(entry.committed_at_us));

    let cursor = sanitize(&entry.cursor, MAX_CURSOR_BYTES);
    json!({
        "eventId": cursor,
        "name": format!("publication.{kind}"),
        "timestamp": format_utc_us(entry.committed_at_us),
        "cursor": sanitize(&entry.cursor, MAX_CURSOR_BYTES),
        "data": data,
    })
}

fn format_utc_us(committed_at_us: i64) -> String {
    let us = committed_at_us.max(0);
    let secs = us.div_euclid(1_000_000);
    let sub_us = us.rem_euclid(1_000_000);
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let hour = rem / 3_600;
    let minute = (rem % 3_600) / 60;
    let second = rem % 60;

    // Civil date from Unix epoch days (Howard Hinnant algorithm).
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = u64::try_from(z - era * 146_097).unwrap_or(0);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = i64::try_from(yoe).unwrap_or(0) + era * 400 + i64::from(month <= 2);

    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{sub_us:06}Z")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn event_list_covers_all_ten_publication_kinds_without_text_fields() {
        let list = event_list();
        let events = list["events"].as_array().unwrap_or(&Vec::new()).clone();
        assert_eq!(events.len(), 10);
        for item in &events {
            let props = &item["dataSchema"]["properties"];
            assert!(props.get("script").is_none());
            assert!(props.get("text").is_none());
            assert!(props.get("note").is_none());
            assert!(props.get("entity_id").is_some());
        }
    }

    #[test]
    fn poll_param_validation_rejects_unknown_fields_and_invalid_bounds() {
        assert_eq!(parse_poll_params(None), Ok((None, 32)));
        assert_eq!(
            parse_poll_params(Some(
                &json!({"cursor": "abcdef0123456789:3", "limit": 16, "_meta": {}})
            )),
            Ok((Some("abcdef0123456789:3".to_owned()), 16))
        );
        for invalid in [
            json!([]),
            json!({"data_dir": "elsewhere"}),
            json!({"cursor": ""}),
            json!({"cursor": "--help"}),
            json!({"cursor": "bad\ncursor"}),
            json!({"limit": 0}),
            json!({"limit": 65}),
            json!({"limit": "5"}),
        ] {
            assert!(parse_poll_params(Some(&invalid)).is_err(), "{invalid}");
        }
    }

    #[test]
    fn utc_microseconds_formats_rfc3339() {
        assert_eq!(format_utc_us(0), "1970-01-01T00:00:00.000000Z");
        assert_eq!(
            format_utc_us(1_735_689_600_123_456),
            "2025-01-01T00:00:00.123456Z"
        );
    }
}
