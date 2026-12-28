//! Streamed downloads with bounded memory. A body that ends before its producer finished is
//! aborted, never closed cleanly, so a truncated export cannot pass for a whole one.

use crate::error::ApiError;
use abyss_chain::{in_lane, Lane};
use abyss_core::ExplorerError;
use axum::body::{Body, Bytes};
use axum::http::{header, HeaderName, HeaderValue, StatusCode, Version};
use axum::response::Response;
use std::future::Future;
use std::time::Duration;
use tokio::sync::{mpsc, OwnedSemaphorePermit};

/// Bytes collected before they are handed to the connection.
const CHUNK: usize = 32 * 1024;
/// Chunks that may wait for the reader.
const QUEUED: usize = 2;
/// A reader that takes nothing for this long loses the download.
const STALLED: Duration = Duration::from_secs(60);
/// A download may take this long in all, so that slow readers cannot keep every place.
pub(crate) const DOWNLOAD_LIFETIME: Duration = Duration::from_secs(30 * 60);
/// Says whether the download holds everything asked for.
const COMPLETE: HeaderName = HeaderName::from_static("x-abyss-complete");
/// The same for address histories (`docs/API.md` "CSV exports").
pub(crate) const SCAN_COMPLETE: HeaderName = HeaderName::from_static("x-abyss-scan-complete");

enum Piece {
    Data(Bytes),
    /// The producer wrote everything.
    End,
}

/// Why a download stopped before its end.
#[derive(Debug, thiserror::Error)]
pub(crate) enum Stop {
    #[error("the reader is gone or stalled")]
    Reader,
    #[error(transparent)]
    Source(#[from] ExplorerError),
}

/// Where a producer writes its lines.
pub(crate) struct Sink {
    pieces: mpsc::Sender<Piece>,
    buffer: Vec<u8>,
}

impl Sink {
    /// Add `line`, which carries its own line end; waits while the reader is behind.
    pub(crate) async fn write(&mut self, line: &[u8]) -> Result<(), Stop> {
        self.buffer.extend_from_slice(line);
        if self.buffer.len() < CHUNK {
            return Ok(());
        }
        self.flush().await
    }

    async fn flush(&mut self) -> Result<(), Stop> {
        let data = Bytes::from(std::mem::take(&mut self.buffer));
        self.send(Piece::Data(data)).await
    }

    async fn send(&self, piece: Piece) -> Result<(), Stop> {
        self.pieces
            .send_timeout(piece, STALLED)
            .await
            .map_err(|_| Stop::Reader)
    }

    async fn end(mut self) -> Result<(), Stop> {
        self.flush().await?;
        self.send(Piece::End).await
    }
}

/// What a download is called and what it says about itself.
pub(crate) struct Download {
    pub content_type: &'static str,
    pub file_name: String,
    /// Whether the content is everything asked for, under [`COMPLETE`] or [`SCAN_COMPLETE`].
    pub complete: (HeaderName, bool),
}

impl Download {
    /// A download that holds everything asked for unless `complete` is false, in which case the
    /// file name says so too.
    pub(crate) fn new(content_type: &'static str, stem: String, ext: &str, complete: bool) -> Self {
        let partial = if complete { "" } else { "-partial" };
        Self {
            content_type,
            file_name: format!("{stem}{partial}.{ext}"),
            complete: (COMPLETE, complete),
        }
    }

