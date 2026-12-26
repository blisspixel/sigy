use sigy_service::storage::dvr::{GapCause, Recording};
use sigy_service::storage::dvr::{
    RecordingGap, RecordingHold, RecordingInterval, RecordingProfile, Retention,
};

pub fn sample_recording() -> Recording {
    Recording {
        id: "rec-1".into(),
        source_revision: "src:v1".into(),
        state: "running".into(),
        object_key: "a".repeat(32),
        duration_seconds: 120,
        maximum_bytes: 1024 * 1024,
        retention: Retention::Temporary,
        storage_state: "retained".into(),
        charged_bytes: 4096,
        media_bytes: Some(2048),
        sha256: Some("b".repeat(64)),
        format: Some("wav".into()),
        decoded_microseconds: Some(20_000_000),
        end_reason: None,
        processing_receipt: None,
        failure_detail: None,
        profile: RecordingProfile::Radio,
        escrow_bytes: 0,
        open_ceiling: 1024 * 1024,
        open_object_key: Some("c".repeat(32)),
        lease_renewals: 1,
        intervals: vec![
            RecordingInterval {
                ordinal: 0,
                decoded_start_us: 0,
                decoded_end_us: 10_000_000,
                byte_start: 0,
                byte_end: 1000,
                object_key: "d".repeat(32),
                sha256: "e".repeat(64),
                format: "wav".into(),
                released: false,
                ceiling_bytes: 1024 * 1024,
            },
            RecordingInterval {
                ordinal: 1,
                decoded_start_us: 15_000_000,
                decoded_end_us: 25_000_000,
                byte_start: 1000,
                byte_end: 2000,
                object_key: "f".repeat(32),
                sha256: "1".repeat(64),
                format: "wav".into(),
                released: false,
                ceiling_bytes: 1024 * 1024,
            },
        ],
        gaps: vec![RecordingGap {
            ordinal: 0,
            cause: GapCause::Disconnect,
            start_us: 10_000_000,
            end_us: 15_000_000,
        }],
        holds: vec![RecordingHold {
            ordinal: 0,
            start_us: 15_000_000,
            end_us: 25_000_000,
            segments: vec![1],
            gaps: Vec::new(),
        }],
    }
}
