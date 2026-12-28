//! Response cache: serialized bodies with lazily compressed variants,
//! validity by [`Freshness`], and request coalescing.

use abyss_core::{ExplorerError, Freshness};
use arc_swap::ArcSwapOption;
use axum::body::Body;
use axum::http::{header, HeaderMap, HeaderName, HeaderValue, StatusCode};
use axum::response::Response;
use bytes::Bytes;
use futures_util::future::{BoxFuture, Shared};
use futures_util::FutureExt;
use parking_lot::Mutex;
use std::collections::hash_map::DefaultHasher;
use std::collections::HashMap;
use std::fmt::Write as _;
use std::future::Future;
use std::hash::Hasher;
use std::io::Write as _;
use std::panic::AssertUnwindSafe;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use tokio::time::Instant;

/// Bodies smaller than this are never compressed.
pub const MIN_COMPRESS_LEN: usize = 1024;
/// Bodies up to this size are compressed inline instead of on the blocking pool.
const INLINE_COMPRESS_MAX: usize = 32 * 1024;
/// gzip level for lazily compressed API responses.
const GZIP_LEVEL: u32 = 6;
/// brotli quality for lazily compressed API responses.
const BROTLI_QUALITY: u32 = 5;
/// brotli quality for the one-time static file compression.
pub const BROTLI_QUALITY_STATIC: u32 = 11;
/// gzip level for the one-time static file compression.
pub const GZIP_LEVEL_STATIC: u32 = 9;
/// brotli window size (log2).
const BROTLI_LGWIN: u32 = 22;
/// brotli IO buffer size.
const BROTLI_BUFFER: usize = 4096;
/// Per-entry bookkeeping overhead added to its weight.
const ENTRY_OVERHEAD: usize = 512;
/// `max-age` of immutable responses: one year.
const IMMUTABLE_MAX_AGE: &str = "public, max-age=31536000, immutable";

/// A content coding the client accepts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Encoding {
    /// No compression.
    Identity,
    /// gzip.
    Gzip,
    /// brotli.
    Brotli,
}

impl Encoding {
    /// Pick the best coding from an `Accept-Encoding` header (brotli > gzip).
    #[must_use]
    pub fn negotiate(header: Option<&HeaderValue>) -> Self {
        let Some(text) = header.and_then(|h| h.to_str().ok()) else {
            return Self::Identity;
        };
        let (mut brotli, mut gzip, mut star) = (None, None, None);
        for item in text.split(',') {
            let mut parts = item.split(';');
            let name = parts.next().unwrap_or("").trim();
            let allowed = parts
                .filter_map(|p| p.trim().strip_prefix("q="))
                .all(|q| q.trim().parse::<f32>().map_or(true, |q| q > 0.0));
            if name.eq_ignore_ascii_case("br") {
                brotli = Some(allowed);
            } else if name.eq_ignore_ascii_case("gzip") || name.eq_ignore_ascii_case("x-gzip") {
                gzip = Some(allowed);
            } else if name == "*" {
                star = Some(allowed);
            }
        }
        if brotli.or(star).unwrap_or(false) {
            Self::Brotli
        } else if gzip.or(star).unwrap_or(false) {
            Self::Gzip
        } else {
            Self::Identity
        }
    }

    fn header_value(self) -> Option<HeaderValue> {
        match self {
            Self::Identity => None,
            Self::Gzip => Some(HeaderValue::from_static("gzip")),
            Self::Brotli => Some(HeaderValue::from_static("br")),
        }
    }
}

/// gzip-compress `data`.
#[must_use]
pub fn gzip(data: &[u8], level: u32) -> Bytes {
    let mut enc = flate2::write::GzEncoder::new(
        Vec::with_capacity(data.len() / 2),
        flate2::Compression::new(level),
    );
    // Writing into a Vec cannot fail.
    let _ = enc.write_all(data);
    enc.finish()
        .map_or_else(|_| Bytes::copy_from_slice(data), Bytes::from)
}

/// brotli-compress `data`.
#[must_use]
pub fn brotli(data: &[u8], quality: u32) -> Bytes {
    let mut out = Vec::with_capacity(data.len() / 2);
    {
        let mut enc = brotli::CompressorWriter::new(&mut out, BROTLI_BUFFER, quality, BROTLI_LGWIN);
        // Writing into a Vec cannot fail.
        let _ = enc.write_all(data);
    }
    Bytes::from(out)
}

