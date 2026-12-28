//! Priority lanes for RPC calls.
//!
//! An interactive call (a user is waiting for the answer) takes only the
//! shared semaphore. A background call additionally holds a background-only
//! permit, so at least `reserved_interactive` shared slots can never be
//! taken by background work.

use std::future::Future;

use tokio::task_local;

/// Which queue an RPC call waits in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lane {
    /// A user is waiting for the answer (default).
    Interactive,
    /// Bulk or proactive work; never uses the reserved slots.
    Background,
}

task_local! {
    static LANE: Lane;
}

/// Run `fut` with every RPC call inside it in `lane` (tokio task-local:
/// spawned tasks do NOT inherit it).
pub async fn in_lane<F: Future>(lane: Lane, fut: F) -> F::Output {
    LANE.scope(lane, fut).await
}

/// The lane of the current task; `Interactive` outside any `in_lane`.
pub fn current_lane() -> Lane {
    LANE.try_with(|lane| *lane).unwrap_or(Lane::Interactive)
}

/// `fut`, run in the lane of the task that calls this function.
///
/// Task-local values do not cross `tokio::spawn` or `JoinSet::spawn`: wrap a
/// future in `inherit_lane` before spawning it, so its RPC calls keep the lane
/// of the work that spawned them instead of falling back to
/// [`Lane::Interactive`].
pub fn inherit_lane<F: Future>(fut: F) -> impl Future<Output = F::Output> {
    LANE.scope(current_lane(), fut)
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn lane_of_spawned<F>(lane: Lane, spawn: F) -> Lane
    where
        F: FnOnce() -> tokio::task::JoinHandle<Lane>,
    {
        in_lane(lane, async { spawn().await.expect("spawned task joins") }).await
    }

    #[tokio::test]
    async fn spawned_task_without_inherit_lane_is_interactive() {
        let lane =
            lane_of_spawned(Lane::Background, || tokio::spawn(async { current_lane() })).await;
        assert_eq!(lane, Lane::Interactive);
    }

    #[tokio::test]
    async fn inherit_lane_carries_background_into_a_spawned_task() {
        let lane = lane_of_spawned(Lane::Background, || {
            tokio::spawn(inherit_lane(async { current_lane() }))
        })
        .await;
        assert_eq!(lane, Lane::Background);
    }

    #[tokio::test]
    async fn inherit_lane_outside_any_lane_is_interactive() {
        let lane = tokio::spawn(inherit_lane(async { current_lane() }))
            .await
            .expect("spawned task joins");
        assert_eq!(lane, Lane::Interactive);
    }
}
