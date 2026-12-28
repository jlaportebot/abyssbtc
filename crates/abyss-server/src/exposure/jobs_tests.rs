//! The job registry: concurrency, cancellation, keeping and refusing.

use super::*;
use abyss_chain::current_lane;
use std::sync::atomic::{AtomicUsize, Ordering};

const LIMITS: Limits = Limits {
    running: 2,
    pending: 4,
    kept: 2,
    unasked: Duration::from_secs(10),
    failed: Duration::from_secs(30),
    grace: Duration::from_secs(30),
};

impl Answered for u32 {}
impl Answered for Lane {}

/// An answer that may only be kept for a while.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Brief(Option<Duration>);

impl Answered for Brief {
    fn lifetime(&self) -> Option<Duration> {
        self.0
    }
}

fn at(generation: u64, epoch: u64) -> Stamp {
    Stamp { generation, epoch }
}

/// Ask for `key` at `stamp`; its answer comes at once and lives `lifetime`.
fn brief(jobs: &Jobs<Brief>, stamp: Stamp, lifetime: Option<u64>) -> Option<Brief> {
    let answer = Brief(lifetime.map(Duration::from_secs));
    jobs.ask("a", stamp, async {}, move |()| async { Ok(answer) })
        .expect("accepted")
}

/// Counts the jobs computing now, and the most seen at once.
#[derive(Default)]
struct Gauge {
    now: AtomicUsize,
    most: AtomicUsize,
    dropped: AtomicUsize,
}

struct Running(Arc<Gauge>);

impl Running {
    fn start(gauge: &Arc<Gauge>) -> Self {
        let now = gauge.now.fetch_add(1, Ordering::SeqCst) + 1;
        gauge.most.fetch_max(now, Ordering::SeqCst);
        Self(Arc::clone(gauge))
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.0.now.fetch_sub(1, Ordering::SeqCst);
        self.0.dropped.fetch_add(1, Ordering::SeqCst);
    }
}

/// Ask for `key`, whose work takes `secs` and answers 7.
fn ask(jobs: &Jobs<u32>, gauge: &Arc<Gauge>, key: &str, secs: u64) -> Option<u32> {
    try_ask(jobs, gauge, key, secs).expect("accepted")
}

fn try_ask(
    jobs: &Jobs<u32>,
    gauge: &Arc<Gauge>,
    key: &str,
    secs: u64,
) -> Result<Option<u32>, ExplorerError> {
    let gauge = Arc::clone(gauge);
    jobs.ask(key, Stamp::default(), async {}, move |()| async move {
        let _running = Running::start(&gauge);
        tokio::time::sleep(Duration::from_secs(secs)).await;
        Ok(7)
    })
}

async fn pass(secs: u64) {
    tokio::time::sleep(Duration::from_secs(secs)).await;
}

#[tokio::test(start_paused = true)]
async fn at_most_two_compute_at_once_and_the_others_wait_their_turn() {
    let (jobs, gauge) = (Jobs::new(LIMITS), Arc::<Gauge>::default());
    for key in ["a", "b", "c"] {
        assert_eq!(ask(&jobs, &gauge, key, 5), None);
    }
    pass(1).await;
    assert_eq!(gauge.now.load(Ordering::SeqCst), 2);
    pass(9).await;
    for key in ["a", "b", "c"] {
        ask(&jobs, &gauge, key, 5);
    }
    pass(2).await;
    assert_eq!(ask(&jobs, &gauge, "c", 5), Some(7));
    assert_eq!(gauge.most.load(Ordering::SeqCst), 2);
}

#[tokio::test(start_paused = true)]
async fn a_job_nobody_asks_about_is_dropped() {
    let (jobs, gauge) = (Jobs::new(LIMITS), Arc::<Gauge>::default());
    ask(&jobs, &gauge, "a", 1_000);
    pass(8).await;
    ask(&jobs, &gauge, "a", 1_000);
    pass(8).await;
    assert_eq!(gauge.now.load(Ordering::SeqCst), 1, "still asked about");
    pass(3).await;
    assert_eq!(gauge.now.load(Ordering::SeqCst), 0);
    assert_eq!(gauge.dropped.load(Ordering::SeqCst), 1);
}