/// A rendered response body before it enters the cache.
#[derive(Debug, Clone)]
pub struct Rendered {
    /// Identity-encoded body.
    pub body: Bytes,
    /// `Content-Type`.
    pub content_type: &'static str,
    /// How long the body stays valid.
    pub freshness: Freshness,
}

impl Rendered {
    /// A JSON body.
    #[must_use]
    pub fn json(body: Vec<u8>, freshness: Freshness) -> Self {
        Self {
            body: Bytes::from(body),
            content_type: "application/json",
            freshness,
        }
    }
}

/// Where a response came from, for `Server-Timing` and `/api/stats`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// Served from the cache.
    Hit,
    /// Computed by this request.
    Miss,
    /// Waited for another request's computation.
    Coalesced,
}

impl Outcome {
    /// `Server-Timing` description.
    #[must_use]
    pub fn desc(self) -> &'static str {
        match self {
            Self::Hit => "hit",
            Self::Miss => "miss",
            Self::Coalesced => "coalesced",
        }
    }
}

/// A cached response with lazily built compressed variants.
#[derive(Debug)]
pub struct Entry {
    status: StatusCode,
    body: Bytes,
    content_type: &'static str,
    etag: HeaderValue,
    freshness: Freshness,
    generation: u64,
    created: Instant,
    compressible: bool,
    gzip: OnceLock<Bytes>,
    brotli: OnceLock<Bytes>,
    /// Extra headers copied onto 200 responses (e.g. `Content-Disposition`).
    extra_headers: Vec<(HeaderName, HeaderValue)>,
}

/// Strong ETag from the body bytes (length plus 64-bit SipHash).
fn etag_of(body: &[u8]) -> HeaderValue {
    let mut hasher = DefaultHasher::new();
    hasher.write(body);
    let text = format!("\"{:x}-{:016x}\"", body.len(), hasher.finish());
    HeaderValue::from_str(&text).expect("hex digits and quotes are valid header bytes")
}

fn is_compressible(content_type: &str) -> bool {
    content_type.starts_with("text/")
        || content_type.starts_with("application/json")
        || content_type.starts_with("application/wasm")
        || content_type.contains("javascript")
        || content_type.contains("xml")
}

impl Entry {
    /// Build an entry from a rendered body.
    #[must_use]
    pub fn new(rendered: Rendered, generation: u64) -> Self {
        Self {
            status: StatusCode::OK,
            etag: etag_of(&rendered.body),
            compressible: is_compressible(rendered.content_type)
                && rendered.body.len() >= MIN_COMPRESS_LEN,
            body: rendered.body,
            content_type: rendered.content_type,
            freshness: rendered.freshness,
            generation,
            created: Instant::now(),
            gzip: OnceLock::new(),
            brotli: OnceLock::new(),
            extra_headers: Vec::new(),
        }
    }

    /// Build an entry whose compressed variants are computed now (static files).
    #[must_use]
    pub fn precompressed(rendered: Rendered) -> Self {
        let entry = Self::new(rendered, 0);
        if entry.compressible {
            let _ = entry.gzip.set(gzip(&entry.body, GZIP_LEVEL_STATIC));
            let _ = entry.brotli.set(brotli(&entry.body, BROTLI_QUALITY_STATIC));
        }
        entry
    }

    /// Bytes of the body and the compressed variants made so far.
    #[must_use]
    pub fn heap_bytes(&self) -> usize {
        let variant = |v: &OnceLock<Bytes>| v.get().map_or(0, Bytes::len);
        self.body.len() + variant(&self.gzip) + variant(&self.brotli)
    }

    /// The identity body.
    #[must_use]
    pub fn body(&self) -> &Bytes {
        &self.body
    }

    /// The strong ETag.
    #[must_use]
    pub fn etag(&self) -> &HeaderValue {
        &self.etag
    }

    /// The entry's freshness.
    #[must_use]
    pub fn freshness(&self) -> Freshness {
        self.freshness
    }

    /// Attach extra headers copied onto 200 responses.
    #[must_use]
    pub fn with_extra_headers(mut self, extra_headers: Vec<(HeaderName, HeaderValue)>) -> Self {
        self.extra_headers = extra_headers;
        self
    }

