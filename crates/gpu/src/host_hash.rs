//! Gated SHA-256 digests of the host inputs handed to the GPU.
//!
//! Hashing is enabled only when `TANDOOR_HOST_HASH=1` is set for the process.
//! When the variable is absent or any other value, no bytes are hashed and
//! nothing is printed.

use std::sync::OnceLock;

use tandoor_core::hash::sha256_chunks;

/// True when the process was started with host input hashing enabled.
pub fn enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var("TANDOOR_HOST_HASH").is_ok_and(|value| value == "1"))
}

/// Print one named digest for a byte slice.
pub fn report(name: &str, bytes: &[u8]) {
    report_chunks(name, [bytes]);
}

/// Print one named digest for a sequence of byte chunks.
pub fn report_chunks<'a>(name: &str, chunks: impl IntoIterator<Item = &'a [u8]>) {
    report_digest(name, &sha256_chunks(chunks));
}

/// Print one named digest already computed by the caller.
pub fn report_digest(name: &str, digest: &str) {
    eprintln!("TANDOOR_HOST_HASH name={name} sha256={digest}");
}

/// The lowercase hexadecimal SHA-256 of one byte slice.
pub fn digest(bytes: &[u8]) -> String {
    sha256_chunks([bytes])
}