    /// Report completeness as an address history does.
    pub(crate) fn of_history(mut self) -> Self {
        self.complete.0 = SCAN_COMPLETE;
        self
    }
}

/// A chunked body has no length: over HTTP/1.0 its end would look like any other close.
pub(crate) fn check_version(version: Version) -> Result<(), ApiError> {
    if version >= Version::HTTP_11 {
        return Ok(());
    }
    Err(ApiError::bad_request("streamed exports need HTTP/1.1"))
}

async fn produce<F, Fut>(sink: Sink, write: F) -> Result<(), Stop>
where
    F: FnOnce(Sink) -> Fut,
    Fut: Future<Output = Result<Sink, Stop>>,
{
    write(sink).await?.end().await
}

/// Run the producer; a failure is logged (the body tells the reader by ending in an error).
async fn run<F, Fut>(sink: Sink, write: F)
where
    F: FnOnce(Sink) -> Fut,
    Fut: Future<Output = Result<Sink, Stop>>,
{
    if let Err(error) = produce(sink, write).await {
        tracing::warn!(%error, "export aborted");
    }
}

/// The body fed by `pieces`: an error, which aborts the connection, unless [`Piece::End`] came.
fn body_of(pieces: mpsc::Receiver<Piece>) -> Body {
    let chunks = futures_util::stream::unfold(Some(pieces), |open| async move {
        let mut pieces = open?;
        match pieces.recv().await {
            Some(Piece::Data(data)) => Some((Ok(data), Some(pieces))),
            Some(Piece::End) => None,
            None => Some((Err(std::io::Error::other("export ended early")), None)),
        }
    });
    Body::from_stream(chunks)
}

/// Hold `permit` while `producer` runs: until it is done, its reader is gone, or the
/// download's lifetime is over.
async fn drive(
    sender: mpsc::Sender<Piece>,
    permit: OwnedSemaphorePermit,
    producer: impl Future<Output = ()>,
) {
    let _permit = permit;
    tokio::select! {
        () = sender.closed() => {}
        () = tokio::time::sleep(DOWNLOAD_LIFETIME) => {
            tracing::warn!("export aborted: it outlived its limit");
        }
        () = producer => {}
    }
}

/// Answer with what `write` writes, in the background lane and only while somebody reads.
pub(crate) fn respond<F, Fut>(
    download: Download,
    permit: OwnedSemaphorePermit,
    write: F,
) -> Result<Response, ApiError>
where
    F: FnOnce(Sink) -> Fut + Send + 'static,
    Fut: Future<Output = Result<Sink, Stop>> + Send + 'static,
{
    let (sender, receiver) = mpsc::channel(QUEUED);
    let sink = Sink {
        pieces: sender.clone(),
        buffer: Vec::with_capacity(CHUNK),
    };
    let disposition = format!(r#"attachment; filename="{}""#, download.file_name);
    let disposition = HeaderValue::from_str(&disposition)
        .map_err(|e| ApiError::from(ExplorerError::Upstream(e.to_string())))?;
    tokio::spawn(in_lane(
        Lane::Background,
        drive(sender, permit, run(sink, write)),
    ));
    let (name, complete) = download.complete;
    let complete = HeaderValue::from_static(if complete { "true" } else { "false" });
    let mut response = Response::new(body_of(receiver));
    *response.status_mut() = StatusCode::OK;
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static(download.content_type),
    );
    headers.insert(header::CONTENT_DISPOSITION, disposition);
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    headers.insert(name, complete);
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use tokio::sync::Semaphore;

    #[tokio::test(start_paused = true)]
    async fn a_download_nobody_reads_gives_its_place_back() {
        let slots = Arc::new(Semaphore::new(1));
        let permit = Arc::clone(&slots).try_acquire_owned().expect("free");
        let download = Download::new("text/plain", "lines".to_owned(), "txt", true);
        // A producer that waits for ever, as one does behind a reader that takes a trickle.
        let response = respond(download, permit, |sink| async move {
            std::future::pending::<()>().await;
            Ok(sink)
        })
        .expect("response");
        tokio::time::sleep(DOWNLOAD_LIFETIME / 2).await;
        assert_eq!(slots.available_permits(), 0, "still within its lifetime");
        tokio::time::sleep(DOWNLOAD_LIFETIME).await;
        assert_eq!(slots.available_permits(), 1);
        let body = axum::body::to_bytes(response.into_body(), usize::MAX).await;
        assert!(body.is_err(), "a cut download must not look complete");
    }
}
