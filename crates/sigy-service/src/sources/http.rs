//! Finite HTTP transport only. Received bytes are not verified media or a recording.

mod documents;
mod resolver;
pub mod tls;

pub(crate) use documents::PlaylistKind;
pub use documents::{ConditionalFetch, NEWS_USER_AGENT};

use std::{
    future::{Future, poll_fn},
    net::SocketAddr,
    pin::Pin,
    sync::Arc,
    task::Poll,
    time::Duration,
};

use reqwest::{Client, StatusCode, header};
use tokio::{
    io::{AsyncWrite, AsyncWriteExt},
    sync::{OwnedSemaphorePermit, Semaphore},
    time::{Instant, timeout_at},
};

use super::{
    HttpHop, HttpSource,
    icy::{IcyObservation, IcySplitter, MetadataPolicy, interval_header},
    redirects::{MAX_REDIRECTS, is_redirect},
};
use crate::{Error, Result};

/// Longest silence tolerated while waiting for headers or the next body bytes.
const STALL_TIMEOUT: Duration = Duration::from_secs(12);

pub const MAXIMUM_BODY_BYTES: u64 = 256 * 1024 * 1024;
pub const MAXIMUM_DURATION: Duration = Duration::from_mins(15);
/// Episode downloads reserve this whole ceiling. Radio acquisition cannot use it.
pub const EPISODE_BODY_BYTES: u64 = 512 * 1024 * 1024;
pub const EPISODE_DURATION: Duration = Duration::from_mins(30);
const MAX_ATTEMPTS: usize = 2;

/// Audio and directory reads stay identity-only. A feed may ask for compression.
#[derive(Clone, Copy)]
pub(crate) enum AcceptEncoding {
    Identity,
    Feed,
}

pub(crate) struct OpenRequest<'a> {
    pub accept: &'a str,
    pub encoding: AcceptEncoding,
    pub metadata: MetadataPolicy,
    pub if_none_match: Option<&'a str>,
    pub if_modified_since: Option<&'a str>,
    pub user_agent: &'static str,
    pub allow_non_200: bool,
}

