//! `GET /api/network/days` with `from`, `to` or `step`: a slice or a coarser series.

use crate::error::ApiError;
use crate::routes::parse_query;
use crate::state::AppState;
use abyss_core::api::NetworkDay;
use abyss_core::Explorer;
use axum::http::{HeaderMap, Uri};
use axum::response::Response;
use serde::Deserialize;
use std::sync::Arc;
use std::time::Instant;

/// The widest bucket: ten years.
const MAX_STEP: u32 = 3_650;

#[derive(Debug, Default, Deserialize)]
struct DaysQuery {
    from: Option<u32>,
    to: Option<u32>,
    step: Option<u32>,
}

/// The checked parameters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Selection {
    from: u32,
    to: u32,
    step: u32,
}

impl DaysQuery {
    fn checked(&self) -> Result<Selection, ApiError> {
        let selection = Selection {
            from: self.from.unwrap_or(0),
            to: self.to.unwrap_or(u32::MAX),
            step: self.step.unwrap_or(1),
        };
        if selection.step == 0 || selection.step > MAX_STEP {
            return Err(ApiError::bad_request(format!(
                "step must be between 1 and {MAX_STEP}"
            )));
        }
        if selection.from > selection.to {
            return Err(ApiError::bad_request("from must not be after to"));
        }
        Ok(selection)
    }
}

/// One row for the days of a bucket; `days` is not empty.
fn merged(days: &[NetworkDay]) -> NetworkDay {
    let (first, last) = (&days[0], &days[days.len() - 1]);
    NetworkDay {
        day: first.day,
        blocks: days.iter().map(|d| d.blocks).sum(),
        first_height: first.first_height,
        difficulty: last.difficulty,
        hashrate: days.iter().map(|d| d.hashrate).sum::<f64>() / days.len() as f64,
    }
}

/// The selected rows of `days`, which are in ascending day order.
fn select(days: &[NetworkDay], pick: Selection) -> Vec<NetworkDay> {
    let start = days.partition_point(|d| d.day < pick.from);
    let end = days.partition_point(|d| d.day <= pick.to);
    days[start..end]
        .chunk_by(|a, b| a.day / pick.step == b.day / pick.step)
        .map(merged)
        .collect()
}

/// Answer a request that names a range or a step, cached like any other JSON route.
pub(crate) async fn ranged<E: Explorer>(
    st: Arc<AppState<E>>,
    uri: &Uri,
    headers: &HeaderMap,
    started: Instant,
) -> Result<Response, ApiError> {
    let pick = parse_query::<DaysQuery>(uri)?.checked()?;
    let key = format!(
        "network/days?from={}&to={}&step={}",
        pick.from, pick.to, pick.step
    );
    let explorer = Arc::clone(&st.explorer);
    st.serve_json(headers, started, key, async move {
        let fresh = explorer.network_days().await?;
        Ok(abyss_core::Fresh::new(
            select(&fresh.value, pick),
            fresh.freshness,
        ))
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(day: u32, hashrate: f64) -> NetworkDay {
        NetworkDay {
            day,
            blocks: 144,
            first_height: day * 144,
            difficulty: f64::from(day),
            hashrate,
        }
    }

    fn pick(from: u32, to: u32, step: u32) -> Selection {
        Selection { from, to, step }
    }

    #[test]
    fn from_and_to_are_inclusive() {
        let days: Vec<_> = (10..20).map(|d| day(d, 1.0)).collect();
        let got: Vec<u32> = select(&days, pick(12, 14, 1))
            .iter()
            .map(|d| d.day)
            .collect();
        assert_eq!(got, [12, 13, 14]);
        assert!(select(&days, pick(30, 40, 1)).is_empty());
    }

    #[test]
    fn a_step_merges_days_of_the_same_bucket() {
        let days = [day(9, 1.0), day(10, 2.0), day(11, 4.0), day(20, 8.0)];
        let got = select(&days, pick(0, u32::MAX, 10));
        assert_eq!(got.len(), 3);
        assert_eq!(
            (got[1].day, got[1].blocks, got[1].first_height),
            (10, 288, 1_440)
        );
        assert_eq!((got[1].difficulty, got[1].hashrate), (11.0, 3.0));
    }

    #[test]
    fn bad_parameters_are_refused() {
        let query = |from, to, step| DaysQuery { from, to, step }.checked();
        assert!(query(None, None, Some(0)).is_err());
        assert!(query(None, None, Some(MAX_STEP + 1)).is_err());
        assert!(query(Some(2), Some(1), None).is_err());
        assert!(query(None, None, None).is_ok());
    }
}
