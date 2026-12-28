//! A lookup that finds nothing must not allocate: a transaction page asks for many at once.

use abyss_core::api::{LabelCategory, MAX_LABEL_LOOKUP};
use abyss_labels::{LabelIndex, LabelSet};
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

const P2PKH: &str = "1PzVut5X6Nx7Mv4JHHKPtVM9Jr9LJ4Rbry";
const UNLABELLED: &str = "bc1q39dled8an7enuxtmjql3pk7ny8kzvsxhd924sl";

thread_local! {
    static ALLOCATIONS: Cell<usize> = const { Cell::new(0) };
}

/// The system allocator, counting the calling thread's allocations.
struct Counting;

// SAFETY: every call is forwarded unchanged to `System`, which upholds the contract; the counter
// is a thread-local `Cell` without a destructor and does not allocate.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCATIONS.with(|n| n.set(n.get() + 1));
        // SAFETY: the caller's guarantees for `layout` are passed on.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: `ptr` came from `System.alloc` with this `layout`.
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

fn allocations(run: impl FnOnce()) -> usize {
    let before = ALLOCATIONS.with(Cell::get);
    run();
    ALLOCATIONS.with(Cell::get) - before
}

#[test]
fn misses_do_not_allocate() {
    let entry = (
        P2PKH.to_owned(),
        "Pool".to_owned(),
        LabelCategory::MiningPool,
    );
    let index = LabelIndex::build(vec![LabelSet::builtin("pools", "Pools", [entry], 0)]);
    let upper = UNLABELLED.to_ascii_uppercase();
    let asked = vec![UNLABELLED.to_owned(); MAX_LABEL_LOOKUP];
    let count = allocations(|| {
        assert!(index.labels_for_address(UNLABELLED).is_empty());
        assert!(index.labels_for_address(&upper).is_empty());
        assert!(index.labels_for_address("nonsense").is_empty());
        assert!(index.labels_for_script(&[0x6a]).is_empty());
        assert!(index.lookup(&asked).is_empty());
    });
    assert_eq!(count, 0);
    let hit = allocations(|| assert_eq!(index.labels_for_address(P2PKH).len(), 1));
    assert!(hit > 0, "the counter counts");
}
