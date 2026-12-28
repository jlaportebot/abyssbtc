//! Command-line arguments and the validated run configuration.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{bail, ensure, Context, Result};
use clap::Parser;
use http::{HeaderName, HeaderValue};

use crate::targets::{parse_target, parse_urls_file, Target};

pub const DEFAULT_CONNECTIONS: usize = 16;
pub const DEFAULT_DURATION_SECS: u64 = 10;
pub const DEFAULT_WARMUP_SECS: u64 = 1;
pub const DEFAULT_TIMEOUT_MS: u64 = 10_000;

/// Raw command-line arguments, exactly as the user typed them.
#[derive(Debug, Parser)]
#[command(
    name = "abyss-bench",
    version,
    about = "HTTP/1.1 keep-alive load generator for Abyss"
)]
pub struct Cli {
    /// URLs to load (http:// only); requests rotate through all of them.
    #[arg(value_name = "URL")]
    pub urls: Vec<String>,

    /// Concurrent keep-alive connections, one worker each.
    #[arg(short, long, default_value_t = DEFAULT_CONNECTIONS, value_name = "N")]
    pub connections: usize,

    /// Test length in seconds (default 10 when neither -d nor -n is given).
    #[arg(short, long, value_name = "SECS", conflicts_with = "requests")]
    pub duration: Option<u64>,

    /// Total measured requests instead of a duration.
    #[arg(short = 'n', long, value_name = "N", conflicts_with = "duration")]
    pub requests: Option<u64>,

    /// Seconds of requests sent before recording starts.
    #[arg(long, default_value_t = DEFAULT_WARMUP_SECS, value_name = "SECS")]
    pub warmup: u64,

    /// Extra request header, repeatable, e.g. "Accept-Encoding: br".
    #[arg(short = 'H', long = "header", value_name = "K: V")]
    pub headers: Vec<String>,

    /// File with one URL per line (blank lines and # comments ignored).
    #[arg(long, value_name = "PATH")]
    pub urls_file: Option<PathBuf>,

    /// Print the summary as JSON instead of a table.
    #[arg(long)]
    pub json: bool,

    /// Per-request timeout in milliseconds.
    #[arg(long, default_value_t = DEFAULT_TIMEOUT_MS, value_name = "MS")]
    pub timeout: u64,
}

/// When a run stops: after a fixed time, or after a fixed number of measured requests.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunLimit {
    Duration(Duration),
    Requests(u64),
}

/// Validated run configuration shared by the engine and the output code.
#[derive(Debug)]
pub struct Config {
    pub targets: Vec<Target>,
    pub connections: usize,
    pub limit: RunLimit,
    pub warmup: Duration,
    pub headers: Vec<(HeaderName, HeaderValue)>,
    pub timeout: Duration,
    pub json: bool,
}

impl Config {
    /// Validates parsed arguments and loads the URL file, if one was given.
    pub fn from_cli(cli: Cli) -> Result<Self> {
        ensure!(cli.connections >= 1, "--connections must be at least 1");
        ensure!(cli.timeout >= 1, "--timeout must be at least 1 ms");
        let urls = gather_urls(&cli.urls, cli.urls_file.as_deref())?;
        let targets = urls
            .iter()
            .map(|url| parse_target(url))
            .collect::<Result<Vec<_>>>()?;
        let headers = cli
            .headers
            .iter()
            .map(|raw| parse_header(raw))
            .collect::<Result<Vec<_>>>()?;
        Ok(Self {
            targets,
            connections: cli.connections,
            limit: select_limit(cli.duration, cli.requests)?,
            warmup: Duration::from_secs(cli.warmup),
            headers,
            timeout: Duration::from_millis(cli.timeout),
            json: cli.json,
        })
    }
}

/// Chooses the run limit: `-n` wins when given, otherwise a duration (default 10 s).
pub fn select_limit(duration: Option<u64>, requests: Option<u64>) -> Result<RunLimit> {
    if let Some(total) = requests {
        ensure!(total >= 1, "--requests must be at least 1");
        return Ok(RunLimit::Requests(total));
    }
    let secs = duration.unwrap_or(DEFAULT_DURATION_SECS);
    ensure!(secs >= 1, "--duration must be at least 1 second");
    Ok(RunLimit::Duration(Duration::from_secs(secs)))
}

/// Parses a `Name: value` header line into a validated name and value.
pub fn parse_header(raw: &str) -> Result<(HeaderName, HeaderValue)> {
    let Some((name, value)) = raw.split_once(':') else {
        bail!("header must look like 'Name: value', got {raw:?}");
    };
    let name = HeaderName::from_bytes(name.trim().as_bytes())
        .with_context(|| format!("invalid header name in {raw:?}"))?;
    let value = HeaderValue::from_str(value.trim())
        .with_context(|| format!("invalid header value in {raw:?}"))?;
    Ok((name, value))
}

