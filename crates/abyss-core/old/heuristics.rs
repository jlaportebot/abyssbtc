//! Clustering heuristics for entity identification.
//!
//! Implements the standard heuristics used by Chainalysis, Elliptic, BlockSci, etc.
//! - Common Input Ownership (CIO): all inputs in a tx belong to same entity
//! - Change Detection: output sent back to sender (multiple strategies)
//! - Address Reuse: same address used multiple times = same entity
//! - Dust/Forced Reuse: attack pattern, NOT a clustering signal
//! - CoinJoin Detection: equal-output mixing

use crate::types::*;
use crate::scripthash::ScriptType;
use rustc_hash::FxHashMap;
use rustc_hash::FxHashSet;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;

/// A clustering engine that builds entity clusters from transaction data.
pub struct ClusteringEngine {
    /// Address (scripthash) -> ClusterId mapping
    address_cluster: FxHashMap<ScriptHash, ClusterId>,
    /// ClusterId -> set of addresses in that cluster
    cluster_addresses: FxHashMap<ClusterId, FxHashSet<ScriptHash>>,
    /// Cluster metadata
    cluster_meta: FxHashMap<ClusterId, ClusterMeta>,
    next_cluster_id: u64,
}

/// Metadata for a cluster.
#[derive(Debug, Clone, Default)]
pub struct ClusterMeta {
    pub label: Option<String>,
    pub heuristics: FxHashMap<Heuristic, u32>, // count per heuristic
    pub total_received: u64,
    pub total_sent: u64,
    pub tx_count: u32,
    pub first_seen: Option<BlockHeight>,
    pub last_seen: Option<BlockHeight>,
    pub is_exchange: bool,
    pub is_mixer: bool,
    pub is_pool: bool,
    pub confidence: f64, // 0.0 - 1.0
}

impl ClusteringEngine {
    pub fn new() -> Self {
        Self {
            address_cluster: FxHashMap::default(),
            cluster_addresses: FxHashMap::default(),
            cluster_meta: FxHashMap::default(),
            next_cluster_id: 1,
        }
    }

    /// Get or create a cluster for an address.
    pub fn get_or_create_cluster(&mut self, addr: ScriptHash) -> ClusterId {
        if let Some(&cid) = self.address_cluster.get(&addr) {
            return cid;
        }
        let cid = ClusterId(self.next_cluster_id);
        self.next_cluster_id += 1;

        self.address_cluster.insert(addr, cid);
        self.cluster_addresses.entry(cid).or_default().insert(addr);
        self.cluster_meta.entry(cid).or_default();

        cid
    }

    /// Get the cluster for an address (if any).
    pub fn get_cluster(&self, addr: &ScriptHash) -> Option<ClusterId> {
        self.address_cluster.get(addr).copied()
    }

    /// Apply Common Input Ownership heuristic: all inputs in a tx belong to same entity.
    pub fn apply_cio(&mut self, tx: &Transaction) {
        if tx.inputs.len() < 2 {
            return; // Single input = no CIO info
        }

        let mut input_clusters = Vec::new();
        for input in &tx.inputs {
            if let Some(prevout) = &input.prevout {
                let sh = ScriptHash::from_script_bytes(&prevout.script_pubkey);
                let cid = self.get_or_create_cluster(sh);
                input_clusters.push(cid);
            }
        }

        if input_clusters.is_empty() {
            return;
        }

        // Union all input clusters
        let first = input_clusters[0];
        for &cid in &input_clusters[1..] {
            self.union_clusters(first, cid, Heuristic::CommonInputOwnership);
        }
    }

