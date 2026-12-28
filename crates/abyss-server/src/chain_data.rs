//! Data to verify a block or a transaction with: `tx/:txid/proof`, `block/:id/header` and
//! `block/:id/raw`.

use crate::cache::Rendered;
use crate::error::ApiError;
use crate::export_stream::DOWNLOAD_LIFETIME;
use crate::lease::lease;
use crate::routes::{parse_block_id, parse_txid};
use crate::state::{render_json, AppState};
use abyss_core::explorer::BlockBytes;
use abyss_core::{BlockId, Explorer, ExplorerError, Fresh, Freshness, Txid};
use axum::body::{Body, Bytes};
use axum::extract::{Path, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::Response;
use axum::routing::get;
use axum::Router;
use bitcoin::hashes::{sha256d, Hash};
use serde::Serialize;
use std::sync::Arc;
use std::time::Instant;
use tokio::sync::OwnedSemaphorePermit;

/// Bytes of a raw block handed to the connection at a time.
const RAW_CHUNK: usize = 64 * 1024;
/// Where the merkle root sits in a block header.
const MERKLE_ROOT: std::ops::Range<usize> = 36..68;
/// `Cache-Control` of a block that can no longer change.
const IMMUTABLE: &str = "public, max-age=31536000, immutable";

/// The verification routes.
pub(crate) fn routes<E: Explorer>() -> Router<Arc<AppState<E>>> {
    Router::new()
        .route("/api/tx/{txid}/proof", get(proof::<E>))
        .route("/api/block/{id}/header", get(block_header::<E>))
        .route("/api/block/{id}/raw", get(block_raw::<E>))
}

/// The answer of `/api/tx/:txid/proof`; hashes in display order.
#[derive(Debug, Serialize)]
struct MerkleProof {
    height: u32,
    block_hash: String,
    merkle_root: String,
    pos: u32,
    merkle: Vec<String>,
}

fn parent(left: &[u8; 32], right: &[u8; 32]) -> [u8; 32] {
    let mut pair = [0; 64];
    pair[..32].copy_from_slice(left);
    pair[32..].copy_from_slice(right);
    sha256d::Hash::hash(&pair).to_byte_array()
}

/// One level up the tree; an odd node is paired with itself.
fn level_up(level: &[[u8; 32]]) -> Vec<[u8; 32]> {
    level
        .chunks(2)
        .map(|pair| parent(&pair[0], pair.last().unwrap_or(&pair[0])))
        .collect()
}

/// The merkle root of `txids` and the siblings on the way from position `pos` to it.
pub(crate) fn merkle_branch(txids: &[Txid], pos: usize) -> ([u8; 32], Vec<[u8; 32]>) {
    let mut level: Vec<[u8; 32]> = txids.iter().map(|t| t.to_byte_array()).collect();
    let mut branch = Vec::new();
    let mut at = pos;
    while level.len() > 1 {
        let sibling = level.get(at ^ 1).unwrap_or(&level[at]);
        branch.push(*sibling);
        level = level_up(&level);
        at /= 2;
    }
    (level.first().copied().unwrap_or([0; 32]), branch)
}

fn display(hash: [u8; 32]) -> String {
    Txid::from_byte_array(hash).to_string()
}

/// The proof, only if it leads to the root the block's header commits to.
fn prove(txid: Txid, txids: &[Txid], header: &BlockBytes) -> Result<MerkleProof, ExplorerError> {
    let pos = txids.iter().position(|t| *t == txid).ok_or_else(|| {
        ExplorerError::NotFound(format!(
            "transaction {txid} is not in block {}",
            header.hash
        ))
    })?;
    let (root, branch) = merkle_branch(txids, pos);
    if header.bytes.get(MERKLE_ROOT) != Some(&root[..]) {
        return Err(ExplorerError::Upstream(format!(
            "the transactions of block {} do not match its merkle root",
            header.hash
        )));
    }
    Ok(MerkleProof {
        height: header.height,
        block_hash: header.hash.to_string(),
        merkle_root: display(root),
        pos: u32::try_from(pos).unwrap_or(u32::MAX),
        merkle: branch.into_iter().map(display).collect(),
    })
}

async fn proof_of<E: Explorer>(
    explorer: Arc<E>,
    txid: Txid,
) -> Result<Fresh<Vec<u8>>, ExplorerError> {
    let status = explorer.tx(txid).await?.value.status;
    let Some(hash) = status.block_hash else {
        return Err(ExplorerError::NotFound(format!(
            "transaction {txid} is not confirmed"
        )));
    };
    let id = BlockId::Hash(hash);
    let listed = explorer.block_txids(id).await?;
    let header = explorer.block_header(id).await?.value;
    let txids = listed.value;
    // Thousands of hashes: off the async workers.
    let proof = tokio::task::spawn_blocking(move || prove(txid, &txids, &header))
        .await
        .map_err(|e| ExplorerError::Upstream(format!("merkle proof failed: {e}")))??;
    let body = render_json(&proof, listed.freshness)?.body.to_vec();
    Ok(Fresh::new(body, listed.freshness))
}

async fn proof<E: Explorer>(
    State(st): State<Arc<AppState<E>>>,
    Path(txid): Path<String>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let started = Instant::now();
    let id = parse_txid(&txid)?;
    let explorer = Arc::clone(&st.explorer);
    let compute = async move {
        let fresh = proof_of(explorer, id).await?;
        Ok(Rendered::json(fresh.value, fresh.freshness))
    };
    st.serve_cached(&headers, started, format!("tx/{id}/proof"), compute)
        .await
}

async fn block_header<E: Explorer>(
    State(st): State<Arc<AppState<E>>>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let started = Instant::now();
    let (block_id, key) = parse_block_id(&id)?;
    let explorer = Arc::clone(&st.explorer);
    let compute = async move {
        let fresh = explorer.block_header(block_id).await?;
        Ok(Rendered {
            body: hex::encode(&fresh.value.bytes).into_bytes().into(),
            content_type: "text/plain; charset=utf-8",
            freshness: fresh.freshness,
        })
    };
    st.serve_cached(&headers, started, format!("{key}/header"), compute)
        .await
}

/// The block in slices of the cached bytes; `permit` lives as long as the body, at most
/// [`DOWNLOAD_LIFETIME`].
fn chunked(bytes: Bytes, permit: OwnedSemaphorePermit) -> Body {
    let held = lease(permit, DOWNLOAD_LIFETIME);
    let chunks = futures_util::stream::unfold((bytes, held), |(mut rest, held)| async move {
        if rest.is_empty() {
            return None;
        }
        let chunk = rest.split_to(RAW_CHUNK.min(rest.len()));
        Some((Ok::<_, std::convert::Infallible>(chunk), (rest, held)))
    });
    Body::from_stream(chunks)
}

/// The headers a `200` and a `304` of a raw block share.
fn cache_headers(block: &Fresh<BlockBytes>) -> Result<HeaderMap, ApiError> {
    let mut headers = HeaderMap::new();
    let etag = HeaderValue::from_str(&format!("\"{}\"", block.value.hash))
        .map_err(|e| ApiError::from(ExplorerError::Upstream(e.to_string())))?;
    let control = match block.freshness {
        Freshness::Immutable => IMMUTABLE,
        Freshness::UntilNextBlock | Freshness::MaxAge(_) => "no-cache",
    };
    headers.insert(header::ETAG, etag);
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static(control));
    Ok(headers)
}

