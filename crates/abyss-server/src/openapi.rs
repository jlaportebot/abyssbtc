//! `GET /api/openapi.json`: the OpenAPI description of the API, kept in `docs/openapi.json`.

use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE};
use axum::response::IntoResponse;
use axum::routing::get;
use axum::Router;

const DOCUMENT: &str = include_str!("../../../docs/openapi.json");
/// The document only changes with the server binary.
const MAX_AGE: &str = "public, max-age=3600";

/// The route serving the document.
pub(crate) fn routes<S: Clone + Send + Sync + 'static>() -> Router<S> {
    Router::new().route("/api/openapi.json", get(document))
}

async fn document() -> impl IntoResponse {
    let headers = [(CONTENT_TYPE, "application/json"), (CACHE_CONTROL, MAX_AGE)];
    (headers, DOCUMENT)
}

#[cfg(test)]
mod tests {
    use super::DOCUMENT;
    use crate::routes::ROUTE_LABELS;
    use std::collections::BTreeSet;

    /// Every source file that registers routes.
    const ROUTERS: [&str; 10] = [
        include_str!("routes.rs"),
        include_str!("exposure/mod.rs"),
        include_str!("chain_data.rs"),
        include_str!("export_routes.rs"),
        include_str!("export_history.rs"),
        include_str!("profile_routes.rs"),
        include_str!("replacement_routes.rs"),
        include_str!("openapi.rs"),
        include_str!("lib.rs"),
        include_str!("wallet.rs"),
    ];

    /// The `(method, /api/... literal)` pairs that follow `.route(` (not this test module's own).
    fn registered() -> BTreeSet<(String, String)> {
        ROUTERS
            .iter()
            .flat_map(|source| source.split(".route(").skip(1))
            .filter_map(|rest| {
                let (path, after) = rest.trim_start().strip_prefix('"')?.split_once('"')?;
                let handler = after.trim_start_matches(|c: char| c == ',' || c.is_whitespace());
                let (method, _) = handler.split_once('(')?;
                Some((method.to_owned(), path.to_owned()))
            })
            .filter(|(_, path)| path.starts_with("/api/"))
            .collect()
    }

    fn documented() -> BTreeSet<(String, String)> {
        let doc: serde_json::Value = serde_json::from_str(DOCUMENT).expect("valid JSON");
        let paths = doc["paths"].as_object().expect("paths");
        paths
            .iter()
            .flat_map(|(path, operations)| {
                let methods = operations.as_object().expect("operations").keys();
                methods.map(|method| (method.clone(), path.clone()))
            })
            .collect()
    }

    #[test]
    fn every_route_is_documented_and_every_documented_path_routed() {
        assert_eq!(documented(), registered());
    }

    #[test]
    fn every_documented_path_is_counted_by_name_in_the_metrics() {
        let counted: BTreeSet<String> = ROUTE_LABELS
            .iter()
            .filter(|label| label.starts_with("/api/"))
            .map(|label| (*label).to_owned())
            .collect();
        let paths: BTreeSet<String> = documented().into_iter().map(|(_, path)| path).collect();
        assert_eq!(paths, counted);
    }
}