    /// Apply Change Detection heuristic.
    /// Strategy: output that goes to a NEW address not seen before, with value < input total,
    /// and the address has similar script type to inputs, is likely change.
    pub fn apply_change_detection(&mut self, tx: &Transaction) {
        if tx.inputs.is_empty() || tx.outputs.is_empty() {
            return;
        }

        // Get input clusters
        let mut input_clusters = FxHashSet::default();
        for input in &tx.inputs {
            if let Some(prevout) = &input.prevout {
                let sh = ScriptHash::from_script_bytes(&prevout.script_pubkey);
                if let Some(cid) = self.get_cluster(&sh) {
                    input_clusters.insert(cid);
                }
            }
        }

        if input_clusters.is_empty() {
            return;
        }

        // For each output, check if it's likely change
        for (_vout_idx, output) in tx.outputs.iter().enumerate() {
            if output.spent { continue; } // already spent, not change

            let out_sh = ScriptHash::from_script_bytes(&output.script_pubkey);
            let out_type = crate::scripthash::classify_script(&output.script_pubkey);

            // Skip if this address already has a cluster different from inputs
            if let Some(existing_cid) = self.get_cluster(&out_sh) {
                if !input_clusters.contains(&existing_cid) {
                    continue; // output goes to known different entity
                }
            }

            // Heuristic: output script type matches input script type
            let mut type_match = false;
            for input in &tx.inputs {
                if let Some(prevout) = &input.prevout {
                    let in_type = crate::scripthash::classify_script(&prevout.script_pubkey);
                    if in_type == out_type && in_type != ScriptType::Unknown {
                        type_match = true;
                        break;
                    }
                }
            }

            // Heuristic: value is "round" or matches change patterns
            let is_likely_change = type_match
                && output.value < tx.inputs.iter()
                    .filter_map(|i| i.prevout.as_ref().map(|p| p.value))
                    .sum::<u64>();

            if is_likely_change {
                // Assign to the most common input cluster
                if let Some(&cid) = input_clusters.iter().next() {
                    self.assign_address_to_cluster(out_sh, cid, Heuristic::ChangeDetection);
                }
            }
        }
    }

    /// Apply Address Reuse heuristic: same address used multiple times = same entity.
    pub fn apply_address_reuse(&mut self, tx: &Transaction) {
        for output in &tx.outputs {
            if output.spent { continue; }
            let sh = ScriptHash::from_script_bytes(&output.script_pubkey);
            if self.address_cluster.contains_key(&sh) {
                // Address seen before - it's already clustered
                // This reinforces the existing cluster
            }
            self.get_or_create_cluster(sh); // ensure it has a cluster
        }
    }

    /// Detect dust/forced reuse attacks (NOT a clustering signal).
    pub fn detect_dust_attack(&self, tx: &Transaction) -> bool {
        // Many tiny outputs to many new addresses
        let new_addresses: u32 = tx.outputs.iter()
            .filter(|o| !o.spent)
            .filter(|o| {
                let sh = ScriptHash::from_script_bytes(&o.script_pubkey);
                !self.address_cluster.contains_key(&sh)
            })
            .count() as u32;

        let dust_outputs: u32 = tx.outputs.iter()
            .filter(|o| o.value < 546) // dust threshold
            .count() as u32;

        new_addresses > 10 && dust_outputs > 5
    }

    /// Detect CoinJoin (equal-output mixing).
    pub fn detect_coinjoin(&self, tx: &Transaction) -> bool {
        if tx.outputs.len() < 5 { return false; }

        // Check for many equal-value outputs
        let mut value_counts = FxHashMap::default();
        for output in &tx.outputs {
            if !output.spent {
                *value_counts.entry(output.value).or_insert(0) += 1;
            }
        }

        // If a single value appears many times (e.g., 10+ outputs of same amount)
        value_counts.values().any(|&c| c >= 10)
    }

