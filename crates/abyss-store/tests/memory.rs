//! What the store reports about its own memory.

mod common;

use abyss_store::{Store, StoreConfig};
use common::{block_hash, block_record};

#[test]
fn memtables_and_table_readers_are_reported() {
    let dir = tempfile::tempdir().expect("tempdir");
    let open = || Store::open(dir.path(), StoreConfig::default()).expect("open");
    let store = open();
    let empty = store.memory().expect("memory");
    for n in 0..200 {
        store
            .put_block_bundle(&block_hash(n), &block_record(n, 0), &[], &[])
            .expect("put");
    }
    let written = store.memory().expect("memory");
    assert!(written.memtable_bytes > empty.memtable_bytes);

    drop(store);
    // Recovery writes the memtables out as tables, whose readers then hold index and filter.
    let reopened = open().memory().expect("memory");
    assert!(reopened.table_readers_bytes > 0);
}
