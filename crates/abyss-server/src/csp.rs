//! The `Content-Security-Policy` of every answer, built at start from the page actually served.

use axum::http::HeaderValue;
use base64::Engine;
use sha2::{Digest, Sha256};

/// Everything but `script-src`. Style attributes are what the views set sizes and colours with;
/// `data:` is the icon and `blob:` what exports are drawn from.
const DIRECTIVES: &str = "default-src 'self'; worker-src 'self'; style-src 'self'; \
style-src-attr 'unsafe-inline'; img-src 'self' data: blob:; font-src 'self'; connect-src 'self'; \
object-src 'none'; base-uri 'none'; form-action 'self'; frame-ancestors 'none'";
/// The graph compiles WebAssembly; no other evaluation is allowed.
const SCRIPT_SOURCES: &str = "script-src 'self' 'wasm-unsafe-eval'";

/// The policy for `page`: its inline scripts are allowed by their hashes, no other inline script.
pub(crate) fn policy(page: Option<&[u8]>) -> HeaderValue {
    let page = String::from_utf8_lossy(page.unwrap_or_default());
    let mut scripts = SCRIPT_SOURCES.to_owned();
    for body in inline_scripts(&page) {
        let hash = base64::engine::general_purpose::STANDARD.encode(Sha256::digest(body));
        scripts.push_str(&format!(" 'sha256-{hash}'"));
    }
    let (first, rest) = DIRECTIVES.split_once("; ").unwrap_or((DIRECTIVES, ""));
    HeaderValue::from_str(&format!("{first}; {scripts}; {rest}"))
        .expect("the policy is made of ASCII constants and base64")
}

/// The contents of the `<script>` elements of `page` that have no `src`.
fn inline_scripts(page: &str) -> Vec<&str> {
    let mut found = Vec::new();
    let mut rest = page;
    while let Some(start) = rest.find("<script") {
        let Some((attributes, after)) = rest[start..].split_once('>') else {
            break;
        };
        let Some((body, tail)) = after.split_once("</script>") else {
            break;
        };
        if !attributes.contains(" src=") {
            found.push(body);
        }
        rest = tail;
    }
    found
}