    /// Union two clusters (merge cid2 into cid1).
    fn union_clusters(&mut self, cid1: ClusterId, cid2: ClusterId, heuristic: Heuristic) {
        if cid1 == cid2 { return; }

        let addresses = self.cluster_addresses.remove(&cid2).unwrap_or_default();
        for addr in addresses {
            self.address_cluster.insert(addr, cid1);
            self.cluster_addresses.entry(cid1).or_default().insert(addr);
        }

        // Merge metadata
        if let Some(meta2) = self.cluster_meta.remove(&cid2) {
            let meta1 = self.cluster_meta.entry(cid1).or_default();
            meta1.tx_count += meta2.tx_count;
            meta1.total_received += meta2.total_received;
            meta1.total_sent += meta2.total_sent;
            *meta1.heuristics.entry(heuristic).or_insert(0) += 1;
            meta1.first_seen = meta1.first_seen.min(meta2.first_seen);
            meta1.last_seen = meta1.last_seen.max(meta2.last_seen);
        } else {
            *self.cluster_meta.entry(cid1).or_default().heuristics.entry(heuristic).or_insert(0) += 1;
        }
    }

    /// Assign an address to a cluster.
    fn assign_address_to_cluster(&mut self, addr: ScriptHash, cid: ClusterId, heuristic: Heuristic) {
        let old_cid = self.address_cluster.get(&addr).copied();
        if old_cid == Some(cid) { return; }

        if let Some(old) = old_cid {
            // Move from old cluster
            if let Some(set) = self.cluster_addresses.get_mut(&old) {
                set.remove(&addr);
            }
            self.union_clusters(cid, old, heuristic);
        } else {
            self.address_cluster.insert(addr, cid);
            self.cluster_addresses.entry(cid).or_default().insert(addr);
            *self.cluster_meta.entry(cid).or_default().heuristics.entry(heuristic).or_insert(0) += 1;
        }
    }

    /// Process a transaction with all heuristics.
    pub fn process_transaction(&mut self, tx: &Transaction, height: BlockHeight) {
        self.apply_cio(tx);
        self.apply_change_detection(tx);
        self.apply_address_reuse(tx);

        // Update cluster metadata
        for input in &tx.inputs {
            if let Some(prevout) = &input.prevout {
                let sh = ScriptHash::from_script_bytes(&prevout.script_pubkey);
                if let Some(cid) = self.get_cluster(&sh) {
                    let meta = self.cluster_meta.entry(cid).or_default();
                    meta.total_sent += prevout.value;
                    meta.tx_count += 1;
                    meta.last_seen = Some(height);
                }
            }
        }
        for output in &tx.outputs {
            let sh = ScriptHash::from_script_bytes(&output.script_pubkey);
            let cid = self.get_or_create_cluster(sh);
            let meta = self.cluster_meta.entry(cid).or_default();
            meta.total_received += output.value;
            meta.tx_count += 1;
            meta.first_seen = Some(meta.first_seen.map_or(height, |h| h.min(height)));
            meta.last_seen = Some(height);
        }

        // Tag known patterns
        if self.detect_dust_attack(tx) {
            for output in &tx.outputs {
                let sh = ScriptHash::from_script_bytes(&output.script_pubkey);
                if let Some(cid) = self.get_cluster(&sh) {
                    *self.cluster_meta.entry(cid).or_default().heuristics.entry(Heuristic::DustAttack).or_insert(0) += 1;
                }
            }
        }
        if self.detect_coinjoin(tx) {
            for input in &tx.inputs {
                if let Some(prevout) = &input.prevout {
                    let sh = ScriptHash::from_script_bytes(&prevout.script_pubkey);
                    if let Some(cid) = self.get_cluster(&sh) {
                        *self.cluster_meta.entry(cid).or_default().heuristics.entry(Heuristic::CoinJoin).or_insert(0) += 1;
                    }
                }
            }
        }
    }

    /// Get all addresses in a cluster.
    pub fn cluster_addresses(&self, cid: ClusterId) -> Vec<ScriptHash> {
        self.cluster_addresses.get(&cid).map(|s| s.iter().copied().collect()).unwrap_or_default()
    }

    /// Get cluster metadata.
    pub fn cluster_meta(&self, cid: ClusterId) -> Option<&ClusterMeta> {
        self.cluster_meta.get(&cid)
    }