    fn is_valid(&self, generation: u64) -> bool {
        match self.freshness {
            Freshness::Immutable => true,
            Freshness::UntilNextBlock => self.generation == generation,
            Freshness::MaxAge(max_age) => self.created.elapsed() < max_age,
        }
    }

    fn weight(&self, key_len: usize) -> u32 {
        let variants = if self.compressible { 2 } else { 1 };
        u32::try_from(key_len + self.body.len() * variants + ENTRY_OVERHEAD).unwrap_or(u32::MAX)
    }

    fn cache_control(&self) -> HeaderValue {
        match self.freshness {
            Freshness::Immutable => HeaderValue::from_static(IMMUTABLE_MAX_AGE),
            Freshness::UntilNextBlock | Freshness::MaxAge(_) => {
                HeaderValue::from_static("no-cache")
            }
        }
    }

    /// The body to send for `wanted`, compressing on first use.
    async fn variant(self: &Arc<Self>, wanted: Encoding) -> (Encoding, Bytes) {
        if !self.compressible || wanted == Encoding::Identity {
            return (Encoding::Identity, self.body.clone());
        }
        if let Some(done) = self.cached_variant(wanted) {
            return (wanted, done);
        }
        if self.body.len() <= INLINE_COMPRESS_MAX {
            return (wanted, self.compress_now(wanted));
        }
        let this = Arc::clone(self);
        match tokio::task::spawn_blocking(move || this.compress_now(wanted)).await {
            Ok(done) => (wanted, done),
            Err(_) => (Encoding::Identity, self.body.clone()),
        }
    }

    fn cached_variant(&self, wanted: Encoding) -> Option<Bytes> {
        match wanted {
            Encoding::Gzip => self.gzip.get().cloned(),
            Encoding::Brotli => self.brotli.get().cloned(),
            Encoding::Identity => Some(self.body.clone()),
        }
    }

    fn compress_now(&self, wanted: Encoding) -> Bytes {
        match wanted {
            Encoding::Gzip => self
                .gzip
                .get_or_init(|| gzip(&self.body, GZIP_LEVEL))
                .clone(),
            Encoding::Brotli => self
                .brotli
                .get_or_init(|| brotli(&self.body, BROTLI_QUALITY))
                .clone(),
            Encoding::Identity => self.body.clone(),
        }
    }

    /// Build the HTTP response: 304 on a matching `If-None-Match`, else the
    /// best negotiated variant, with caching and timing headers.
    pub async fn respond(
        self: &Arc<Self>,
        request: &HeaderMap,
        outcome: Outcome,
        started: std::time::Instant,
    ) -> Response {
        let not_modified = if_none_match_hits(request, &self.etag);
        let (encoding, body) = if not_modified {
            (Encoding::Identity, Bytes::new())
        } else {
            self.variant(Encoding::negotiate(request.get(header::ACCEPT_ENCODING)))
                .await
        };
        let mut response = if not_modified {
            Response::new(Body::empty())
        } else {
            Response::new(Body::from(body.clone()))
        };
        let headers = response.headers_mut();
        headers.insert(header::ETAG, self.etag.clone());
        headers.insert(header::CACHE_CONTROL, self.cache_control());
        headers.insert(header::VARY, HeaderValue::from_static("Accept-Encoding"));
        if let Ok(timing) = server_timing(outcome, started) {
            headers.insert("server-timing", timing);
        }
        if not_modified {
            *response.status_mut() = StatusCode::NOT_MODIFIED;
            return response;
        }
        *response.status_mut() = self.status;
        let headers = response.headers_mut();
        headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static(self.content_type),
        );
        headers.insert(header::CONTENT_LENGTH, HeaderValue::from(body.len()));
        if let Some(coding) = encoding.header_value() {
            headers.insert(header::CONTENT_ENCODING, coding);
        }
        for (name, value) in &self.extra_headers {
            headers.insert(name, value.clone());
        }
        response
    }
}

fn server_timing(
    outcome: Outcome,
    started: std::time::Instant,
) -> Result<HeaderValue, std::fmt::Error> {
    let mut text = String::with_capacity(48);
    write!(
        text,
        "cache;desc=\"{}\", app;dur={:.2}",
        outcome.desc(),
        started.elapsed().as_secs_f64() * 1000.0
    )?;
    HeaderValue::from_str(&text).map_err(|_| std::fmt::Error)
}

