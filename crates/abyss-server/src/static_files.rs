//! In-memory static frontend: every file preloaded with compressed variants.

use crate::cache::{Entry, Rendered};
use abyss_core::Freshness;
use bytes::Bytes;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

/// Directory nesting limit while scanning.
const MAX_DEPTH: usize = 16;
/// Minimum length of a content-hash segment in a file name.
const MIN_HASH_LEN: usize = 8;
/// URL prefix of the hashed build assets; these never fall back to `index.html`.
const ASSETS_PREFIX: &str = "/assets/";

/// Why the static directory could not be loaded.
#[derive(Debug, thiserror::Error)]
#[error("failed to read static path {path}")]
pub struct StaticError {
    path: PathBuf,
    #[source]
    source: std::io::Error,
}

/// All static files, keyed by URL path (`/assets/app-1a2b3c4d.js`).
#[derive(Default)]
pub struct StaticFiles {
    files: HashMap<String, Arc<Entry>>,
    index: Option<Arc<Entry>>,
}

impl StaticFiles {
    /// Load and precompress everything under `dir`.
    ///
    /// # Errors
    /// [`StaticError`] if the directory or a file in it cannot be read.
    pub fn load(dir: &Path) -> Result<Self, StaticError> {
        let mut files = HashMap::new();
        scan(dir, dir, 0, &mut files)?;
        let index = files.get("/index.html").cloned();
        Ok(Self { files, index })
    }

    /// Whether nothing was loaded.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    /// Bytes held: bodies and their compressed variants.
    #[must_use]
    pub fn bytes(&self) -> u64 {
        self.files.values().map(|f| f.heap_bytes() as u64).sum()
    }

    /// The page every route of the frontend is served from.
    pub(crate) fn index_page(&self) -> Option<&[u8]> {
        self.index.as_ref().map(|entry| entry.body().as_ref())
    }

    /// Number of files.
    #[must_use]
    pub fn len(&self) -> usize {
        self.files.len()
    }

    /// The entry for a request path: exact file, or `index.html` for SPA routes.
    #[must_use]
    pub fn lookup(&self, path: &str) -> Option<&Arc<Entry>> {
        let path = if path == "/" { "/index.html" } else { path };
        if let Some(file) = self.files.get(path) {
            return Some(file);
        }
        if has_extension(path) || is_under_assets(path) {
            return None;
        }
        self.index.as_ref()
    }
}

/// Asset URLs name files, so a miss under `/assets/` must be a 404, not HTML.
fn is_under_assets(path: &str) -> bool {
    path.starts_with(ASSETS_PREFIX)
}

fn has_extension(path: &str) -> bool {
    path.rsplit('/')
        .next()
        .is_some_and(|name| name.contains('.'))
}

fn scan(
    root: &Path,
    dir: &Path,
    depth: usize,
    out: &mut HashMap<String, Arc<Entry>>,
) -> Result<(), StaticError> {
    let wrap = |path: &Path| {
        let path = path.to_owned();
        move |source| StaticError { path, source }
    };
    if depth > MAX_DEPTH {
        return Ok(());
    }
    for item in std::fs::read_dir(dir).map_err(wrap(dir))? {
        let item = item.map_err(wrap(dir))?;
        let path = item.path();
        let kind = item.file_type().map_err(wrap(&path))?;
        if kind.is_dir() {
            scan(root, &path, depth + 1, out)?;
        } else if kind.is_file() {
            let body = std::fs::read(&path).map_err(wrap(&path))?;
            let url = url_path(root, &path);
            out.insert(url.clone(), Arc::new(entry_for(&url, body)));
        }
    }
    Ok(())
}

fn url_path(root: &Path, file: &Path) -> String {
    let relative = file.strip_prefix(root).unwrap_or(file);
    let parts: Vec<String> = relative
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    format!("/{}", parts.join("/"))
}

fn entry_for(url: &str, body: Vec<u8>) -> Entry {
    let freshness = if is_content_hashed(url) {
        Freshness::Immutable
    } else {
        Freshness::MaxAge(Duration::ZERO)
    };
    Entry::precompressed(Rendered {
        body: Bytes::from(body),
        content_type: content_type_for(url),
        freshness,
    })
}

/// Hashed names are safe to cache forever: anything under `/assets/` or with
/// a trailing 8+ hex-digit segment (`app-1a2b3c4d.js`, `app.1a2b3c4d.css`).
fn is_content_hashed(url: &str) -> bool {
    if url.starts_with(ASSETS_PREFIX) {
        return true;
    }
    let name = url.rsplit('/').next().unwrap_or(url);
    let stem = name.rsplit_once('.').map_or(name, |(stem, _)| stem);
    stem.rsplit(['-', '.']).next().is_some_and(|seg| {
        stem.len() > seg.len()
            && seg.len() >= MIN_HASH_LEN
            && seg.bytes().all(|b| b.is_ascii_hexdigit())
    })
}

fn content_type_for(url: &str) -> &'static str {
    let extension = url.rsplit_once('.').map_or("", |(_, ext)| ext);
    match extension.to_ascii_lowercase().as_str() {
        "html" | "htm" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" | "map" | "webmanifest" => "application/json",
        "svg" => "image/svg+xml",
        "wasm" => "application/wasm",
        "txt" => "text/plain; charset=utf-8",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "gif" => "image/gif",
        "ico" => "image/x-icon",
        "woff2" => "font/woff2",
        "woff" => "font/woff",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hashed_names_are_detected() {
        assert!(is_content_hashed("/assets/anything.js"));
        assert!(is_content_hashed("/app-1a2b3c4d.js"));
        assert!(is_content_hashed("/chunk.deadbeef01.css"));
        assert!(!is_content_hashed("/index.html"));
        assert!(!is_content_hashed("/favicon.svg"));
        assert!(!is_content_hashed("/deadbeef.js"));
    }

    #[test]
    fn assets_prefix_never_falls_back_to_index() {
        let files = StaticFiles {
            files: HashMap::new(),
            index: Some(Arc::new(entry_for(
                "/index.html",
                b"<!doctype html>".to_vec(),
            ))),
        };
        assert!(files.lookup("/assets/app.js/").is_none());
        assert!(files.lookup("/assets/missing").is_none());
        assert!(files.lookup("/block/977374").is_some());
    }

    #[test]
    fn extension_detection_only_looks_at_last_segment() {
        assert!(has_extension("/a/b.js"));
        assert!(!has_extension("/block/123"));
        assert!(!has_extension("/v1.2/block"));
    }
}
