//! What every request and answer goes through: the host name check and the browser protections.

use crate::error::ApiError;
use axum::extract::{Request, State};
use axum::http::uri::Authority;
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use std::net::{Ipv4Addr, Ipv6Addr};
use std::sync::Arc;

/// State of the security middleware.
pub(crate) struct Security {
    allowed_hosts: Vec<String>,
    policy: HeaderValue,
}

impl Security {
    pub(crate) fn new(allowed_hosts: &[String], policy: HeaderValue) -> Arc<Self> {
        Arc::new(Self {
            policy,
            allowed_hosts: allowed_hosts.iter().map(|h| bare(h).to_owned()).collect(),
        })
    }

    /// Whether `authority` (`host[:port]`) names this server: by address, as `localhost`, or by
    /// a configured name.
    fn is_known(&self, authority: &str) -> bool {
        let Ok(parsed) = authority.parse::<Authority>() else {
            return false;
        };
        if authority.contains('@') {
            return false;
        }
        let host = bare(parsed.host());
        if let Some(v6) = host.strip_prefix('[').and_then(|h| h.strip_suffix(']')) {
            return v6.parse::<Ipv6Addr>().is_ok();
        }
        host.parse::<Ipv4Addr>().is_ok()
            || host.eq_ignore_ascii_case("localhost")
            || self
                .allowed_hosts
                .iter()
                .any(|a| a.eq_ignore_ascii_case(host))
    }

    fn protect(&self, headers: &mut HeaderMap) {
        headers.insert(header::CONTENT_SECURITY_POLICY, self.policy.clone());
        for (name, value) in [
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (header::X_FRAME_OPTIONS, "DENY"),
            (header::REFERRER_POLICY, "no-referrer"),
        ] {
            headers.insert(name, HeaderValue::from_static(value));
        }
    }

    /// A request without any name is not from a browser and passes.
    fn accepts(&self, request: &Request) -> bool {
        let target = request.uri().authority().map(Authority::as_str);
        if target.is_some_and(|name| !self.is_known(name)) {
            return false;
        }
        let mut hosts = request.headers().get_all(header::HOST).iter();
        match (hosts.next(), hosts.next()) {
            (None, _) => true,
            (Some(host), None) => host.to_str().is_ok_and(|h| self.is_known(h)),
            (Some(_), Some(_)) => false,
        }
    }
}

/// A host name without the dot that marks it as fully qualified.
fn bare(host: &str) -> &str {
    host.strip_suffix('.').unwrap_or(host)
}

/// Middleware: answer 421 to requests addressed to a name that is not ours, and put the browser
/// protections on every answer.
pub(crate) async fn enforce(
    State(security): State<Arc<Security>>,
    request: Request,
    next: Next,
) -> Response {
    let mut response = if security.accepts(&request) {
        next.run(request).await
    } else {
        misdirected()
    };
    security.protect(response.headers_mut());
    response
}

fn misdirected() -> Response {
    let mut response =
        ApiError::bad_request("unknown host name (see allowed_hosts)").into_response();
    *response.status_mut() = StatusCode::MISDIRECTED_REQUEST;
    response
}
