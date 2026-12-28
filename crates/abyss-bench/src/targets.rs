//! Target URLs: parsing, the URL file format, and round-robin rotation.

use anyhow::{bail, Context, Result};
use http::uri::PathAndQuery;
use http::Uri;

const DEFAULT_HTTP_PORT: u16 = 80;
const ROOT_PATH: &str = "/";

/// A parsed `http://` URL, split into what a worker needs to connect and request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    /// `host:port` passed to `TcpStream::connect`.
    pub addr: String,
    /// Value of the `Host` header (authority including any explicit port).
    pub host_header: String,
    /// Request target, e.g. `/block/0?x=1`.
    pub path: String,
}

/// Parses one `http://host[:port][/path]` URL.
pub fn parse_target(raw: &str) -> Result<Target> {
    let uri: Uri = raw.parse().with_context(|| format!("invalid URL {raw}"))?;
    if uri.scheme_str() != Some("http") {
        bail!("only http:// URLs are supported: {raw}");
    }
    let Some(authority) = uri.authority() else {
        bail!("URL has no host: {raw}");
    };
    let port = authority.port_u16().unwrap_or(DEFAULT_HTTP_PORT);
    let path = uri.path_and_query().map_or(ROOT_PATH, PathAndQuery::as_str);
    Ok(Target {
        addr: format!("{}:{port}", authority.host()),
        host_header: authority.as_str().to_string(),
        path: path.to_string(),
    })
}

/// Splits a URLs file into entries: one URL per line, blank lines and `#` comments skipped.
pub fn parse_urls_file(content: &str) -> Vec<String> {
    content
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(str::to_string)
        .collect()
}

/// Cycles through target indices; each worker starts at a different offset so a
/// mixed workload is spread evenly across connections from the first request.
#[derive(Debug, Clone)]
pub struct Rotation {
    len: usize,
    cursor: usize,
}

impl Rotation {
    /// Creates a rotation over `len` targets starting at `start` (taken modulo `len`).
    pub fn new(len: usize, start: usize) -> Self {
        let len = len.max(1);
        Self {
            len,
            cursor: start % len,
        }
    }

    /// Returns the next index and advances the cursor, wrapping at `len`.
    pub fn next_index(&mut self) -> usize {
        let current = self.cursor;
        self.cursor = (self.cursor + 1) % self.len;
        current
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_host_port_and_path_with_query() {
        let target = parse_target("http://127.0.0.1:18080/block/0?x=1").unwrap();
        assert_eq!(target.addr, "127.0.0.1:18080");
        assert_eq!(target.host_header, "127.0.0.1:18080");
        assert_eq!(target.path, "/block/0?x=1");
    }

    #[test]
    fn defaults_port_80_and_root_path() {
        let target = parse_target("http://example.test").unwrap();
        assert_eq!(target.addr, "example.test:80");
        assert_eq!(target.host_header, "example.test");
        assert_eq!(target.path, "/");
    }

    #[test]
    fn rejects_https_urls() {
        let err = parse_target("https://example.test/").unwrap_err();
        assert!(err.to_string().contains("only http://"));
    }

    #[test]
    fn rejects_url_without_host() {
        assert!(parse_target("http:///path").is_err());
    }

    #[test]
    fn urls_file_skips_blank_lines_and_comments() {
        let content = "  http://a.test/1 \n\n# comment\nhttp://a.test/2\n";
        assert_eq!(
            parse_urls_file(content),
            vec!["http://a.test/1".to_string(), "http://a.test/2".to_string()]
        );
    }

    #[test]
    fn rotation_cycles_through_all_indices_in_order() {
        let mut rotation = Rotation::new(3, 0);
        let picked: Vec<usize> = (0..7).map(|_| rotation.next_index()).collect();
        assert_eq!(picked, vec![0, 1, 2, 0, 1, 2, 0]);
    }

    #[test]
    fn rotation_start_offset_spreads_workers() {
        let mut second_worker = Rotation::new(3, 1);
        assert_eq!(second_worker.next_index(), 1);
        assert_eq!(second_worker.next_index(), 2);
        let mut wrapped = Rotation::new(3, 4);
        assert_eq!(wrapped.next_index(), 1);
    }

    #[test]
    fn rotation_over_single_target_always_returns_zero() {
        let mut rotation = Rotation::new(1, 5);
        assert!((0..4).all(|_| rotation.next_index() == 0));
    }
}
