//! After a new block, ask for what the home page asks for, so that its visitors find the answers
//! computed, serialized and compressed.

use crate::routes;
use crate::state::AppState;
use abyss_core::Explorer;
use axum::body::Body;
use axum::http::{header, Request};
use axum::Router;
use std::sync::Arc;
use tokio::sync::{watch, Notify};
use tower::ServiceExt;

/// The requests of the home page (`frontend/src/views/home*.js`) that a new block changes.
pub const HOME_REQUESTS: [&str; 8] = [
    "/api/tip",
    "/api/blocks?limit=12",
    "/api/mempool",
    "/api/fees",
    "/api/network",
    "/api/pools?blocks=1008",
    "/api/mempool/history?range=24h",
    "/api/mempool/blocks/0/txs.bin?only=rates",
];
/// Both encodings browsers ask for; each is compressed once per response.
const ENCODINGS: [&str; 2] = ["br", "gzip"];

/// Ask each of [`HOME_REQUESTS`] once per encoding and drop the answers: the caches keep them.
async fn render(router: &Router) {
    for path in HOME_REQUESTS {
        for encoding in ENCODINGS {
            let request = Request::get(path)
                .header(header::ACCEPT_ENCODING, encoding)
                .body(Body::empty());
            let Ok(request) = request else {
                continue;
            };
            // The router's error type is `Infallible`; a failing route is a status code.
            let _answer = router.clone().oneshot(request).await;
        }
    }
}

/// Pre-render each time `changed` is notified. Notifications that arrive while rendering are
/// taken together.
pub(crate) async fn run<E: Explorer>(
    state: Arc<AppState<E>>,
    changed: Arc<Notify>,
    mut shutdown: watch::Receiver<bool>,
) {
    let router = routes::router::<E>().with_state(Arc::clone(&state));
    loop {
        tokio::select! {
            () = changed.notified() => {}
            _ = shutdown.wait_for(|stop| *stop) => return,
        }
        state.explorer.prepare_block_views().await;
        render(&router).await;
    }
}

#[cfg(test)]
mod tests {
    use super::HOME_REQUESTS;
    use std::collections::BTreeSet;

    const VIEWS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../frontend/src/views");

    /// The source of every module of the home view.
    fn home_sources() -> String {
        let entries = std::fs::read_dir(VIEWS).expect("frontend views");
        entries
            .map(|entry| entry.expect("entry").path())
            .filter(|path| {
                let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
                name.starts_with("home") && name.ends_with(".js")
            })
            .map(|path| std::fs::read_to_string(path).expect("view module"))
            .collect()
    }

    /// The text between `before` and the next `after`.
    fn between<'a>(text: &'a str, before: &str, after: char) -> &'a str {
        let start = text.find(before).expect(before) + before.len();
        let rest = &text[start..];
        &rest[..rest.find(after).expect("closing")]
    }

    /// Replace each `${...}` of a path by the value the page starts with.
    fn filled(path: &str, source: &str) -> String {
        let mut out = path.to_owned();
        while out.contains("${") {
            let name = between(&out, "${", '}').to_owned();
            let value = if name == "s.range" {
                between(source, " range: '", '\'')
            } else {
                between(source, &format!("const {name} = "), ';')
            };
            out = out.replace(&format!("${{{name}}}"), value);
        }
        out
    }

    /// Every API path the home view names in a string.
    fn requested(source: &str) -> BTreeSet<String> {
        let mut paths = BTreeSet::new();
        for quote in ['\'', '`'] {
            let opening = format!("{quote}/api/");
            for (at, _) in source.match_indices(&opening) {
                let literal = &source[at + 1..];
                let end = literal.find(quote).expect("closing quote");
                paths.insert(filled(&literal[..end], source));
            }
        }
        paths
    }

    #[test]
    fn home_requests_are_what_the_home_view_asks_for() {
        let listed: BTreeSet<String> = HOME_REQUESTS.iter().map(|&p| p.to_owned()).collect();
        assert_eq!(requested(&home_sources()), listed);
    }
}