fn gather_urls(positional: &[String], urls_file: Option<&Path>) -> Result<Vec<String>> {
    let mut urls = positional.to_vec();
    if let Some(path) = urls_file {
        let content = fs::read_to_string(path)
            .with_context(|| format!("failed to read URLs from {}", path.display()))?;
        urls.extend(parse_urls_file(&content));
    }
    ensure!(
        !urls.is_empty(),
        "no URLs given: pass URL arguments or --urls-file"
    );
    Ok(urls)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<Cli, clap::Error> {
        Cli::try_parse_from(std::iter::once("abyss-bench").chain(args.iter().copied()))
    }

    #[test]
    fn applies_documented_defaults() {
        let cli = parse(&["http://127.0.0.1:1/"]).unwrap();
        assert_eq!(cli.connections, 16);
        assert_eq!(cli.warmup, 1);
        assert_eq!(cli.timeout, 10_000);
        assert!(cli.duration.is_none() && cli.requests.is_none());
        assert!(!cli.json);
    }

    #[test]
    fn duration_and_requests_are_mutually_exclusive() {
        assert!(parse(&["-d", "5", "-n", "10", "http://x/"]).is_err());
    }

    #[test]
    fn parses_repeated_headers_and_flags() {
        let cli = parse(&[
            "-c",
            "32",
            "-d",
            "5",
            "-H",
            "Accept-Encoding: br",
            "-H",
            "X-A: 1",
            "--json",
            "http://x/",
        ])
        .unwrap();
        assert_eq!(cli.connections, 32);
        assert_eq!(cli.headers.len(), 2);
        assert!(cli.json);
    }

    #[test]
    fn select_limit_prefers_requests_then_duration_then_default() {
        assert_eq!(select_limit(None, Some(7)).unwrap(), RunLimit::Requests(7));
        assert_eq!(
            select_limit(Some(3), None).unwrap(),
            RunLimit::Duration(Duration::from_secs(3))
        );
        assert_eq!(
            select_limit(None, None).unwrap(),
            RunLimit::Duration(Duration::from_secs(DEFAULT_DURATION_SECS))
        );
    }

    #[test]
    fn select_limit_rejects_zero() {
        assert!(select_limit(Some(0), None).is_err());
        assert!(select_limit(None, Some(0)).is_err());
    }

    #[test]
    fn parse_header_splits_on_first_colon_and_trims() {
        let (name, value) = parse_header("Accept-Encoding:  br ").unwrap();
        assert_eq!(name.as_str(), "accept-encoding");
        assert_eq!(value.to_str().unwrap(), "br");
        let (_, value) = parse_header("X-Url: http://a/b").unwrap();
        assert_eq!(value.to_str().unwrap(), "http://a/b");
    }

    #[test]
    fn parse_header_rejects_missing_colon_and_empty_name() {
        assert!(parse_header("no-colon-here").is_err());
        assert!(parse_header(": value").is_err());
    }

    #[test]
    fn from_cli_requires_a_url() {
        let cli = parse(&[]).unwrap();
        assert!(Config::from_cli(cli).is_err());
    }

    #[test]
    fn from_cli_builds_targets_and_limits() {
        let cli = parse(&["-c", "4", "-n", "100", "--warmup", "0", "http://a.test/x"]).unwrap();
        let config = Config::from_cli(cli).unwrap();
        assert_eq!(config.targets.len(), 1);
        assert_eq!(config.connections, 4);
        assert_eq!(config.limit, RunLimit::Requests(100));
        assert_eq!(config.warmup, Duration::ZERO);
    }

    #[test]
    fn from_cli_rejects_zero_connections() {
        let cli = parse(&["-c", "0", "http://a.test/"]).unwrap();
        assert!(Config::from_cli(cli).is_err());
    }

    #[test]
    fn from_cli_reads_urls_file_alongside_positional_urls() {
        let dir =
            Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("urls-test-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("urls.txt");
        fs::write(&file, "http://a.test/1\n# skip\nhttp://a.test/2\n").unwrap();
        let cli = parse(&["--urls-file", file.to_str().unwrap(), "http://a.test/0"]).unwrap();
        let config = Config::from_cli(cli).unwrap();
        fs::remove_dir_all(&dir).unwrap();
        let paths: Vec<&str> = config.targets.iter().map(|t| t.path.as_str()).collect();
        assert_eq!(paths, vec!["/0", "/1", "/2"]);
    }

    #[test]
    fn from_cli_reports_missing_urls_file() {
        let cli = parse(&["--urls-file", "/nonexistent/abyss-bench-urls.txt"]).unwrap();
        let err = Config::from_cli(cli).unwrap_err();
        assert!(err.to_string().contains("failed to read URLs"));
    }
}