impl AcceptEncoding {
    const fn header(self) -> &'static str {
        match self {
            Self::Identity => "identity",
            Self::Feed => "gzip, deflate, identity",
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct AcquisitionLimits {
    bytes: u64,
    duration: Duration,
    clean_end: bool,
}

impl AcquisitionLimits {
    #[must_use]
    pub const fn bytes(self) -> u64 {
        self.bytes
    }

    #[must_use]
    pub const fn duration(self) -> Duration {
        self.duration
    }

    #[must_use]
    pub const fn clean_end(self) -> bool {
        self.clean_end
    }

    /// # Errors
    /// Rejects zero or out-of-profile limits. Limits include connection setup.
    /// Radio stays at 15 minutes and 256 MiB. Episode downloads use [`Self::episode`].
    pub fn new(bytes: u64, duration: Duration) -> Result<Self> {
        if bytes == 0
            || bytes > MAXIMUM_BODY_BYTES
            || duration.is_zero()
            || duration > MAXIMUM_DURATION
        {
            return Err(Error::InvalidInput("HTTP acquisition limits"));
        }
        Ok(Self {
            bytes,
            duration,
            clean_end: false,
        })
    }

    /// Fixed episode ceiling: 512 MiB and 30 minutes, and a clean end is required.
    #[must_use]
    pub const fn episode() -> Self {
        Self {
            bytes: EPISODE_BODY_BYTES,
            duration: EPISODE_DURATION,
            clean_end: true,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioContentType {
    Mpeg,
    Aac,
    Flac,
    Ogg,
    Wave,
    /// MPEG transport stream. Accepted only for HLS media segments.
    MpegTs,
}

impl AudioContentType {
    #[must_use]
    pub const fn format_name(self) -> &'static str {
        match self {
            Self::Mpeg => "mp3",
            Self::Aac => "aac",
            Self::Flac => "flac",
            Self::Ogg => "ogg",
            Self::Wave => "wav",
            Self::MpegTs => "mpegts",
        }
    }

    #[must_use]
    pub const fn media_type(self) -> &'static str {
        match self {
            Self::Mpeg => "audio/mpeg",
            Self::Aac => "audio/aac",
            Self::Flac => "audio/flac",
            Self::Ogg => "audio/ogg",
            Self::Wave => "audio/wav",
            Self::MpegTs => "video/mp2t",
        }
    }
}

/// Which declared media types a response may carry. Direct sources never accept a transport stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MediaPolicy {
    Audio,
    HlsSegment,
}

impl MediaPolicy {
    const fn accept(self) -> &'static str {
        match self {
            Self::Audio => {
                "audio/mpeg, audio/aac, audio/flac, audio/ogg, audio/wav, application/ogg"
            }
            Self::HlsSegment => {
                "video/mp2t, audio/aac, audio/mpeg, audio/flac, audio/ogg, audio/wav, application/ogg"
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransferEnd {
    EndOfBody,
    ByteLimit,
    DurationLimit,
    UserStop,
}

/// Transport observations, not evidence that decoding or publication succeeded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransferReceipt {
    pub bytes: u64,
    pub end: TransferEnd,
    pub declared_content_type: AudioContentType,
    pub peer: SocketAddr,
    pub route: Vec<HttpHop>,
    pub(crate) observations: Vec<IcyObservation>,
}

#[derive(Debug)]
struct Opened {
    response: reqwest::Response,
    route: Vec<HttpHop>,
    declared_content_type: AudioContentType,
    peer: SocketAddr,
    interval: Option<u64>,
}

/// One admitted audio response. Dropping it releases the shared attempt slot.
#[derive(Debug)]
pub(crate) struct AudioDownload {
    opened: Opened,
    limits: AcquisitionLimits,
    deadline: Instant,
    _permit: tokio::sync::OwnedSemaphorePermit,
}

impl AudioDownload {
    #[must_use]
    pub(crate) fn format_name(&self) -> &'static str {
        self.opened.declared_content_type.format_name()
    }
}

/// Share one instance across acquisition workers. Clones share admission and
/// DNS slots. DNS lookups are asynchronous and cancellation does not retain workers.
#[derive(Debug, Clone)]
pub struct HttpAcquirer {
    attempts: Arc<Semaphore>,
    dns: Arc<Semaphore>,
}

impl Default for HttpAcquirer {
    fn default() -> Self {
        Self {
            attempts: Arc::new(Semaphore::new(MAX_ATTEMPTS)),
            dns: Arc::new(Semaphore::new(MAX_ATTEMPTS)),
        }
    }
}

impl HttpAcquirer {
    /// Copies one HTTP(S) body, following only the source's explicit redirect policy.
    /// Does not create files, retry, decode, or finalize jobs.
    /// A cancelled or failed call may have written a partial body; preserve it
    /// as unverified until the media publication/recovery layer reconciles it.
    /// # Errors
    /// Fails closed on capacity, destination policy, time, transport, unexpected
    /// response headers or sink failure. Diagnostics exclude source URLs.
    pub async fn acquire<W: AsyncWrite + Unpin>(
        &self,
        source: &HttpSource,
        limits: AcquisitionLimits,
        sink: &mut W,
    ) -> Result<TransferReceipt> {
        let _slot = self
            .attempts
            .try_acquire()
            .map_err(|_| Error::Acquisition("capacity reached"))?;
        let deadline = Instant::now() + limits.duration;
        let request = Request {
            limits,
            deadline,
            metadata: MetadataPolicy::Off,
            media: MediaPolicy::Audio,
        };
        timeout_at(deadline, self.transfer(source, request, sink, None))
            .await
            .map_err(|_| Error::Acquisition("deadline reached; partial body is unverified"))?
    }

    /// Record a bounded stream. An intentional time limit or stop preserves the
    /// received bytes; connection failures and stalls remain errors.
    /// # Errors
    /// Uses the same destination, header, byte and capacity checks as acquisition.
    pub async fn record<W: AsyncWrite + Unpin>(
        &self,
        source: &HttpSource,
        limits: AcquisitionLimits,
        sink: &mut W,
        stop: &mut tokio::sync::watch::Receiver<bool>,
    ) -> Result<TransferReceipt> {
        self.record_with(source, limits, sink, stop, MetadataPolicy::Off)
            .await
    }

    /// Record one HLS media segment. A transport stream is accepted here and nowhere else.
    /// # Errors
    /// Uses the same destination, header, byte and capacity checks as [`Self::record`].
    pub(crate) async fn record_segment<W: AsyncWrite + Unpin>(
        &self,
        source: &HttpSource,
        limits: AcquisitionLimits,
        sink: &mut W,
        stop: &mut tokio::sync::watch::Receiver<bool>,
    ) -> Result<TransferReceipt> {
        let _slot = self
            .attempts
            .try_acquire()
            .map_err(|_| Error::Acquisition("capacity reached"))?;
        let deadline = Instant::now() + limits.duration;
        let request = Request {
            limits,
            deadline,
            metadata: MetadataPolicy::Off,
            media: MediaPolicy::HlsSegment,
        };
        timeout_at(
            deadline + Duration::from_secs(5),
            self.transfer(source, request, sink, Some(stop)),
        )
        .await
        .map_err(|_| {
            Error::Acquisition("recording sink deadline reached; partial body is unverified")
        })?
    }

    pub(crate) async fn record_with<W: AsyncWrite + Unpin>(
        &self,
        source: &HttpSource,
        limits: AcquisitionLimits,
        sink: &mut W,
        stop: &mut tokio::sync::watch::Receiver<bool>,
        metadata: MetadataPolicy,
    ) -> Result<TransferReceipt> {
        let _slot = self
            .attempts
            .try_acquire()
            .map_err(|_| Error::Acquisition("capacity reached"))?;
        let deadline = Instant::now() + limits.duration;
        let request = Request {
            limits,
            deadline,
            metadata,
            media: MediaPolicy::Audio,
        };
        timeout_at(
            deadline + Duration::from_secs(5),
            self.transfer(source, request, sink, Some(stop)),
        )
        .await
        .map_err(|_| {
            Error::Acquisition("recording sink deadline reached; partial body is unverified")
        })?
    }

    async fn open(
        &self,
        source: &HttpSource,
        limits: AcquisitionLimits,
        deadline: Instant,
        accept: &'static str,
        encoding: AcceptEncoding,
        metadata: MetadataPolicy,
    ) -> Result<(reqwest::Response, Vec<HttpHop>)> {
        self.open_with(
            source,
            limits,
            deadline,
            &OpenRequest {
                accept,
                encoding,
                metadata,
                if_none_match: None,
                if_modified_since: None,
                user_agent: "Sigy/0.1",
                allow_non_200: false,
            },
        )
        .await
    }

    pub(crate) async fn open_with(
        &self,
        source: &HttpSource,
        limits: AcquisitionLimits,
        deadline: Instant,
        req: &OpenRequest<'_>,
    ) -> Result<(reqwest::Response, Vec<HttpHop>)> {
        let mut current = source.clone();
        let mut visited = vec![current.url.clone()];
        let mut route = Vec::new();
        loop {
            let response = self.open_once(&current, limits, deadline, req).await?;
            route.push(HttpHop {
                origin: current.origin(),
                peer: response.remote_addr().ok_or(Error::DestinationDenied)?,
                status: response.status().as_u16(),
            });
            if response.status() == StatusCode::OK {
                return Ok((response, route));
            }
            if !is_redirect(response.status().as_u16()) {
                if req.allow_non_200 {
                    return Ok((response, route));
                }
                if response.status().is_server_error() {
                    return Err(Error::Acquisition("upstream HTTP server failure"));
                }
                return Err(Error::Acquisition(
                    "source did not return HTTP 200 or supported redirect",
                ));
            }
            if route.len() > MAX_REDIRECTS {
                return Err(Error::Acquisition("redirect hop limit reached"));
            }
            let locations = response.headers().get_all(header::LOCATION);
            if locations.iter().count() != 1 {
                return Err(Error::Acquisition("missing or ambiguous redirect location"));
            }
            let location = locations
                .iter()
                .next()
                .and_then(|value| value.to_str().ok())
                .ok_or(Error::Acquisition("invalid redirect location"))?;
            let target = current.redirect_target(location)?;
            if visited.contains(&target.url) {
                return Err(Error::Acquisition("redirect loop"));
            }
            visited.push(target.url.clone());
            current = target;
            // Never consume a redirect body or carry cookies, auth or referer state.
            drop(response);
        }
    }

    async fn open_once(
        &self,
        source: &HttpSource,
        limits: AcquisitionLimits,
        deadline: Instant,
        req: &OpenRequest<'_>,
    ) -> Result<reqwest::Response> {
        // Platform verification can retrieve certificate-supplied AIA/OCSP URLs
        // outside the source policy. Use our explicit rustls configuration with
        // offline WebPKI roots and RFC 10024 X25519MLKEM768 hybrid preference.
        let tls = tls::client_config()?;
        let client = Client::builder()
            .tls_backend_preconfigured(tls)
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .http1_only()
            .http1_max_headers(64)
            .pool_max_idle_per_host(0)
            .connect_timeout(Duration::from_secs(5).min(limits.duration))
            // Overall deadlines belong to the transfer. A shorter read timeout
            // would race an intentional recording limit and discard its receipt.
            // Some stream edges pre-fill a buffer before sending headers: one
            // observed on 2026-09-24 answered after about 5.4 seconds.
            .read_timeout(STALL_TIMEOUT)
            .timeout(limits.duration + Duration::from_secs(5))
            .dns_resolver(resolver::CheckedResolver::new(
                source.network,
                self.dns.clone(),
            ))
            .user_agent(req.user_agent)
            .build()
            .map_err(|_| Error::Acquisition("HTTP client initialization"))?;
        let mut builder = client
            .get(source.url.clone())
            .header(header::ACCEPT, req.accept)
            .header(header::ACCEPT_ENCODING, req.encoding.header())
            .header(
                "icy-metadata",
                match req.metadata {
                    MetadataPolicy::Off => "0",
                    MetadataPolicy::Requested => "1",
                },
            );
        if let Some(etag) = req.if_none_match {
            builder = builder.header(header::IF_NONE_MATCH, etag);
        }
        if let Some(modified) = req.if_modified_since {
            builder = builder.header(header::IF_MODIFIED_SINCE, modified);
        }
        let response = timeout_at(deadline, builder.send())
            .await
            .map_err(|_| Error::Acquisition("connection deadline reached"))?
            .map_err(|_| Error::Acquisition("connection or response headers"))?;
        let peer = response.remote_addr().ok_or(Error::DestinationDenied)?;
        if !source.network.permits(peer.ip())
            || Some(peer.port()) != source.url.port_or_known_default()
        {
            return Err(Error::DestinationDenied);
        }
        Ok(response)
    }

    /// Opens one direct audio response and keeps the shared attempt slot until copy finishes.
    /// Header rejection, including playlist types and ICY metadata, happens before a body copy.
    /// # Errors
    /// Uses the same destination, header, and capacity checks as recording.
    pub(crate) async fn open_audio(
        &self,
        source: &HttpSource,
        limits: AcquisitionLimits,
        stop: &mut tokio::sync::watch::Receiver<bool>,
    ) -> Result<AudioDownload> {
        let permit = self
            .attempts
            .clone()
            .try_acquire_owned()
            .map_err(|_| Error::Acquisition("capacity reached"))?;
        let deadline = Instant::now() + limits.duration;
        let mut signal = Some(stop);
        let request = Request {
            limits,
            deadline,
            metadata: MetadataPolicy::Off,
            media: MediaPolicy::Audio,
        };
        let opened = self.begin(source, request, &mut signal).await?;
        Ok(AudioDownload {
            opened,
            limits,
            deadline,
            _permit: permit,
        })
    }

    /// Copies an opened audio body. The caller supplies a local sink, never a source URL.
    /// # Errors
    /// Fails closed on transport, time, stop, or sink errors. A stop before any byte is an error.
    pub(crate) async fn copy_audio<W: AsyncWrite + Unpin>(
        download: AudioDownload,
        sink: &mut W,
        stop: &mut tokio::sync::watch::Receiver<bool>,
    ) -> Result<TransferReceipt> {
        let deadline = download.deadline;
        let mut signal = Some(stop);
        timeout_at(
            deadline + Duration::from_secs(5),
            Self::pump(
                download.opened,
                download.limits,
                sink,
                deadline,
                &mut signal,
            ),
        )
        .await
        .map_err(|_| Error::Acquisition("listen deadline reached"))?
    }

    async fn transfer<W: AsyncWrite + Unpin>(
        &self,
        source: &HttpSource,
        request: Request,
        sink: &mut W,
        mut stop: Option<&mut tokio::sync::watch::Receiver<bool>>,
    ) -> Result<TransferReceipt> {
        let opened = self.begin(source, request, &mut stop).await?;
        Self::pump(opened, request.limits, sink, request.deadline, &mut stop).await
    }

    async fn begin(
        &self,
        source: &HttpSource,
        request: Request,
        stop: &mut Option<&mut tokio::sync::watch::Receiver<bool>>,
    ) -> Result<Opened> {
        let Request {
            limits,
            deadline,
            metadata,
            media,
        } = request;
        let connecting = self.open(
            source,
            limits,
            deadline,
            media.accept(),
            AcceptEncoding::Identity,
            metadata,
        );
        let (response, route) = if let Some(signal) = stop.as_mut() {
            tokio::select! {
                biased;
                () = async { if !*signal.borrow() { let _ = signal.changed().await; } } => {
                    return Err(Error::Acquisition("stopped before receiving audio"));
                }
                result = connecting => result?,
            }
        } else {
            connecting.await?
        };
        let peer = response.remote_addr().ok_or(Error::DestinationDenied)?;
        let declared_content_type = validate_headers(response.headers(), media)?;
        if limits.clean_end
            && response
                .content_length()
                .is_some_and(|declared| declared > limits.bytes)
        {
            return Err(Error::Acquisition(
                "declared length exceeds the episode ceiling",
            ));
        }
        let interval = icy_interval(response.headers(), metadata)?;
        Ok(Opened {
            response,
            route,
            declared_content_type,
            peer,
            interval,
        })
    }

    async fn pump<W: AsyncWrite + Unpin>(
        opened: Opened,
        limits: AcquisitionLimits,
        sink: &mut W,
        deadline: Instant,
        stop: &mut Option<&mut tokio::sync::watch::Receiver<bool>>,
    ) -> Result<TransferReceipt> {
        let Opened {
            mut response,
            route,
            declared_content_type,
            peer,
            interval,
        } = opened;
        let mut carried = Carried {
            bytes: 0,
            raw_bytes: 0,
            declared_content_type,
            peer,
            route,
            splitter: interval.map(IcySplitter::new).transpose()?,
        };
        loop {
            if carried.bytes == limits.bytes || carried.raw_bytes >= limits.bytes {
                if !limits.clean_end {
                    return close_transfer(sink, carried, TransferEnd::ByteLimit, false).await;
                }
                // A body that ends on the ceiling is complete. Further bytes are not.
                let clean = !next_chunk(&mut response, stop, deadline).await?;
                return close_transfer(
                    sink,
                    carried,
                    if clean {
                        TransferEnd::EndOfBody
                    } else {
                        TransferEnd::ByteLimit
                    },
                    clean,
                )
                .await;
            }
            let body = async {
                response
                    .chunk()
                    .await
                    .map_err(|_| Error::Acquisition("body interrupted; partial body is unverified"))
            };
            let chunk = if let Some(stop) = stop.as_mut() {
                let end = tokio::select! {
                    biased;
                    () = async { if !*stop.borrow() { let _ = stop.changed().await; } } => {
                        if carried.bytes == 0 {
                            return Err(Error::Acquisition("stopped before receiving audio"));
                        }
                        return close_transfer(sink, carried, TransferEnd::UserStop, false).await;
                    }
                    () = tokio::time::sleep_until(deadline) => None,
                    result = body => Some(result?),
                };
                if let Some(chunk) = end {
                    chunk
                } else if carried.bytes == 0 {
                    return Err(Error::Acquisition("empty timed recording"));
                } else {
                    return close_transfer(sink, carried, TransferEnd::DurationLimit, false).await;
                }
            } else {
                body.await?
            };
            let Some(chunk) = chunk else {
                if carried.bytes == 0 {
                    return Err(Error::Acquisition("empty body"));
                }
                return close_transfer(sink, carried, TransferEnd::EndOfBody, true).await;
            };
            let remaining_wire =
                usize::try_from(limits.bytes.saturating_sub(carried.raw_bytes)).unwrap_or(0);
            let bounded_chunk = &chunk[..chunk.len().min(remaining_wire)];
            let chunk_len = u64::try_from(bounded_chunk.len())
                .map_err(|_| Error::InvalidInput("body byte range"))?;
            carried.raw_bytes = carried.raw_bytes.saturating_add(chunk_len);
            let produced;
            let audio = if let Some(splitter) = carried.splitter.as_mut() {
                produced = splitter.push(bounded_chunk)?;
                produced.as_slice()
            } else {
                bounded_chunk
            };
            let room = usize::try_from(limits.bytes - carried.bytes)
                .map_err(|_| Error::InvalidInput("body byte range"))?;
            let take = audio.len().min(room);
            if take > 0 {
                // Metadata bytes are not written and do not count toward the ceiling.
                sink.write_all(&audio[..take]).await?;
                carried.bytes +=
                    u64::try_from(take).map_err(|_| Error::InvalidInput("body byte range"))?;
            }
            if take < audio.len() || carried.raw_bytes >= limits.bytes {
                return close_transfer(sink, carried, TransferEnd::ByteLimit, false).await;
            }
        }
    }
}

pub(crate) enum BodyEvent {
    Audio(Vec<u8>),
    Window,
    Ended(TransferEnd),
}

type ParkedRead =
    Pin<Box<dyn Future<Output = (Result<Option<Vec<u8>>>, reqwest::Response)> + Send>>;

/// One admitted recording response. The socket stays open across segment seals.
pub(crate) struct RecordingBody {
    response: Option<reqwest::Response>,
    inflight: Option<ParkedRead>,
    route: Vec<HttpHop>,
    content: AudioContentType,
    splitter: Option<IcySplitter>,
    staged: Vec<u8>,
    received: u64,
    raw_received: u64,
    limit: u64,
    limited: bool,
    ended: Option<TransferEnd>,
    deadline: Instant,
    stop: tokio::sync::watch::Receiver<bool>,
    _permit: OwnedSemaphorePermit,
}

impl HttpAcquirer {
    /// Opens one recording response and keeps the attempt slot until the body is dropped.
    ///
    /// # Errors
    /// Uses the same destination, header, and capacity checks as [`Self::record_with`].
    pub(crate) async fn open_recording(
        &self,
        source: &HttpSource,
        limits: AcquisitionLimits,
        stop: &tokio::sync::watch::Receiver<bool>,
        metadata: MetadataPolicy,
    ) -> Result<RecordingBody> {
        let permit = self
            .attempts
            .clone()
            .try_acquire_owned()
            .map_err(|_| Error::Acquisition("capacity reached"))?;
        let deadline = Instant::now() + limits.duration;
        let mut owned_stop = stop.clone();
        let mut signal = Some(&mut owned_stop);
        let request = Request {
            limits,
            deadline,
            metadata,
            media: MediaPolicy::Audio,
        };
        let opened = self.begin(source, request, &mut signal).await?;
        let Opened {
            response,
            route,
            declared_content_type,
            interval,
            ..
        } = opened;
        Ok(RecordingBody {
            response: Some(response),
            inflight: None,
            route,
            content: declared_content_type,
            splitter: interval.map(IcySplitter::new).transpose()?,
            staged: Vec::new(),
            received: 0,
            raw_received: 0,
            limit: limits.bytes,
            limited: false,
            ended: None,
            deadline,
            stop: owned_stop,
            _permit: permit,
        })
    }
}

impl RecordingBody {
    #[must_use]
    pub(crate) const fn content(&self) -> AudioContentType {
        self.content
    }

    #[must_use]
    pub(crate) fn route(&self) -> &[HttpHop] {
        &self.route
    }

    /// # Errors
    /// Rejects a clean end that stops inside an ICY block.
    pub(crate) fn observations(
        &mut self,
        complete: bool,
        bytes: u64,
    ) -> Result<Vec<IcyObservation>> {
        if complete && let Some(splitter) = self.splitter.as_ref() {
            splitter.finish()?;
        }
        if let Some(splitter) = self.splitter.as_mut() {
            splitter.retain_through(bytes);
        }
        Ok(self
            .splitter
            .take()
            .map_or(Vec::new(), IcySplitter::into_observations))
    }

    /// Reads at most `max_len` audio bytes. A segment window does not cancel the socket.
    ///
    /// # Errors
    /// Fails closed on transport errors. The partial body stays unverified.
    pub(crate) async fn pull(
        &mut self,
        max_len: u64,
        segment_deadline: Option<Instant>,
    ) -> Result<BodyEvent> {
        if max_len == 0 {
            return Err(Error::InvalidInput("segment ceiling"));
        }
        loop {
            if let Some(audio) = self.take_staged(max_len)? {
                return Ok(BodyEvent::Audio(audio));
            }
            if let Some(end) = self.ended {
                return Ok(BodyEvent::Ended(end));
            }
            if self.limited {
                return Ok(BodyEvent::Ended(TransferEnd::ByteLimit));
            }
            if *self.stop.borrow() {
                return Ok(BodyEvent::Ended(TransferEnd::UserStop));
            }
            if Instant::now() >= self.deadline {
                return Ok(BodyEvent::Ended(TransferEnd::DurationLimit));
            }
            if segment_deadline.is_some_and(|deadline| Instant::now() >= deadline) {
                return Ok(BodyEvent::Window);
            }
            self.read_more().await?;
        }
    }

    fn take_staged(&mut self, max_len: u64) -> Result<Option<Vec<u8>>> {
        if self.staged.is_empty() {
            return Ok(None);
        }
        let room = usize::try_from(max_len).map_err(|_| Error::StorageIntegrity)?;
        let take = room.min(self.staged.len());
        let audio = self.staged.drain(..take).collect::<Vec<_>>();
        self.received = self
            .received
            .checked_add(u64::try_from(audio.len()).map_err(|_| Error::StorageIntegrity)?)
            .ok_or(Error::StorageIntegrity)?;
        Ok(Some(audio))
    }

    async fn read_more(&mut self) -> Result<()> {
        let mut read = if let Some(read) = self.inflight.take() {
            read
        } else {
            let response = self.response.take().ok_or(Error::StorageIntegrity)?;
            park_read(response)
        };
        let ready = wait_chunk(&mut read).await;
        if let Some((chunk, response)) = ready {
            self.response = Some(response);
            let chunk = chunk?;
            if let Some(chunk) = chunk {
                let remaining_wire =
                    usize::try_from(self.limit.saturating_sub(self.raw_received)).unwrap_or(0);
                let bounded_chunk = &chunk[..chunk.len().min(remaining_wire)];
                let chunk_len =
                    u64::try_from(bounded_chunk.len()).map_err(|_| Error::StorageIntegrity)?;
                self.raw_received = self.raw_received.saturating_add(chunk_len);
                if self.raw_received >= self.limit {
                    self.limited = true;
                }
                if !bounded_chunk.is_empty() {
                    let audio = if let Some(splitter) = self.splitter.as_mut() {
                        splitter.push(bounded_chunk)?
                    } else {
                        bounded_chunk.to_vec()
                    };
                    self.accept_audio(&audio)?;
                }
            } else {
                self.ended = Some(TransferEnd::EndOfBody);
            }
        } else {
            self.inflight = Some(read);
        }
        Ok(())
    }

    fn accept_audio(&mut self, audio: &[u8]) -> Result<()> {
        let staged = u64::try_from(self.staged.len()).map_err(|_| Error::StorageIntegrity)?;
        let used = self
            .received
            .checked_add(staged)
            .ok_or(Error::StorageIntegrity)?;
        let room = self.limit.saturating_sub(used);
        let room = usize::try_from(room).unwrap_or(usize::MAX);
        let take = audio.len().min(room);
        if take < audio.len() {
            self.limited = true;
        }
        self.staged.extend_from_slice(&audio[..take]);
        Ok(())
    }
}

fn park_read(response: reqwest::Response) -> ParkedRead {
    Box::pin(async move {
        let mut response = response;
        let chunk = response
            .chunk()
            .await
            .map_err(|_| Error::Acquisition("body interrupted; partial body is unverified"));
        let bytes = match chunk {
            Ok(Some(chunk)) => Ok(Some(chunk.to_vec())),
            Ok(None) => Ok(None),
            Err(error) => Err(error),
        };
        (bytes, response)
    })
}

async fn wait_chunk(read: &mut ParkedRead) -> Option<(Result<Option<Vec<u8>>>, reqwest::Response)> {
    // The parked read stays alive across this tick so the segment window does not cancel the socket.
    let sleep = tokio::time::sleep(Duration::from_millis(50));
    tokio::pin!(sleep);
    poll_fn(|context| match read.as_mut().poll(context) {
        Poll::Ready(value) => Poll::Ready(Some(value)),
        Poll::Pending => match sleep.as_mut().poll(context) {
            Poll::Ready(()) => Poll::Ready(None),
            Poll::Pending => Poll::Pending,
        },
    })
    .await
}

async fn next_chunk(
    response: &mut reqwest::Response,
    stop: &mut Option<&mut tokio::sync::watch::Receiver<bool>>,
    deadline: Instant,
) -> Result<bool> {
    let body = async {
        response
            .chunk()
            .await
            .map_err(|_| Error::Acquisition("body interrupted; partial body is unverified"))
    };
    let extra = if let Some(stop) = stop.as_mut() {
        tokio::select! {
            biased;
            () = async { if !*stop.borrow() { let _ = stop.changed().await; } } => {
                return Err(Error::Acquisition("episode ended before a clean end"));
            }
            () = tokio::time::sleep_until(deadline) => {
                return Err(Error::Acquisition("episode ended before a clean end"));
            }
            result = body => result?,
        }
    } else {
        body.await?
    };
    Ok(extra.is_some())
}

/// One request's bounds and declared-type policy.
#[derive(Clone, Copy)]
struct Request {
    limits: AcquisitionLimits,
    deadline: Instant,
    metadata: MetadataPolicy,
    media: MediaPolicy,
}

struct Carried {
    bytes: u64,
    raw_bytes: u64,
    declared_content_type: AudioContentType,
    peer: SocketAddr,
    route: Vec<HttpHop>,
    splitter: Option<IcySplitter>,
}

async fn close_transfer<W: AsyncWrite + Unpin>(
    sink: &mut W,
    mut carried: Carried,
    end: TransferEnd,
    complete: bool,
) -> Result<TransferReceipt> {
    if complete && let Some(splitter) = carried.splitter.as_ref() {
        splitter.finish()?;
    }
    if let Some(splitter) = carried.splitter.as_mut() {
        splitter.retain_through(carried.bytes);
    }
    sink.flush().await?;
    Ok(TransferReceipt {
        bytes: carried.bytes,
        end,
        declared_content_type: carried.declared_content_type,
        peer: carried.peer,
        route: carried.route,
        observations: carried
            .splitter
            .take()
            .map_or(Vec::new(), IcySplitter::into_observations),
    })
}

fn icy_interval(headers: &header::HeaderMap, metadata: MetadataPolicy) -> Result<Option<u64>> {
    let values = headers.get_all("icy-metaint");
    let count = values.iter().count();
    if count == 0 {
        return Ok(None);
    }
    if metadata == MetadataPolicy::Off || count != 1 {
        return Err(Error::Acquisition(
            "interleaved ICY metadata is unsupported",
        ));
    }
    let value = values
        .iter()
        .next()
        .and_then(|item| item.to_str().ok())
        .ok_or(Error::Acquisition("ICY metadata interval is invalid"))?;
    Ok(Some(interval_header(value)?))
}

fn validate_headers(headers: &header::HeaderMap, media: MediaPolicy) -> Result<AudioContentType> {
    let encoding = headers.get_all(header::CONTENT_ENCODING);
    for value in encoding {
        if !value.as_bytes().eq_ignore_ascii_case(b"identity") {
            return Err(Error::Acquisition("encoded HTTP body is unsupported"));
        }
    }
    if headers.get_all(header::CONTENT_TYPE).iter().count() != 1 {
        return Err(Error::Acquisition(
            "missing or ambiguous audio content type",
        ));
    }
    let mime = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .map(str::trim)
        .ok_or(Error::Acquisition("invalid audio content type"))?;
    match mime.to_ascii_lowercase().as_str() {
        "audio/mpeg" => Ok(AudioContentType::Mpeg),
        // `audio/x-aac` is a legacy alias observed on a national broadcaster (2026-09-24).
        "audio/aac" | "audio/aacp" | "audio/x-aac" => Ok(AudioContentType::Aac),
        "audio/flac" | "audio/x-flac" => Ok(AudioContentType::Flac),
        "audio/ogg" | "application/ogg" => Ok(AudioContentType::Ogg),
        "audio/wav" | "audio/wave" | "audio/x-wav" => Ok(AudioContentType::Wave),
        "video/mp2t" if media == MediaPolicy::HlsSegment => Ok(AudioContentType::MpegTs),
        _ => Err(Error::Acquisition("unsupported audio content type")),
    }
}

#[cfg(test)]
mod content_type_tests {
    use super::{AudioContentType, MediaPolicy, header, validate_headers};

    fn classify(mime: &str, media: MediaPolicy) -> Option<AudioContentType> {
        let mut headers = header::HeaderMap::new();
        headers.insert(
            header::CONTENT_TYPE,
            header::HeaderValue::from_str(mime).ok()?,
        );
        validate_headers(&headers, media).ok()
    }

    #[test]
    fn aac_aliases_and_segment_only_transport_streams() {
        for mime in [
            "audio/aac",
            "audio/aacp",
            "audio/x-aac",
            "AUDIO/X-AAC; charset=binary",
        ] {
            assert_eq!(
                classify(mime, MediaPolicy::Audio),
                Some(AudioContentType::Aac),
                "{mime}"
            );
        }
        assert_eq!(classify("video/mp2t", MediaPolicy::Audio), None);
        assert_eq!(
            classify("video/mp2t", MediaPolicy::HlsSegment),
            Some(AudioContentType::MpegTs)
        );
        assert_eq!(classify("audio/x-mpegurl", MediaPolicy::Audio), None);
    }
}

#[cfg(test)]
mod tests {
    use super::{
        AcquisitionLimits, EPISODE_BODY_BYTES, EPISODE_DURATION, HttpAcquirer, MetadataPolicy,
        TransferEnd,
    };
    use crate::sources::{HttpSource, NetworkScope};
    use std::time::Duration;
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };

    #[test]
    fn radio_limits_stay_below_the_episode_ceiling() -> crate::Result<()> {
        assert!(AcquisitionLimits::new(EPISODE_BODY_BYTES, Duration::from_secs(60)).is_err());
        assert!(AcquisitionLimits::new(1024, EPISODE_DURATION).is_err());
        let episode = AcquisitionLimits::episode();
        assert_eq!(episode.bytes(), EPISODE_BODY_BYTES);
        assert_eq!(episode.duration(), EPISODE_DURATION);
        assert!(episode.clean_end());
        assert!(!AcquisitionLimits::new(1024, Duration::from_secs(60))?.clean_end());
        Ok(())
    }

    #[tokio::test]
    async fn requested_metadata_is_hashed_as_audio_only() -> crate::Result<()> {
        let audio = b"abcdefghijklmnop";
        let title = "StreamTitle='Owned';StreamUrl='http://evil.example/secret';";
        let mut block = title.as_bytes().to_vec();
        let size = block.len().div_ceil(16) * 16;
        block.resize(size, 0);
        let chunks = u8::try_from(
            size.checked_div(16)
                .ok_or(crate::Error::Acquisition("icy block"))?,
        )
        .map_err(|_| crate::Error::Acquisition("icy block"))?;
        let mut body = audio.to_vec();
        body.push(chunks);
        body.extend(block);
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let address = listener.local_addr()?;
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: audio/mpeg\r\nicy-metaint: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            audio.len(),
            body.len()
        );
        let server = tokio::spawn(async move {
            let mut request = Vec::new();
            let accepted = tokio::time::timeout(Duration::from_secs(2), listener.accept()).await;
            let Ok(Ok((mut socket, _))) = accepted else {
                return request;
            };
            while request.len() < 4096 && !request.ends_with(b"\r\n\r\n") {
                match socket.read_u8().await {
                    Ok(byte) => request.push(byte),
                    Err(_) => return request,
                }
            }
            if socket.write_all(response.as_bytes()).await.is_err()
                || socket.write_all(&body).await.is_err()
            {
                return request;
            }
            request
        });
        let source = HttpSource::new(
            "Icy",
            &format!("http://fixture.invalid:{}/audio", address.port()),
            NetworkScope::PinnedAddress {
                address: address.ip(),
            },
        )?;
        let mut received = Vec::new();
        let (_stop, mut signal) = tokio::sync::watch::channel(false);
        let receipt = HttpAcquirer::default()
            .record_with(
                &source,
                AcquisitionLimits::new(1024, Duration::from_secs(2))?,
                &mut received,
                &mut signal,
                MetadataPolicy::Requested,
            )
            .await?;
        assert_eq!(received, audio);
        assert_eq!(
            receipt.bytes,
            u64::try_from(audio.len()).map_err(|_| crate::Error::StorageIntegrity)?
        );
        assert_eq!(receipt.end, TransferEnd::EndOfBody);
        let request = server
            .await
            .map_err(|_| crate::Error::Acquisition("icy fixture failed"))?;
        let text = String::from_utf8_lossy(&request);
        assert!(text.to_ascii_lowercase().contains("icy-metadata: 1"));
        assert!(!text.contains("evil.example"));
        Ok(())
    }

    #[tokio::test]
    async fn icy_metadata_heavy_stream_stops_at_wire_byte_limit() -> crate::Result<()> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let address = listener.local_addr()?;
        // interval = 1 byte of audio, followed by length byte + 16 bytes of metadata
        let mut body = Vec::new();
        for _ in 0..100 {
            body.push(b'A'); // 1 audio byte
            body.push(1); // 1 block = 16 bytes metadata
            body.extend_from_slice(b"StreamTitle='X';"); // 16 bytes
        }
        let response = "HTTP/1.1 200 OK\r\nContent-Type: audio/mpeg\r\nicy-metaint: 1\r\nConnection: close\r\n\r\n";
        let _server = tokio::spawn(async move {
            let accepted = tokio::time::timeout(Duration::from_secs(2), listener.accept()).await;
            let Ok(Ok((mut socket, _))) = accepted else {
                return;
            };
            let mut request = Vec::new();
            while request.len() < 4096 && !request.ends_with(b"\r\n\r\n") {
                match socket.read_u8().await {
                    Ok(byte) => request.push(byte),
                    Err(_) => return,
                }
            }
            let _ = socket.write_all(response.as_bytes()).await;
            let _ = socket.write_all(&body).await;
        });
        let source = HttpSource::new(
            "IcyHeavy",
            &format!("http://fixture.invalid:{}/audio", address.port()),
            NetworkScope::PinnedAddress {
                address: address.ip(),
            },
        )?;
        let mut received = Vec::new();
        let (_stop, mut signal) = tokio::sync::watch::channel(false);
        // Limit to 50 bytes total wire traffic
        let receipt = HttpAcquirer::default()
            .record_with(
                &source,
                AcquisitionLimits::new(50, Duration::from_secs(2))?,
                &mut received,
                &mut signal,
                MetadataPolicy::Requested,
            )
            .await?;
        assert_eq!(receipt.end, TransferEnd::ByteLimit);
        // Audio received should be much less than 50 bytes because metadata was counted towards the wire budget
        assert!(receipt.bytes < 50);
        assert_eq!(received.len() as u64, receipt.bytes);
        Ok(())
    }
}
