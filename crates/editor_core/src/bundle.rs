//! Files that come inside the binary: the example maps, what goes with them, and the
//! manual. `build.rs` compresses them, and each is unpacked only when it is asked for.

use std::borrow::Cow;
use std::ops::Range;
use std::sync::OnceLock;

static BLOB: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/bundle.bin"));

include!(concat!(env!("OUT_DIR"), "/bundle.rs"));

/// One file in the binary.
pub struct Packed {
    /// Its path among the installed examples, or its file name for a manual.
    pub name: &'static str,
    /// The SHA-256 of its contents.
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    pub digest: [u8; 32],
    place: Range<usize>,
    length: usize,
    compressed: bool,
    kept: OnceLock<Cow<'static, [u8]>>,
}

impl Packed {
    const fn new(
        name: &'static str,
        place: Range<usize>,
        length: usize,
        compressed: bool,
        digest: [u8; 32],
    ) -> Self {
        Self {
            name,
            digest,
            place,
            length,
            compressed,
            kept: OnceLock::new(),
        }
    }

    /// The contents, unpacked anew.
    pub fn bytes(&self) -> Cow<'static, [u8]> {
        let stored = &BLOB[self.place.clone()];
        if !self.compressed {
            return Cow::Borrowed(stored);
        }
        let mut bytes = Vec::with_capacity(self.length);
        std::io::Read::read_to_end(&mut flate2::read::DeflateDecoder::new(stored), &mut bytes)
            .expect("the build script packed this file");
        Cow::Owned(bytes)
    }

    /// The contents, unpacked the first time and then kept.
    pub fn kept(&'static self) -> &'static [u8] {
        self.kept.get_or_init(|| self.bytes())
    }

    /// The contents of a text file, kept like those of [`Self::kept`].
    pub fn text(&'static self) -> &'static str {
        std::str::from_utf8(self.kept()).expect("the bundled text is UTF-8")
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    #[test]
    fn every_file_unpacks_to_what_was_packed() {
        use sha2::Digest;
        assert!(MAPS.len() > 10 && RESOURCES.len() > 300 && MANUALS.len() > 20);
        for file in MAPS.iter().chain(&RESOURCES).chain(&MANUALS) {
            let bytes = file.bytes();
            assert_eq!(bytes.len(), file.length, "{}", file.name);
            assert_eq!(<[u8; 32]>::from(sha2::Sha256::digest(&bytes)), file.digest);
        }
        assert!(BLOB.len() < 11 << 20, "{}", BLOB.len());
    }
}
