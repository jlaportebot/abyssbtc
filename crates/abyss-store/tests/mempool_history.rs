use abyss_store::{Store, StoreConfig};

#[test]
fn mempool_history_survives_a_reopen_and_trims_by_time() {
    let dir = tempfile::tempdir().expect("tempdir");
    {
        let store = Store::open(dir.path(), StoreConfig::default()).expect("open");
        for time in [600, 60, 120] {
            store
                .put_mempool_minute(time, &time.to_le_bytes())
                .expect("write");
        }
    }
    let store = Store::open(dir.path(), StoreConfig::default()).expect("reopen");
    let times = |from| -> Vec<u32> {
        let records = store.mempool_minutes(from).expect("read");
        records.into_iter().map(|r| r.0).collect()
    };
    assert_eq!(times(0), [60, 120, 600]);
    assert_eq!(times(61), [120, 600]);
    store.trim_mempool_minutes(600).expect("trim");
    assert_eq!(times(0), [600]);
}

#[test]
fn a_database_from_before_the_history_opens() {
    let dir = tempfile::tempdir().expect("tempdir");
    drop(Store::open(dir.path(), StoreConfig::default()).expect("create"));
    let names = rocksdb::DB::list_cf(&rocksdb::Options::default(), dir.path()).expect("list");
    let mut db =
        rocksdb::DB::open_cf(&rocksdb::Options::default(), dir.path(), &names).expect("raw open");
    db.drop_cf("mempool_hist").expect("drop");
    drop(db);
    let store = Store::open(dir.path(), StoreConfig::default()).expect("open the old database");
    assert!(store.mempool_minutes(0).expect("read").is_empty());
    store.put_mempool_minute(60, b"x").expect("write");
}
