//! Keeps a damaged image from taking the editor down with the library that reads it.

use std::io::{Error, ErrorKind};

/// Runs `read`, which decodes the image in `bytes`, and turns a panic of the decoder into an
/// error.
///
/// A panic cannot be caught in the browser, so the palettes the `png` crate panics on are
/// turned down before it sees them.
pub fn guarded<T, E: From<Error>>(
    bytes: &[u8],
    read: impl FnOnce() -> Result<T, E>,
) -> Result<T, E> {
    if has_bad_palette(bytes) {
        return Err(Error::new(ErrorKind::InvalidData, "the palette of the PNG is damaged").into());
    }
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(read))
        .unwrap_or_else(|_| Err(Error::new(ErrorKind::InvalidData, "the image is damaged").into()))
}

/// Whether `bytes` are a PNG drawn from a palette that ends in the middle of a colour.
fn has_bad_palette(bytes: &[u8]) -> bool {
    const INDEXED: u8 = 3;
    let Some(mut rest) = bytes.strip_prefix(b"\x89PNG\r\n\x1a\n") else {
        return false;
    };
    // The colour type is the tenth byte of the header, the first chunk.
    if rest.get(17) != Some(&INDEXED) {
        return false;
    }
    while let Some((&[a, b, c, d, ref name @ ..], after)) = rest.split_first_chunk::<8>() {
        let length = u32::from_be_bytes([a, b, c, d]);
        match name {
            b"PLTE" => return length % 3 != 0,
            b"IDAT" => return false,
            _ => {}
        }
        // The checksum follows the data.
        let next = usize::try_from(length).ok().and_then(|n| n.checked_add(4));
        let Some(next) = next.and_then(|n| after.get(n..)) else {
            return false;
        };
        rest = next;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(colour: u8, chunks: &[(&[u8; 4], usize)]) -> Vec<u8> {
        let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
        let mut chunk = |name: &[u8; 4], data: &[u8]| {
            out.extend((data.len() as u32).to_be_bytes());
            out.extend(name);
            out.extend(data);
            out.extend([0; 4]);
        };
        chunk(b"IHDR", &[0, 0, 0, 1, 0, 0, 0, 1, 8, colour, 0, 0, 0]);
        for (name, length) in chunks {
            chunk(name, &vec![0; *length]);
        }
        out
    }

    #[test]
    fn only_palettes_of_whole_colours_pass() {
        for (length, bad) in [
            (0, false),
            (3, false),
            (4, true),
            (5, true),
            (768, false),
            (770, true),
        ] {
            let bytes = png(3, &[(b"gAMA", 4), (b"PLTE", length), (b"IDAT", 9)]);
            assert_eq!(has_bad_palette(&bytes), bad, "{length}");
            // A palette is only a hint to an image that is not drawn from it.
            let bytes = png(2, &[(b"PLTE", length), (b"IDAT", 9)]);
            assert!(!has_bad_palette(&bytes), "{length}");
        }
        assert!(!has_bad_palette(&png(3, &[(b"IDAT", 9), (b"PLTE", 4)])));
    }

    #[test]
    fn cut_off_files_are_left_to_the_decoder() {
        let whole = png(3, &[(b"gAMA", 4), (b"PLTE", 6), (b"IDAT", 9)]);
        for end in 0..whole.len() {
            assert!(!has_bad_palette(&whole[..end]), "{end}");
        }
    }

    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn a_panic_of_the_decoder_is_an_error() {
        let result: Result<(), Error> = guarded(b"image", || panic!("decoder"));
        assert_eq!(result.unwrap_err().kind(), ErrorKind::InvalidData);
        assert_eq!(guarded(b"image", || Ok::<_, Error>(7)).unwrap(), 7);
    }
}