#[tokio::test(start_paused = true)]
async fn too_many_pending_questions_are_refused() {
    let (jobs, gauge) = (Jobs::new(LIMITS), Arc::<Gauge>::default());
    for key in ["a", "b", "c", "d"] {
        ask(&jobs, &gauge, key, 5);
    }
    let refused = try_ask(&jobs, &gauge, "e", 5);
    assert!(matches!(refused, Err(ExplorerError::TooBusy(_))));
    assert_eq!(ask(&jobs, &gauge, "a", 5), None, "a known one is not");
}

#[tokio::test(start_paused = true)]
async fn an_older_answer_of_another_block_is_computed_again() {
    let jobs: Jobs<Brief> = Jobs::new(LIMITS);
    brief(&jobs, at(0, 0), None);
    pass(31).await;
    assert!(brief(&jobs, at(0, 0), None).is_some(), "same block: kept");
    assert_eq!(brief(&jobs, at(1, 0), None), None);
}

#[tokio::test(start_paused = true)]
async fn an_answer_just_finished_is_served_although_a_block_arrived() {
    let jobs: Jobs<Brief> = Jobs::new(LIMITS);
    brief(&jobs, at(0, 0), None);
    pass(29).await;
    assert!(brief(&jobs, at(1, 0), None).is_some());
}

#[tokio::test(start_paused = true)]
async fn no_answer_from_before_a_reorg_is_served() {
    let jobs: Jobs<Brief> = Jobs::new(LIMITS);
    brief(&jobs, at(0, 0), None);
    pass(1).await;
    assert_eq!(brief(&jobs, at(1, 1), None), None);
}

#[tokio::test(start_paused = true)]
async fn an_answer_with_a_lifetime_is_computed_again_after_it() {
    let jobs: Jobs<Brief> = Jobs::new(LIMITS);
    brief(&jobs, at(0, 0), Some(60));
    pass(59).await;
    assert!(brief(&jobs, at(0, 0), Some(60)).is_some());
    pass(2).await;
    assert_eq!(brief(&jobs, at(0, 0), Some(60)), None);
}

#[tokio::test(start_paused = true)]
async fn only_the_newest_answers_are_kept() {
    let (jobs, gauge) = (Jobs::new(LIMITS), Arc::<Gauge>::default());
    for key in ["a", "b", "c"] {
        ask(&jobs, &gauge, key, 1);
        pass(2).await;
    }
    assert_eq!(ask(&jobs, &gauge, "c", 1), Some(7));
    assert_eq!(ask(&jobs, &gauge, "b", 1), Some(7));
    assert_eq!(ask(&jobs, &gauge, "a", 1), None);
}

#[tokio::test(start_paused = true)]
async fn a_failure_or_a_panic_is_answered_for_a_while() {
    let jobs: Jobs<u32> = Jobs::new(LIMITS);
    let fail = |key: &str| {
        jobs.ask(key, Stamp::default(), async {}, |()| async {
            Err(ExplorerError::NotFound("gone".into()))
        })
    };
    let panics = || {
        jobs.ask("p", Stamp::default(), async {}, |()| async {
            panic!("boom")
        })
    };
    assert!(matches!(fail("f"), Ok(None)));
    assert!(matches!(panics(), Ok(None)));
    pass(29).await;
    assert!(matches!(fail("f"), Err(ExplorerError::NotFound(_))));
    assert!(matches!(panics(), Err(ExplorerError::Upstream(_))));
    pass(2).await;
    assert!(matches!(fail("f"), Ok(None)), "tried again");
}

#[tokio::test(start_paused = true)]
async fn work_runs_in_the_background_lane() {
    let jobs: Jobs<Lane> = Jobs::new(LIMITS);
    let ask = || {
        jobs.ask(
            "a",
            Stamp::default(),
            async { current_lane() },
            |prepared| async move {
                assert_eq!(prepared, Lane::Background);
                Ok(current_lane())
            },
        )
    };
    assert!(matches!(ask(), Ok(None)));
    pass(1).await;
    assert!(matches!(ask(), Ok(Some(Lane::Background))));
}
