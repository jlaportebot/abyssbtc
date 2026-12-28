//! The `?with=` of the binary transaction lists: which optional `ABTX` sections to send.

use crate::error::ApiError;
use crate::routes::parse_query;
use abyss_core::api::TxPack;
use abyss_core::txpack::{encode_txpack_rates, encode_txpack_with, Sections};
use axum::http::Uri;
use serde::Deserialize;

#[derive(Deserialize)]
struct PackQuery {
    with: Option<String>,
    only: Option<String>,
}

/// What a projected block's `txs.bin` is asked to hold.
#[derive(Clone, Copy)]
pub(crate) enum Shape {
    /// Every transaction with its txid, and the sections asked for.
    Full(Sections),
    /// `?only=rates`: vsizes and fee rates, no txids.
    Rates,
}

impl Shape {
    /// What tells this shape apart in the response cache.
    pub(crate) fn key_suffix(self) -> &'static str {
        match self {
            Self::Full(sections) => key_suffix(sections),
            Self::Rates => "?rates",
        }
    }

    /// The `ABTX` payload of `pack` in this shape.
    pub(crate) fn encode(self, pack: &TxPack) -> Vec<u8> {
        match self {
            Self::Full(sections) => encode_txpack_with(pack, sections),
            Self::Rates => encode_txpack_rates(pack),
        }
    }
}

/// The shape `?only=rates` or `?with=...` asks for.
pub(crate) fn shape_of(uri: &Uri) -> Result<Shape, ApiError> {
    let query: PackQuery = parse_query(uri)?;
    match (query.only.as_deref(), query.with) {
        (None, with) => Ok(Shape::Full(parse_sections(with.as_deref())?)),
        (Some("rates"), None) => Ok(Shape::Rates),
        _ => Err(ApiError::bad_request(
            "`only` takes `rates`, without `with`".to_owned(),
        )),
    }
}

/// The sections `?with=values,links` asks for (none without it).
pub(crate) fn sections_of(uri: &Uri) -> Result<Sections, ApiError> {
    match shape_of(uri)? {
        Shape::Full(sections) => Ok(sections),
        Shape::Rates => Err(ApiError::bad_request(
            "only=rates is for projected blocks".to_owned(),
        )),
    }
}

fn parse_sections(with: Option<&str>) -> Result<Sections, ApiError> {
    let mut sections = Sections::default();
    for name in with.into_iter().flat_map(|with| with.split(',')) {
        match name {
            "values" => sections.values = true,
            "links" => sections.links = true,
            _ => {
                return Err(ApiError::bad_request(format!(
                    "with takes values and links, not {name:?}"
                )))
            }
        }
    }
    Ok(sections)
}

/// What tells payloads with different sections apart in the response cache.
pub(crate) fn key_suffix(sections: Sections) -> &'static str {
    match (sections.values, sections.links) {
        (false, false) => "",
        (true, false) => "?values",
        (false, true) => "?links",
        (true, true) => "?values,links",
    }
}