fn if_none_match_hits(request: &HeaderMap, etag: &HeaderValue) -> bool {
    let Some(value) = request
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
    else {
        return false;
    };
    let ours = etag.as_bytes();
    value.split(',').map(str::trim).any(|candidate| {
        candidate == "*" || candidate.strip_prefix("W/").unwrap_or(candidate).as_bytes() == ours
    })
}

type Inflight = Shared<BoxFuture<'static, Result<Arc<Entry>, ExplorerError>>>;

/// Byte-weighted response cache with request coalescing.
pub struct ResponseCache {
    entries: moka::sync::Cache<String, Arc<Entry>>,
    inflight: Mutex<HashMap<String, Inflight>>,
    generation: AtomicU64,
    epoch: AtomicU64,
}

impl ResponseCache {
    /// A cache holding at most `max_bytes` of weighted entries.
    #[must_use]
    pub fn new(max_bytes: u64) -> Arc<Self> {
        let entries = moka::sync::Cache::builder()
            .max_capacity(max_bytes)
            .weigher(|key: &String, entry: &Arc<Entry>| entry.weight(key.len()))
            .build();
        Arc::new(Self {
            entries,
            inflight: Mutex::new(HashMap::new()),
            generation: AtomicU64::new(0),
            epoch: AtomicU64::new(0),
        })
    }

    /// The current chain generation.
    #[must_use]
    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    /// How often the cache has been cleared: an answer kept elsewhere from an earlier epoch
    /// must not be served.
    #[must_use]
    pub fn epoch(&self) -> u64 {
        self.epoch.load(Ordering::Acquire)
    }

    /// Mark every `UntilNextBlock` entry stale.
    pub fn bump_generation(&self) {
        self.generation.fetch_add(1, Ordering::AcqRel);
    }

    /// Drop everything (after a reorg or a missed event).
    pub fn clear(&self) {
        self.epoch.fetch_add(1, Ordering::AcqRel);
        self.bump_generation();
        self.entries.invalidate_all();
    }

    /// Apply pending evictions and size accounting (moka maintains both lazily).
    pub fn run_pending_tasks(&self) {
        self.entries.run_pending_tasks();
    }

    /// Approximate entry count.
    #[must_use]
    pub fn entry_count(&self) -> u64 {
        self.entries.entry_count()
    }

    /// Current weighted size in bytes.
    #[must_use]
    pub fn weighted_bytes(&self) -> u64 {
        self.entries.weighted_size()
    }

    fn lookup(&self, key: &str) -> Option<Arc<Entry>> {
        let entry = self.entries.get(key)?;
        entry.is_valid(self.generation()).then_some(entry)
    }

    /// Return the cached entry for `key`, or run `compute` once no matter how
    /// many callers ask concurrently. Errors are shared but not cached.
    ///
    /// # Errors
    /// The error `compute` produced.
    pub async fn get_or_compute<F>(
        self: &Arc<Self>,
        key: String,
        compute: F,
    ) -> Result<(Arc<Entry>, Outcome), ExplorerError>
    where
        F: Future<Output = Result<(Rendered, Vec<(HeaderName, HeaderValue)>), ExplorerError>>
            + Send
            + 'static,
    {
        if let Some(entry) = self.lookup(&key) {
            return Ok((entry, Outcome::Hit));
        }
        let (future, leader) = {
            let mut inflight = self.inflight.lock();
            if let Some(entry) = self.lookup(&key) {
                return Ok((entry, Outcome::Hit));
            }
            match inflight.get(&key) {
                Some(existing) => (existing.clone(), false),
                None => {
                    let shared = self.start(key.clone(), compute);
                    inflight.insert(key, shared.clone());
                    (shared, true)
                }
            }
        };
        let entry = future.await?;
        Ok((
            entry,
            if leader {
                Outcome::Miss
            } else {
                Outcome::Coalesced
            },
        ))
    }