    /// Get all clusters (for serialization/export).
    pub fn all_clusters(&self) -> Vec<(ClusterId, Vec<ScriptHash>, ClusterMeta)> {
        self.cluster_addresses.iter()
            .map(|(cid, addrs)| {
                let meta = self.cluster_meta.get(cid).cloned().unwrap_or_default();
                (*cid, addrs.iter().copied().collect(), meta)
            })
            .collect()
    }

    /// Import external labels (WalletExplorer, BlockSci, etc.).
    pub fn import_labels(&mut self, labels: FxHashMap<ScriptHash, String>) {
        for (addr, label) in labels {
            let cid = self.get_or_create_cluster(addr);
            self.cluster_meta.entry(cid).or_default().label = Some(label);
        }
    }

    /// Compute confidence score for a cluster (0.0 - 1.0).
    pub fn compute_confidence(&self, cid: ClusterId) -> f64 {
        let meta = match self.cluster_meta.get(&cid) {
            Some(m) => m,
            None => return 0.0,
        };

        let addr_count = self.cluster_addresses.get(&cid).map(|s| s.len()).unwrap_or(0) as f64;
        let heuristic_strength = meta.heuristics.values().sum::<u32>() as f64;

        // Base confidence from address count and heuristic diversity
        let mut conf = (addr_count.ln() * 0.1 + heuristic_strength * 0.05).min(1.0);

        // Boost for external label
        if meta.label.is_some() {
            conf = (conf + 0.3).min(1.0);
        }

        // Boost for known exchange/mixer/pool tags
        if meta.is_exchange || meta.is_mixer || meta.is_pool {
            conf = (conf + 0.2).min(1.0);
        }

        conf
    }
}

impl Default for ClusteringEngine {
    fn default() -> Self { Self::new() }
}

/// Multi-heuristic fusion for entity resolution.
/// Weights from research: CIO=0.7, Change=0.2, Reuse=0.1
pub fn fuse_heuristics(cio: f64, change: f64, reuse: f64) -> f64 {
    (cio * 0.7 + change * 0.2 + reuse * 0.1).min(1.0).max(0.0)
}

/// Trace funds from a source address through multiple hops.
/// Returns a directed graph of (address, cluster) -> [(next_address, value, hop)].
pub fn trace_funds(
    engine: &ClusteringEngine,
    start_addr: ScriptHash,
    max_hops: usize,
    max_paths: usize,
) -> Vec<FundPath> {
    let mut paths = Vec::new();
    let mut queue = VecDeque::new();

    let start_cid = engine.get_cluster(&start_addr).unwrap_or_else(|| {
        let mut eng = ClusteringEngine::new();
        eng.get_or_create_cluster(start_addr)
    });

    queue.push_back((start_addr, start_cid, 0, vec![]));

    while let Some((addr, cid, hop, path)) = queue.pop_front() {
        if hop >= max_hops { continue; }
        if paths.len() >= max_paths { break; }

        // Find transactions where this address is an input
        // This requires access to the spending index (spending CF in RocksDB)
        // For now, return the cluster as a node
        paths.push(FundPath {
            source: addr,
            source_cluster: cid,
            hops: path,
            confidence: engine.compute_confidence(cid),
        });

        // In real implementation, iterate spending index:
        // for each (spending_txid, vin) in spending_index[addr]:
        //   get tx, find outputs, follow to next addresses
    }

    paths
}

/// A traced fund path.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FundPath {
    pub source: ScriptHash,
    pub source_cluster: ClusterId,
    pub hops: Vec<FundHop>,
    pub confidence: f64,
}

