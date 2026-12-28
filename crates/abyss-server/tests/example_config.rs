//! The shipped example configuration must stay loadable.

use abyss_chain::EngineConfig;
use abyss_server::ServerConfig;
use std::collections::BTreeSet;

const EXAMPLE: &str = include_str!("../../../deploy/abyss.example.toml");

#[test]
fn the_example_parses_as_a_server_config() {
    ServerConfig::from_toml_str(EXAMPLE).expect("example is a valid ServerConfig");
}

#[test]
fn the_example_engine_table_parses_with_the_default_values() {
    let cfg = ServerConfig::from_toml_str(EXAMPLE).expect("server config");
    let engine = EngineConfig::from_toml(&cfg.engine).expect("engine table");
    assert_eq!(engine.rpc_url, "http://127.0.0.1:8332");
    assert_eq!(engine.p2p_addr, "127.0.0.1:8333");
    assert_eq!(
        engine.electrs_db.to_str(),
        Some("/var/lib/electrs/db/bitcoin")
    );
    assert_eq!(engine.store_path.to_str(), Some("/var/lib/abyss/db"));
    assert_eq!(
        engine.electrs_secondary_dir.to_str(),
        Some("/var/lib/abyss/secondary")
    );
}

/// Every key `EngineConfig` accepts, from its own complaint about an unknown one.
fn engine_keys(example: &toml::Table) -> BTreeSet<String> {
    let mut table = example.clone();
    table.insert("no_such_key".into(), true.into());
    let complaint = EngineConfig::from_toml(&table)
        .expect_err("unknown keys are refused")
        .to_string();
    let (_, expected) = complaint
        .split_once("expected one of ")
        .expect("the complaint lists the keys");
    let keys = expected.lines().next().unwrap_or_default();
    let quoted = keys.split('`').skip(1).step_by(2);
    quoted.map(str::to_owned).collect()
}

#[test]
fn the_example_sets_every_engine_key() {
    let cfg = ServerConfig::from_toml_str(EXAMPLE).expect("server config");
    let set: BTreeSet<String> = cfg.engine.keys().cloned().collect();
    assert_eq!(set, engine_keys(&cfg.engine));
}
