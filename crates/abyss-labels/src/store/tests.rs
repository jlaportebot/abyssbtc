use super::*;
use abyss_core::api::{LabelCategory, LabelSource};
use std::time::Duration;

const P2SH: &str = "3C9sAKXrBVpJVe3b738yik4LPHpPmceBgd";
const HEADER: &str = "address,name,category\n";

/// An empty directory under the target directory.
fn scratch(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/tmp")
        .join(format!("labels-store-{name}-{}", std::process::id()));
    if dir.exists() {
        fs::remove_dir_all(&dir).expect("clear scratch dir");
    }
    fs::create_dir_all(&dir).expect("scratch dir");
    dir
}

fn row(name: &str) -> String {
    format!("{HEADER}{P2SH},{name},other\n")
}

fn names(store: &LabelStore) -> Vec<String> {
    let labels = store.index().labels_for_address(P2SH);
    labels.into_iter().map(|l| l.name).collect()
}

fn source(store: &LabelStore, name: &str) -> LabelSource {
    let sources = store.index().sources();
    sources
        .into_iter()
        .find(|s| s.name == name)
        .expect("listed")
}

fn set_modified(path: &Path, seconds: u64) {
    let file = File::options().write(true).open(path).expect("open");
    file.set_modified(UNIX_EPOCH + Duration::from_secs(seconds))
        .expect("set mtime");
}

#[test]
fn a_new_modification_time_alone_is_a_change() {
    let dir = scratch("mtime");
    let path = dir.join("a.csv");
    fs::write(&path, row("One")).expect("write");
    set_modified(&path, 1_000);
    let store = LabelStore::new(Some(dir), vec![]);
    fs::write(&path, row("Two")).expect("same length");
    set_modified(&path, 1_000);
    assert!(!store.reload_if_changed(), "same name, length and time");
    assert_eq!(names(&store), ["One"]);
    set_modified(&path, 2_000);
    assert!(store.reload_if_changed());
    assert_eq!(
        (names(&store), store.generation()),
        (vec!["Two".to_owned()], 1)
    );
}

#[test]
fn a_file_named_like_a_built_in_set_is_ignored() {
    let dir = scratch("shadow");
    fs::write(dir.join("mining-pools.csv"), row("Impostor")).expect("write");
    let entry = (
        P2SH.to_owned(),
        "Real".to_owned(),
        LabelCategory::MiningPool,
    );
    let builtin = LabelSet::builtin("mining-pools", "Pools", [entry], 0);
    let store = LabelStore::new(Some(dir), vec![builtin]);
    assert_eq!(names(&store), ["Real"]);
    assert_eq!(store.index().sources().len(), 1);
    assert!(!store.reload_if_changed());
}

#[test]
fn an_oversized_new_file_is_listed_empty_with_the_reason() {
    let dir = scratch("oversized");
    let file = File::create(dir.join("big.csv")).expect("create");
    file.set_len(MAX_LABEL_FILE_BYTES + 1).expect("sparse file");
    let store = LabelStore::new(Some(dir), vec![]);
    let big = source(&store, "big");
    assert_eq!((big.addresses, big.file.as_deref()), (0, Some("big.csv")));
    assert!(
        big.errors[0].contains("larger than the limit"),
        "{:?}",
        big.errors
    );
}

#[test]
fn the_size_limit_is_inclusive() {
    let path = scratch("limit").join("a.csv");
    fs::write(&path, "abcd").expect("write");
    assert_eq!(read_label_file(&path, 4).expect("fits"), "abcd");
    let error = read_label_file(&path, 3).expect_err("too big");
    assert!(error.contains("limit of 3 bytes"), "{error}");
}

#[test]
fn a_dangling_link_keeps_the_previous_labels_until_repaired() {
    let dir = scratch("dangling");
    let path = dir.join("a.csv");
    fs::write(&path, row("Kept")).expect("write");
    let store = LabelStore::new(Some(dir.clone()), vec![]);
    fs::remove_file(&path).expect("remove");
    std::os::unix::fs::symlink(dir.join("nowhere"), &path).expect("link");
    assert!(store.reload_if_changed());
    assert_eq!(names(&store), ["Kept"]);
    assert!(source(&store, "a").errors[0].starts_with("cannot read the file"));
    assert!(!store.reload_if_changed(), "still unreadable: nothing new");
    fs::write(dir.join("nowhere"), row("Back")).expect("repair");
    assert!(store.reload_if_changed());
    assert_eq!(names(&store), ["Back"]);
    assert!(source(&store, "a").errors.is_empty());
}

#[test]
fn a_directory_that_disappears_takes_its_sets_with_it() {
    let dir = scratch("gone");
    fs::write(dir.join("a.csv"), row("One")).expect("write");
    let store = LabelStore::new(Some(dir.clone()), vec![]);
    fs::remove_dir_all(&dir).expect("remove");
    assert!(store.reload_if_changed());
    assert!(store.index().is_empty() && store.index().sources().is_empty());
    assert!(!store.reload_if_changed());
}

/// Put a plain file where the directory was: listing it fails with an error that is not "missing".
fn break_directory(dir: &Path) {
    fs::rename(dir, dir.with_extension("away")).expect("move away");
    fs::write(dir, "not a directory").expect("block the path");
}

fn mend_directory(dir: &Path) {
    fs::remove_file(dir).expect("unblock");
    fs::rename(dir.with_extension("away"), dir).expect("move back");
}

#[test]
fn a_directory_that_cannot_be_read_keeps_every_label_and_says_why() {
    let dir = scratch("unreadable");
    let _ = fs::remove_dir_all(dir.with_extension("away"));
    fs::write(dir.join("a.csv"), row("Kept")).expect("write");
    let store = LabelStore::new(Some(dir.clone()), vec![]);
    break_directory(&dir);
    assert!(store.reload_if_changed(), "the sources gained a reason");
    assert_eq!(names(&store), ["Kept"]);
    let errors = source(&store, "a").errors;
    assert!(
        errors[0].starts_with("cannot read the labels directory"),
        "{errors:?}"
    );
    assert!(
        !store.reload_if_changed(),
        "the same failure is not a change"
    );
    mend_directory(&dir);
    assert!(store.reload_if_changed(), "the reason is gone");
    assert_eq!(names(&store), ["Kept"]);
    assert!(source(&store, "a").errors.is_empty());
}

#[test]
fn an_unreadable_directory_at_start_is_reported_by_the_built_in_sets() {
    let dir = scratch("blocked-from-start").join("labels");
    fs::write(&dir, "not a directory").expect("write");
    let builtin = LabelSet::builtin("pools", "Pools", [], 0);
    let store = LabelStore::new(Some(dir), vec![builtin]);
    let errors = source(&store, "pools").errors;
    assert!(
        errors[0].starts_with("cannot read the labels directory"),
        "{errors:?}"
    );
}

#[test]
fn a_missing_directory_is_not_an_error() {
    let dir = scratch("absent").join("labels");
    let builtin = LabelSet::builtin("pools", "Pools", [], 0);
    let store = LabelStore::new(Some(dir), vec![builtin]);
    assert!(source(&store, "pools").errors.is_empty());
}

#[test]
fn an_entry_that_fails_while_listing_fails_the_whole_scan() {
    let dir = scratch("listing");
    let store = LabelStore::new(Some(dir.clone()), vec![]);
    let entries = [Ok(dir.join("a.csv")), Err(io::Error::other("disk gone"))];
    let reason = store
        .collect(&mut Files::default(), entries.into_iter())
        .map(|_| ())
        .expect_err("a partial listing is no listing");
    assert!(reason.contains("disk gone"), "{reason}");
}
