//! The size and transparency of a PNG from its first few kilobytes.
//!
//! A decoder answers the same question, but sets up its inflate buffers first, over a
//! hundred kilobytes for every texture of a folder.

/// How much of a file [`read`] is given. What comes before the pixels usually fits.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) const PREFIX: usize = 4 << 10;

/// Width, height and whether the decoded image has an alpha channel.
///
/// `None` when `bytes` is not a PNG, ends before the pixels start or has anything unusual
/// in it. The decoder then has the last word.
pub(crate) fn read(bytes: &[u8]) -> Option<(u32, u32, bool)> {
    let mut rest = bytes.strip_prefix(b"\x89PNG\r\n\x1a\n")?;
    let header = next_chunk(&mut rest)?;
    let (b"IHDR", &[w0, w1, w2, w3, h0, h1, h2, h3, depth, colour, 0, 0, 0 | 1]) = header else {
        return None;
    };
    let width = u32::from_be_bytes([w0, w1, w2, w3]);
    let height = u32::from_be_bytes([h0, h1, h2, h3]);
    if width == 0 || height == 0 {
        return None;
    }
    match (colour, depth) {
        (0, 1 | 2 | 4 | 8 | 16) | (3, 1 | 2 | 4 | 8) | (2 | 4 | 6, 8 | 16) => {}
        _ => return None,
    }

    let (mut palette, mut transparent) = (false, false);
    loop {
        // The pixels need not be here in full, only their beginning.
        if rest.get(4..8)? == b"IDAT" {
            break;
        }
        match next_chunk(&mut rest)? {
            (b"PLTE", _) if !palette && !transparent => palette = true,
            (b"tRNS", data) if !transparent => {
                transparent = match colour {
                    0 => data.len() == 2,
                    2 => data.len() == 6,
                    3 => palette && !data.is_empty(),
                    _ => false,
                };
                if !transparent {
                    return None;
                }
            }
            // Lower case is a chunk a reader may skip.
            ([b'a'..=b'z', ..], data) if !data.is_empty() => {}
            _ => return None,
        }
    }
    if colour == 3 && !palette {
        return None;
    }
    Some((width, height, transparent || matches!(colour, 4 | 6)))
}

/// Takes one whole chunk off the front of `rest`: its name and its data. `None` when it
/// goes past the end or its checksum is wrong.
fn next_chunk<'a>(rest: &mut &'a [u8]) -> Option<(&'a [u8; 4], &'a [u8])> {
    let (length, after) = rest.split_first_chunk::<4>()?;
    let length = usize::try_from(u32::from_be_bytes(*length)).ok()?;
    let (named, after) = after.split_at_checked(length.checked_add(4)?)?;
    let (sum, after) = after.split_first_chunk::<4>()?;
    if crc32fast::hash(named) != u32::from_be_bytes(*sum) {
        return None;
    }
    *rest = after;
    named.split_first_chunk::<4>()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chunk(name: &[u8; 4], data: &[u8]) -> Vec<u8> {
        let named = [name.as_slice(), data].concat();
        let length = (data.len() as u32).to_be_bytes();
        let sum = crc32fast::hash(&named).to_be_bytes();
        [&length, named.as_slice(), &sum].concat()
    }

    fn png(depth: u8, colour: u8, chunks: &[Vec<u8>]) -> Vec<u8> {
        let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
        let header = [0, 0, 1, 0, 0, 0, 0, 7, depth, colour, 0, 0, 0];
        out.extend(chunk(b"IHDR", &header));
        out.extend(chunks.concat());
        out.extend(chunk(b"IDAT", &[0; 9]));
        out
    }

    /// What the decoder makes of the same bytes.
    fn decoded(bytes: &[u8]) -> Option<(u32, u32, bool)> {
        use image::ImageDecoder;
        let decoder = image::codecs::png::PngDecoder::new(std::io::Cursor::new(bytes)).ok()?;
        let (width, height) = decoder.dimensions();
        Some((width, height, decoder.color_type().has_alpha()))
    }

    #[test]
    fn agrees_with_the_decoder_on_every_kind_of_png() {
        let plte = || chunk(b"PLTE", &[0; 12]);
        let extras = [
            vec![],
            vec![plte()],
            vec![chunk(b"gAMA", &45455u32.to_be_bytes()), plte()],
            vec![plte(), chunk(b"tRNS", &[0])],
            vec![plte(), chunk(b"tRNS", &[0; 2])],
            vec![chunk(b"tRNS", &[0; 6])],
            vec![chunk(b"tRNS", &[0; 2]), chunk(b"tEXt", b"Title\0x")],
            vec![plte(), plte()],
        ];
        let mut read_here = 0;
        for depth in [0, 1, 2, 3, 4, 8, 16] {
            for colour in 0..8 {
                for chunks in &extras {
                    let bytes = png(depth, colour, chunks);
                    let Some(found) = read(&bytes) else { continue };
                    assert_eq!(Some(found), decoded(&bytes), "{depth} {colour} {chunks:?}");
                    read_here += 1;
                }
            }
        }
        assert!(read_here > 50, "{read_here}");
        for (colour, alpha) in [(0, false), (2, false), (4, true), (6, true)] {
            assert_eq!(read(&png(8, colour, &[])), Some((256, 7, alpha)));
        }
    }

    #[test]
    fn leaves_broken_and_cut_off_files_to_the_decoder() {
        let whole = png(8, 2, &[]);
        let pixels = whole.len() - 21;
        for end in 0..whole.len() {
            assert_eq!(read(&whole[..end]).is_some(), end >= pixels + 8, "{end}");
        }
        for at in 0..pixels {
            let mut broken = whole.clone();
            broken[at] ^= 0x40;
            assert_eq!(read(&broken), None, "{at}");
        }
    }
}
