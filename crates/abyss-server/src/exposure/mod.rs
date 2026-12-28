//! `GET /api/address/{addr}/exposure`: the labelled entities an address's money came from and
//! went to. The walk is `abyss_trace::exposure`; this is the route and its jobs.

mod jobs;
mod run;

use crate::cache::{Entry, Outcome};
use crate::error::ApiError;
use crate::routes::{bounded, check_address, parse_query};
use crate::state::AppState;
use abyss_core::api::{
    ExposureDirection, DEFAULT_EXPOSURE_DEPTH, DEFAULT_EXPOSURE_TXS, MAX_EXPOSURE_DEPTH,
    MAX_EXPOSURE_TXS,
};
use abyss_core::script::{address_of, script_of};
use abyss_core::{Explorer, ExplorerError};
use axum::extract::{Path, State};
use axum::http::{HeaderMap, Uri};
use axum::response::Response;
use axum::routing::get;
use axum::Router;
use jobs::{Answered, Jobs, Limits, Stamp};
use serde::Deserialize;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Two analyses compute at once; an unasked one stops after five missed polls of `Retry-After`.
const LIMITS: Limits = Limits {
    running: 2,
    pending: 16,
    kept: 64,
    unasked: Duration::from_secs(10),
    failed: Duration::from_secs(30),
    grace: Duration::from_secs(30),
};

/// How long an answer with `complete: false` is kept: a second run finds the caches warm and
/// reads further.
const PARTIAL_LIFETIME: Duration = Duration::from_secs(60);

/// A finished analysis, rendered.
#[derive(Clone)]
struct Answer {
    entry: Arc<Entry>,
    complete: bool,
}

impl Answered for Answer {
    fn lifetime(&self) -> Option<Duration> {
        (!self.complete).then_some(PARTIAL_LIFETIME)
    }
}

/// The exposure analyses of one server.
pub(crate) struct ExposureJobs(Jobs<Answer>);

impl Default for ExposureJobs {
    fn default() -> Self {
        Self(Jobs::new(LIMITS))
    }
}

/// The exposure route.
pub(crate) fn routes<E: Explorer>() -> Router<Arc<AppState<E>>> {
    Router::new().route("/api/address/{addr}/exposure", get(exposure::<E>))
}

#[derive(Deserialize)]
struct ExposureQuery {
    dir: Option<ExposureDirection>,
    depth: Option<u32>,
    txs: Option<u32>,
}

/// The address as transactions spell it: the walk compares strings.
fn canonical(address: &str) -> Result<String, ApiError> {
    check_address(address)?;
    let script = script_of(address).map_err(|e| ApiError::bad_request(e.to_string()))?;
    address_of(script.as_bytes()).ok_or_else(|| ApiError::bad_request("the script has no address"))
}

fn question(address: &str, uri: &Uri) -> Result<run::Question, ApiError> {
    let address = canonical(address)?;
    let query: ExposureQuery = parse_query(uri)?;
    let depth = bounded(
        query.depth,
        DEFAULT_EXPOSURE_DEPTH.into(),
        MAX_EXPOSURE_DEPTH.into(),
        "depth",
    )?;
    let txs = bounded(query.txs, DEFAULT_EXPOSURE_TXS, MAX_EXPOSURE_TXS, "txs")?;
    Ok(run::Question {
        address,
        direction: query.dir.unwrap_or_default(),
        depth: u8::try_from(depth).unwrap_or(MAX_EXPOSURE_DEPTH),
        txs,
    })
}

/// `200` with the finished analysis, or `202` while it is computed.
async fn exposure<E: Explorer>(
    State(st): State<Arc<AppState<E>>>,
    Path(addr): Path<String>,
    uri: Uri,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let started = Instant::now();
    let question = question(&addr, &uri)?;
    // The generation is read before the index, as for the address itself; the walk keeps this
    // one index, so a reload in the middle cannot mix two label sets.
    let key = format!("{question:?}@{}", st.labels.generation());
    let index = st.labels.index();
    let history = run::history(Arc::clone(&st.explorer), question.clone());
    let explorer = Arc::clone(&st.explorer);
    let analyse = move |history| run::analyse(explorer, index, question, history);
    let stamp = Stamp {
        generation: st.cache.generation(),
        epoch: st.cache.epoch(),
    };
    match st.exposures.0.ask(&key, stamp, history, analyse)? {
        Some(answer) => Ok(st
            .finish(&headers, started, answer.entry, Outcome::Hit)
            .await),
        None => Err(ExplorerError::Pending(
            "the analysis is running; ask again shortly".to_owned(),
        )
        .into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use abyss_core::Freshness;

    #[test]
    fn only_a_partial_answer_has_a_lifetime() {
        let rendered = crate::cache::Rendered::json(b"{}".to_vec(), Freshness::UntilNextBlock);
        let entry = Arc::new(Entry::new(rendered, 0));
        let answer = |complete| Answer {
            entry: Arc::clone(&entry),
            complete,
        };
        assert_eq!(answer(true).lifetime(), None);
        assert_eq!(answer(false).lifetime(), Some(PARTIAL_LIFETIME));
    }
}
