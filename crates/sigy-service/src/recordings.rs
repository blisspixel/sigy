//! Owned media files. Only the library owner may publish or reclaim these paths.

pub mod audio;
mod decoder;
mod live;
pub mod metadata;
mod pipe;
pub(crate) mod retained;
mod seal;
mod segment;
mod timeline;

pub use crate::storage::retained_readers::RETAINED_READ_DEADLINE_SECONDS;
pub(crate) use live::stream_revision;
#[cfg(test)]
pub(crate) use pipe::connect_listen_pipe as connect_retained_for_test;
pub(crate) use pipe::valid_listen_nonce as pipe_nonce_valid;
pub(crate) use seal::{SealAction, SealReply};
pub use timeline::{Located, earliest_retained, live_edge, locate, position_expired};

use sha2::{Digest, Sha256};
use std::{
    fs,
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::{
    Error, Result,
    library::{Library, control_directory, reject_link},
    sources::{
        HttpSource,
        http::{AcquisitionLimits, HttpAcquirer, TransferEnd},
    },
    storage::{
        captures::CaptureVersion,
        dvr::{GapCause, Publication, hex, validate_object_key},
    },
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlaybackDestination {
    Null,
    System,
}

impl PlaybackDestination {
    /// # Errors
    /// Returns an error when the destination name is not `null` or `system`.
    pub fn parse(value: &str) -> std::result::Result<Self, &'static str> {
        match value {
            "null" => Ok(Self::Null),
            "system" => Ok(Self::System),
            _ => Err("destination: use null or system"),
        }
    }

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Null => "null",
            Self::System => "system",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlaybackReport {
    pub playhead_us: u64,
    pub progress_advanced: bool,
}

/// Largest decoder `out_time_us` a retained listen may report.
///
/// Thirty minutes plus the 100 ms progress tolerance. This is decoder output
/// from the admitted start, not a recording playhead or a heard sample.
pub const DECODER_TIMELINE_MAX_US: u64 = 30 * 60 * 1_000_000 + 100_000;

/// Run `future` where retained decoding may publish decoder output times.
#[must_use]
pub async fn with_decoder_timeline<F: std::future::Future>(
    sender: tokio::sync::mpsc::Sender<u64>,
    future: F,
) -> F::Output {
    decoder::with_timeline(sender, future).await
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct RetainedPlaybackReport {
    pub file_playhead_us: u64,
    pub reported_elapsed_us: u64,
    pub boundary_tolerance_us: u64,
    pub progress_advanced: bool,
}

/// Create an opaque request identity without admitting work.
/// # Errors
/// Returns an error when the operating system entropy source is unavailable.
pub fn new_retained_request_id() -> Result<String> {
    let mut bytes = [0_u8; 16];
    getrandom::fill(&mut bytes).map_err(|_| Error::Acquisition("retained request entropy"))?;
    Ok(format!("reader-{:032x}", u128::from_be_bytes(bytes)))
}

/// Decode a protected service-owned object through its private byte pipe.
/// Progress describes decoder output, not samples heard at an audio device.
/// # Errors
/// Refuses invalid bounds, unavailable pipes and incomplete decoder output.
pub async fn play_retained_stream<C>(
    executable: &str,
    directory: &Path,
    nonce: &str,
    spec: &crate::control::RetainedReadSpec,
    destination: PlaybackDestination,
    stop: &mut C,
) -> Result<RetainedPlaybackReport>
where
    C: std::future::Future<Output = ()> + Unpin,
{
    if spec.excerpt.is_some() {
        return Err(Error::Acquisition(
            "explicit excerpts require the checked PCM playback API",
        ));
    }
    let input = tokio::select! {
        biased;
        () = &mut *stop => return Err(Error::Acquisition("playback interrupted")),
        input = pipe::connect_listen_pipe(directory, nonce) => input?,
    };
    let report = decoder::play_range_reader(
        executable,
        input,
        &spec.format,
        destination == PlaybackDestination::System,
        decoder::PlaybackRange {
            seek_us: spec.file_seek_us,
            end_us: spec.file_duration_us,
            maximum_bytes: spec.bytes,
        },
        stop,
    )
    .await?;
    Ok(RetainedPlaybackReport {
        file_playhead_us: report.playhead_us,
        reported_elapsed_us: report.reported_elapsed_us,
        boundary_tolerance_us: report.boundary_tolerance_us,
        progress_advanced: report.progress_advanced,
    })
}

/// Decode one local pipe of bytes the service already fetched.
///
/// The decoder receives `pipe:0` only. This does not reserve quota or open a source URL.
/// # Errors
/// Rejects an unsupported format, a pipe that cannot be opened, or a decoder that cannot finish.
pub async fn play_direct_listen(
    executable: &str,
    directory: &Path,
    nonce: &str,
    format: &str,
    destination: PlaybackDestination,
) -> Result<PlaybackReport> {
    let input = pipe::connect_listen_pipe(directory, nonce).await?;
    let report = decoder::play_reader(
        executable,
        input,
        format,
        destination == PlaybackDestination::System,
    )
    .await?;
    Ok(PlaybackReport {
        playhead_us: report.playhead_us,
        progress_advanced: report.progress_advanced,
    })
}

/// Decode a caller-owned local file. The caller must retain its own file protection.
/// Library CLI playback instead uses `play_retained_stream`.
/// # Errors
/// Rejects an unsupported format, a seek outside the published duration, a missing file,
/// or a decoder that cannot finish.
pub async fn play_retained_file(
    executable: &str,
    path: &Path,
    format: &str,
    destination: PlaybackDestination,
    seek_us: u64,
    decoded_us: u64,
) -> Result<PlaybackReport> {
    let report = decoder::play_file(
        executable,
        path,
        format,
        destination == PlaybackDestination::System,
        seek_us,
        decoded_us,
    )
    .await?;
    Ok(PlaybackReport {
        playhead_us: report.playhead_us,
        progress_advanced: report.progress_advanced,
    })
}

/// # Errors
/// Rejects invalid keys and links at the owned media boundary.
pub fn media_path(directory: &Path, key: &str) -> Result<PathBuf> {
    let media = checked_directory(directory, false)?;
    object_path(&media, key, "media")
}

pub(crate) fn checked_directory(directory: &Path, create: bool) -> Result<PathBuf> {
    let path = directory.join("media");
    if create && !path.try_exists()? {
        let mut builder = fs::DirBuilder::new();
        builder.recursive(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        match builder.create(&path) {
            Ok(()) => crate::library::sync_parent_dir(&path)?,
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => (),
            Err(error) => return Err(error.into()),
        }
    }
    control_directory(&path)
}

fn object_path(media: &Path, key: &str, extension: &str) -> Result<PathBuf> {
    validate_object_key(key)?;
    let path = media.join(format!("{key}.{extension}"));
    reject_link(&path)?;
    Ok(path)
}

pub(crate) fn delete(library: &mut Library, id: &str, pruning: bool) -> Result<()> {
    let preview = library.store().recording(id)?;
    let mut keys = vec![preview.object_key.clone()];
    if let Some(key) = preview.open_object_key.clone() {
        keys.push(key);
    }
    keys.extend(
        preview
            .intervals
            .iter()
            .map(|interval| interval.object_key.clone()),
    );
    keys.sort();
    keys.dedup();
    // Verify every involved store mount BEFORE mutating storage_state to 'deleting'
    // so an unmounted NAS/external store fails closed without triggering partial deletion.
    let mut resolved = Vec::with_capacity(keys.len());
    for key in &keys {
        let store_id = library.store().object_store_id(key)?;
        let path = crate::storage::media_store::resolve_media_path(
            library.directory(),
            library.store(),
            key,
        )?;
        resolved.push((key.clone(), store_id, path));
    }

    let record = library.store_mut().begin_delete(id, pruning)?;
    if record.storage_state == "deleted" {
        return Ok(());
    }
    let default_media = checked_directory(library.directory(), true)?;
    let mut dirs_to_sync = std::collections::BTreeSet::new();
    dirs_to_sync.insert(default_media.clone());
    for (key, store_id, media_file) in resolved {
        if store_id == crate::storage::media_store::DEFAULT_STORE_ID {
            let part = object_path(&default_media, &key, "part")?;
            match fs::remove_file(part) {
                Ok(()) => (),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => (),
                Err(error) => return Err(error.into()),
            }
        }
        match fs::remove_file(&media_file) {
            Ok(()) => (),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => (),
            Err(error) => return Err(error.into()),
        }
        if let Some(parent) = media_file.parent() {
            dirs_to_sync.insert(parent.to_path_buf());
        }
        library.store_mut().clear_object_location(&key)?;
    }
    for dir in dirs_to_sync {
        crate::library::sync_dir(&dir)?;
    }
    library.store_mut().finish_delete(id)
}

pub(crate) fn prune(library: &mut Library) -> Result<()> {
    release_segments(library, false)?;
    for id in library.store().prune_candidates(false)? {
        delete(library, &id, true)?;
    }
    Ok(())
}

pub(crate) fn release_segments(library: &mut Library, pressure: bool) -> Result<bool> {
    let now = crate::storage::Store::clock_ms()?;
    release_segments_at(library, now, pressure)
}

pub(crate) fn release_segments_at(library: &mut Library, now: i64, pressure: bool) -> Result<bool> {
    let Some(release) = library.store().next_segment_release(pressure, now)? else {
        return Ok(false);
    };
    let release_bytes = u64::try_from(release.byte_length).map_err(|_| Error::StorageIntegrity)?;
    if release.storage_state == "retained"
        && library.store().recording(&release.id)?.media_bytes == Some(release_bytes)
    {
        // The last file ends retention for the recording. Preserve its published
        // byte history and stage deletion before touching the filesystem.
        delete(library, &release.id, true)?;
        return Ok(true);
    }
    let store_id = library.store().object_store_id(&release.object_key)?;
    let target_media = crate::storage::media_store::resolve_media_path(
        library.directory(),
        library.store(),
        &release.object_key,
    )?;
    let default_media = checked_directory(library.directory(), true)?;
    if store_id == crate::storage::media_store::DEFAULT_STORE_ID {
        let part = object_path(&default_media, &release.object_key, "part")?;
        match fs::remove_file(part) {
            Ok(()) => (),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => (),
            Err(error) => return Err(error.into()),
        }
    }
    match fs::remove_file(&target_media) {
        Ok(()) => (),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => (),
        Err(error) => return Err(error.into()),
    }
    if let Some(parent) = target_media.parent() {
        crate::library::sync_dir(parent)?;
    }
    if store_id != crate::storage::media_store::DEFAULT_STORE_ID {
        crate::library::sync_dir(&default_media)?;
    }
    library
        .store_mut()
        .clear_object_location(&release.object_key)?;
    library.store_mut().mark_segment_released(&release)?;
    Ok(true)
}

pub(crate) fn recover_deletions(library: &mut Library) -> Result<()> {
    loop {
        let pending = library.store().pending_deletions()?;
        if pending.is_empty() {
            return Ok(());
        }
        for id in pending {
            delete(library, &id, false)?;
        }
    }
}

/// How one capture reads its source. HLS captures stay one published file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CaptureTransport {
    Direct,
    /// A finite media playlist with `#EXT-X-ENDLIST`.
    Hls,
    /// A live media playlist, reloaded until a ceiling, a stop, or a gap.
    LiveHls,
}

pub(crate) struct CaptureRequest {
    pub directory: PathBuf,
    pub key: String,
    pub source: HttpSource,
    pub limits: AcquisitionLimits,
    pub decoder: String,
    pub acquirer: HttpAcquirer,
    pub transport: CaptureTransport,
    pub icy: bool,
    pub token: CaptureVersion,
}

pub(crate) async fn capture<C, Fut>(
    request: CaptureRequest,
    stop: tokio::sync::watch::Receiver<bool>,
    catalog: C,
) -> Result<Publication>
where
    C: Fn(CaptureVersion, seal::SealAction) -> Fut + Send,
    Fut: std::future::Future<Output = Result<seal::SealReply>> + Send,
{
    if segment::enabled(request.transport, &request.limits) {
        segment::run(request, stop, catalog).await
    } else {
        single_file(request, stop).await
    }
}

async fn single_file(
    request: CaptureRequest,
    mut stop: tokio::sync::watch::Receiver<bool>,
) -> Result<Publication> {
    let CaptureRequest {
        directory,
        key,
        source,
        limits,
        decoder,
        acquirer,
        transport,
        icy,
        ..
    } = request;
    let media = checked_directory(&directory, true)?;
    let part = object_path(&media, &key, "part")?;
    let destination = object_path(&media, &key, "media")?;
    if destination.try_exists()? {
        return Err(Error::StorageIntegrity);
    }
    let mut options = tokio::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        options.mode(0o600);
    }
    let mut file = options.open(&part).await?;
    let result = receive(
        &acquirer,
        &source,
        limits,
        (transport, icy),
        &mut file,
        &mut stop,
    )
    .await;
    // The file and its quota stay owned even when transport fails or is cancelled.
    file.flush().await?;
    file.sync_all().await?;
    drop(file);
    let (receipt, gap) = result?;
    if limits.clean_end() && receipt.end != TransferEnd::EndOfBody {
        return Err(Error::Acquisition("episode ended before a clean end"));
    }
    let format = receipt.declared_content_type.format_name();
    let decoded_microseconds = decoder::verify(&decoder, &part, format).await?;
    let file = tokio::fs::File::open(&part).await?;
    if file.metadata().await?.len() != receipt.bytes {
        return Err(Error::StorageIntegrity);
    }
    let mut digest = Sha256::new();
    let mut file = file.take(receipt.bytes + 1);
    let mut hashed_bytes = 0_u64;
    let mut buffer = vec![0_u8; 64 * 1024].into_boxed_slice();
    loop {
        let read = file.read(&mut buffer).await?;
        if read == 0 {
            break;
        }
        digest.update(&buffer[..read]);
        hashed_bytes += u64::try_from(read).map_err(|_| Error::StorageIntegrity)?;
    }
    drop(file);
    if hashed_bytes != receipt.bytes {
        return Err(Error::StorageIntegrity);
    }
    // The exclusive library lock and generated key make this a single publisher.
    tokio::fs::rename(&part, &destination).await?;
    crate::library::sync_dir(&media)?;
    Ok(Publication {
        bytes: receipt.bytes,
        sha256: hex(&digest.finalize()),
        format,
        decoded_microseconds,
        http_route: receipt.route,
        observations: receipt.observations,
        end_reason: match (gap, receipt.end) {
            (Some(_), _) => "stream_gap",
            (None, TransferEnd::EndOfBody) => "end_of_body",
            (None, TransferEnd::ByteLimit) => "byte_limit",
            (None, TransferEnd::DurationLimit) => "duration_limit",
            (None, TransferEnd::UserStop) => "user_stop",
        },
        segments_sealed: false,
        gap,
    })
}

/// Copies one capture into the staging file. Only a live HLS capture can end at a gap.
async fn receive(
    acquirer: &HttpAcquirer,
    source: &HttpSource,
    limits: AcquisitionLimits,
    (transport, icy): (CaptureTransport, bool),
    file: &mut tokio::fs::File,
    stop: &mut tokio::sync::watch::Receiver<bool>,
) -> Result<(crate::sources::http::TransferReceipt, Option<GapCause>)> {
    match transport {
        CaptureTransport::Hls => crate::sources::hls::record(acquirer, source, limits, file, stop)
            .await
            .map(|receipt| (receipt, None)),
        CaptureTransport::LiveHls => {
            crate::sources::hls::live::record(acquirer, source, limits, file, stop)
                .await
                .map(|outcome| (outcome.receipt, outcome.gap.map(gap_cause)))
        }
        CaptureTransport::Direct => acquirer
            .record_with(
                source,
                limits,
                file,
                stop,
                if icy {
                    crate::sources::icy::MetadataPolicy::Requested
                } else {
                    crate::sources::icy::MetadataPolicy::Off
                },
            )
            .await
            .map(|receipt| (receipt, None)),
    }
}

/// A live HLS stop becomes a suffix gap. The capture does not resume after it.
const fn gap_cause(gap: crate::sources::hls::live::LiveGap) -> GapCause {
    use crate::sources::hls::live::LiveGap;
    match gap {
        LiveGap::SequenceSkip => GapCause::SequenceSkip,
        LiveGap::Discontinuity => GapCause::Discontinuity,
        LiveGap::ReloadFailure => GapCause::ReloadFailure,
        LiveGap::SegmentFailure => GapCause::Disconnect,
        LiveGap::CodecChange => GapCause::CodecChange,
    }
}

pub(crate) fn check_free_space(library: &Library) -> Result<()> {
    let policy = library.store().dvr_status()?;
    let required = policy
        .reserved_bytes
        .checked_add(policy.minimum_free_bytes)
        .ok_or(Error::StorageQuota)?;
    if fs4::available_space(library.directory())? < required {
        return Err(Error::StorageQuota);
    }
    Ok(())
}

pub(crate) fn limits(bytes: u64, seconds: u64) -> Result<AcquisitionLimits> {
    AcquisitionLimits::new(bytes, Duration::from_secs(seconds))
}

pub(crate) struct SourceValidationSpec<'a> {
    pub library_dir: &'a Path,
    pub source: &'a HttpSource,
    pub decoder_executable: Option<&'a str>,
    pub max_bytes: u64,
    pub max_ms: u64,
    pub decode_check: bool,
}

/// Bounded local stream validation through the shared HTTP acquirer (EX-04).
/// Fetches at most `max_bytes` within `max_ms`, optionally verifies the already-fetched
/// bytes with the configured `FFmpeg` decoder under `NativeAudioGroup` and `-protocol_whitelist pipe`,
/// and never passes a source URL to `FFmpeg` or touches DVR quota.
pub(crate) async fn validate_source(
    acquirer: &HttpAcquirer,
    spec: &SourceValidationSpec<'_>,
    mut stop: tokio::sync::watch::Receiver<bool>,
) -> Result<crate::storage::source_maintenance::ValidationSuccess> {
    if spec.decode_check && spec.decoder_executable.is_none() {
        return Err(Error::InvalidInput(
            "configure a decoder before running a decode validation",
        ));
    }
    let limits = AcquisitionLimits::new(spec.max_bytes, Duration::from_millis(spec.max_ms))?;
    let download = acquirer.open_audio(spec.source, limits, &mut stop).await?;
    let mut bytes = Vec::new();
    let receipt = HttpAcquirer::copy_audio(download, &mut bytes, &mut stop).await?;
    if receipt.bytes == 0 {
        return Err(Error::Acquisition("validation received no audio bytes"));
    }
    let format = receipt.declared_content_type.format_name();
    let media_type = receipt.declared_content_type.media_type();
    let final_origin = receipt
        .route
        .last()
        .map_or_else(|| spec.source.origin(), |hop| hop.origin.clone());
    let decoded_microseconds = if let Some(executable) =
        spec.decoder_executable.filter(|_| spec.decode_check)
    {
        let dir = control_directory(spec.library_dir)?;
        let mut nonce = [0_u8; 8];
        getrandom::fill(&mut nonce).map_err(|_| Error::Acquisition("validation temp entropy"))?;
        let temp_path = dir.join(format!("validate-{}.tmp", hex(&nonce)));
        let mut options = tokio::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            options.mode(0o600);
        }
        let mut file = options.open(&temp_path).await?;
        let write_result = async {
            file.write_all(&bytes).await?;
            file.flush().await?;
            Ok::<(), std::io::Error>(())
        }
        .await;
        drop(file);
        if let Err(error) = write_result {
            let _ = fs::remove_file(&temp_path);
            return Err(error.into());
        }
        let verified = decoder::verify(executable, &temp_path, format).await;
        let _ = fs::remove_file(&temp_path);
        Some(verified?)
    } else {
        None
    };
    Ok(crate::storage::source_maintenance::ValidationSuccess {
        final_origin,
        route: receipt.route,
        declared_content_type: Some(media_type.to_owned()),
        bytes_received: receipt.bytes,
        decoded_microseconds,
        format: Some(format.to_owned()),
    })
}