    fn start<F>(self: &Arc<Self>, key: String, compute: F) -> Inflight
    where
        F: Future<Output = Result<(Rendered, Vec<(HeaderName, HeaderValue)>), ExplorerError>>
            + Send
            + 'static,
    {
        let this = Arc::clone(self);
        async move {
            let generation = this.generation();
            let outcome = AssertUnwindSafe(compute)
                .catch_unwind()
                .await
                .unwrap_or_else(|_| {
                    Err(ExplorerError::Upstream(
                        "internal error while computing response".to_owned(),
                    ))
                });
            let result = outcome.map(|(rendered, extra_headers)| {
                Arc::new(Entry::new(rendered, generation).with_extra_headers(extra_headers))
            });
            if let Ok(entry) = &result {
                this.entries.insert(key.clone(), Arc::clone(entry));
            }
            this.inflight.lock().remove(&key);
            result
        }
        .boxed()
        .shared()
    }
}

/// The last rendered version of a precomputed snapshot (tip, mempool, fees).
pub struct SnapshotSlot<T> {
    slot: ArcSwapOption<(T, Arc<Entry>)>,
}

impl<T> Default for SnapshotSlot<T> {
    fn default() -> Self {
        Self {
            slot: ArcSwapOption::empty(),
        }
    }
}

impl<T: Clone> SnapshotSlot<T> {
    /// Reuse the cached entry when `value` equals the snapshot it was rendered
    /// from (a hit costs a comparison, not a serialization); otherwise render.
    ///
    /// # Errors
    /// The error `render` produced.
    pub fn get_or_render(
        &self,
        value: &T,
        same: impl Fn(&T, &T) -> bool,
        render: impl FnOnce(&T) -> Result<Rendered, ExplorerError>,
    ) -> Result<(Arc<Entry>, Outcome), ExplorerError> {
        if let Some(current) = self.slot.load_full() {
            if same(&current.0, value) {
                return Ok((Arc::clone(&current.1), Outcome::Hit));
            }
        }
        let entry = Arc::new(Entry::new(render(value)?, 0));
        self.slot
            .store(Some(Arc::new((value.clone(), Arc::clone(&entry)))));
        Ok((entry, Outcome::Miss))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_clear_starts_a_new_epoch_and_a_block_does_not() {
        let cache = ResponseCache::new(1_024);
        cache.bump_generation();
        assert_eq!(cache.epoch(), 0);
        cache.clear();
        assert_eq!((cache.epoch(), cache.generation()), (1, 2));
    }

    fn hv(text: &'static str) -> HeaderValue {
        HeaderValue::from_static(text)
    }

    #[test]
    fn prefers_brotli_over_gzip() {
        assert_eq!(
            Encoding::negotiate(Some(&hv("gzip, deflate, br"))),
            Encoding::Brotli
        );
    }

    #[test]
    fn honours_zero_quality() {
        assert_eq!(
            Encoding::negotiate(Some(&hv("br;q=0, gzip"))),
            Encoding::Gzip
        );
        assert_eq!(
            Encoding::negotiate(Some(&hv("gzip;q=0"))),
            Encoding::Identity
        );
    }

    #[test]
    fn missing_header_means_identity() {
        assert_eq!(Encoding::negotiate(None), Encoding::Identity);
    }

    #[test]
    fn star_allows_brotli() {
        assert_eq!(Encoding::negotiate(Some(&hv("*"))), Encoding::Brotli);
    }

    #[test]
    fn etag_matching_handles_lists_weak_and_star() {
        let etag = etag_of(b"hello");
        let mut headers = HeaderMap::new();
        headers.insert(header::IF_NONE_MATCH, hv("\"nope\""));
        assert!(!if_none_match_hits(&headers, &etag));
        let list = format!("\"nope\", W/{}", etag.to_str().expect("ascii"));
        headers.insert(
            header::IF_NONE_MATCH,
            HeaderValue::from_str(&list).expect("valid"),
        );
        assert!(if_none_match_hits(&headers, &etag));
        headers.insert(header::IF_NONE_MATCH, hv("*"));
        assert!(if_none_match_hits(&headers, &etag));
    }

    #[test]
    fn gzip_and_brotli_roundtrip() {
        use std::io::Read;
        let data = vec![b'a'; 4000];
        let mut out = Vec::new();
        flate2::read::GzDecoder::new(&gzip(&data, 6)[..])
            .read_to_end(&mut out)
            .expect("gunzip");
        assert_eq!(out, data);
        let mut out = Vec::new();
        brotli::Decompressor::new(&brotli(&data, 5)[..], 4096)
            .read_to_end(&mut out)
            .expect("unbrotli");
        assert_eq!(out, data);
    }
}