/// The serialized block, not put in the response cache: the engine already holds it.
async fn block_raw<E: Explorer>(
    State(st): State<Arc<AppState<E>>>,
    Path(id): Path<String>,
    request: HeaderMap,
) -> Result<Response, ApiError> {
    let (block_id, _) = parse_block_id(&id)?;
    let permit = st.download_slot()?;
    let block = st.explorer.block_raw(block_id).await?;
    let mut headers = cache_headers(&block)?;
    let known = request.get(header::IF_NONE_MATCH);
    if known.is_some_and(|tag| Some(tag) == headers.get(header::ETAG)) {
        let mut response = Response::new(Body::empty());
        *response.status_mut() = StatusCode::NOT_MODIFIED;
        *response.headers_mut() = headers;
        return Ok(response);
    }
    let name = format!(r#"attachment; filename="block-{}.bin""#, block.value.height);
    let disposition = HeaderValue::from_str(&name)
        .map_err(|e| ApiError::from(ExplorerError::Upstream(e.to_string())))?;
    headers.insert(header::CONTENT_DISPOSITION, disposition);
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/octet-stream"),
    );
    headers.insert(header::CONTENT_LENGTH, block.value.bytes.len().into());
    let mut response = Response::new(chunked(block.value.bytes, permit));
    *response.headers_mut() = headers;
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn txids(n: u8) -> Vec<Txid> {
        (0..n).map(|i| Txid::from_byte_array([i; 32])).collect()
    }

    #[test]
    fn agrees_with_rust_bitcoins_merkle_root_for_every_small_block() {
        for n in 1..=12 {
            let ids = txids(n);
            let hashes = ids.iter().map(|t| t.to_raw_hash());
            let expected = bitcoin::merkle_tree::calculate_root(hashes).expect("not empty");
            for pos in 0..usize::from(n) {
                let (root, branch) = merkle_branch(&ids, pos);
                assert_eq!(root, expected.to_byte_array(), "{n} txs, position {pos}");
                assert_eq!(
                    branch.len(),
                    (usize::from(n)).next_power_of_two().ilog2() as usize
                );
            }
        }
    }

    #[test]
    fn refuses_a_proof_that_does_not_match_the_header() {
        let ids = txids(3);
        let header = BlockBytes {
            height: 1,
            hash: abyss_core::BlockHash::all_zeros(),
            bytes: Bytes::from(vec![0; 80]),
        };
        let refused = prove(ids[1], &ids, &header);
        assert!(matches!(refused, Err(ExplorerError::Upstream(_))));
    }
}