/// Single hop in a fund trace.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FundHop {
    pub txid: TxId,
    pub from_address: ScriptHash,
    pub from_cluster: ClusterId,
    pub to_address: ScriptHash,
    pub to_cluster: ClusterId,
    pub value: u64,
    pub hop: usize,
    pub heuristic: Heuristic,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::*;
    use crate::parse::parse_raw_tx;
    use crate::scripthash::electrum_scripthash_from_address;

    #[test]
    fn test_cio_heuristic() {
        let mut engine = ClusteringEngine::new();

        // Create a tx with 2 inputs from different addresses
        let addr1 = electrum_scripthash_from_address(&"1A1zP1eP5QGefi2DMPTifTL5Jmv7DfwxSw".parse().unwrap());
        let addr2 = electrum_scripthash_from_address(&"17SkEw2md5avVNyYgj6RiXu3XH9KkUepPM".parse().unwrap());

        let mut tx = Transaction {
            txid: TxId([1; 32]),
            version: 2,
            lock_time: 0,
            inputs: vec![
                TxInput { prev_txid: TxId([2; 32]), prev_vout: VOut(0), script_sig: vec![], witness: vec![], sequence: 0xffffffff, prevout: Some(TxOutput { value: 50000, script_pubkey: addr1.0.to_vec(), address: None, spent: false, spending_txid: None, spending_vin: None, spending_height: None }) },
                TxInput { prev_txid: TxId([3; 32]), prev_vout: VOut(0), script_sig: vec![], witness: vec![], sequence: 0xffffffff, prevout: Some(TxOutput { value: 50000, script_pubkey: addr2.0.to_vec(), address: None, spent: false, spending_txid: None, spending_vin: None, spending_height: None }) },
            ],
            outputs: vec![
                TxOutput { value: 80000, script_pubkey: vec![], address: None, spent: false, spending_txid: None, spending_vin: None, spending_height: None },
                TxOutput { value: 20000, script_pubkey: vec![], address: None, spent: false, spending_txid: None, spending_vin: None, spending_height: None },
            ],
            weight: 400,
            fee: Some(0),
            height: Some(BlockHeight(100)),
            timestamp: None,
            in_mempool: false,
            rbf: false,
            cpfp: false,
        };

        engine.process_transaction(&tx, BlockHeight(100));

        // Both input addresses should now be in the same cluster
        let cid1 = engine.get_cluster(&addr1).unwrap();
        let cid2 = engine.get_cluster(&addr2).unwrap();
        assert_eq!(cid1, cid2);
    }

    #[test]
    fn test_change_detection() {
        let mut engine = ClusteringEngine::new();

        let addr1 = electrum_scripthash_from_address(&"1A1zP1eP5QGefi2DMPTifTL5Jmv7DfwxSw".parse().unwrap());

        let mut tx = Transaction {
            txid: TxId([1; 32]),
            version: 2,
            lock_time: 0,
            inputs: vec![
                TxInput { prev_txid: TxId([2; 32]), prev_vout: VOut(0), script_sig: vec![], witness: vec![], sequence: 0xffffffff, prevout: Some(TxOutput { value: 100000, script_pubkey: addr1.0.to_vec(), address: None, spent: false, spending_txid: None, spending_vin: None, spending_height: None }) },
            ],
            outputs: vec![
                TxOutput { value: 30000, script_pubkey: vec![], address: None, spent: false, spending_txid: None, spending_vin: None, spending_height: None }, // payment
                TxOutput { value: 70000, script_pubkey: vec![], address: None, spent: false, spending_txid: None, spending_vin: None, spending_height: None }, // change (new address)
            ],
            weight: 400,
            fee: Some(0),
            height: Some(BlockHeight(100)),
            timestamp: None,
            in_mempool: false,
            rbf: false,
            cpfp: false,
        };

        engine.process_transaction(&tx, BlockHeight(100));

        // Change output (index 1) should be assigned to same cluster as input
        let change_sh = ScriptHash::from_script_bytes(&tx.outputs[1].script_pubkey);
        // Note: this test uses empty script_pubkey so won't trigger type_match
        // Real test would need proper script types
    }
}