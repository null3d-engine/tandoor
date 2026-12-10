//! SHA-256 hashes of the inputs, for the manifest.

use std::fs::File;
use std::io::{BufReader, Read};
use std::path::Path;

use sha2::{Digest, Sha256};

/// The SHA-256 of a byte slice, as lowercase hexadecimal.
pub fn sha256_bytes(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    format!("{:x}", hasher.finalize())
}

/// The SHA-256 of a sequence of byte chunks, as lowercase hexadecimal.
///
/// It hashes the chunks in order without joining them, so a caller can digest a
/// record it does not want to hold in memory.
pub fn sha256_chunks<I, T>(chunks: I) -> String
where
    I: IntoIterator<Item = T>,
    T: AsRef<[u8]>,
{
    let mut hasher = Sha256::new();
    for chunk in chunks {
        hasher.update(chunk);
    }
    format!("{:x}", hasher.finalize())
}

/// The SHA-256 of a file, as lowercase hexadecimal.
pub fn sha256_file(path: impl AsRef<Path>) -> std::io::Result<String> {
    let file = File::open(path)?;
    let mut reader = BufReader::new(file);
    let mut hasher = Sha256::new();
    let mut block = [0_u8; 1 << 20];
    loop {
        let read = reader.read(&mut block)?;
        if read == 0 {
            break;
        }
        hasher.update(&block[..read]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_byte_slice_hashes_to_its_known_digest() {
        assert_eq!(
            sha256_bytes(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            sha256_bytes(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
    }

    #[test]
    fn chunks_hash_as_their_concatenation() {
        let chunks: [&[u8]; 3] = [b"ab", b"", b"c"];
        assert_eq!(sha256_chunks(chunks), sha256_bytes(b"abc"));
    }
}
