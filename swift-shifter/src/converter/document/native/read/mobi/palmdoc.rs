//! PalmDOC compression, the LZ77 variant most MOBI books store their text
//! in, one record at a time.

/// The text of one compressed record. A back-reference reaching before the
/// start of the record, or a code cut off at its end, means the book is
/// damaged.
pub(super) fn decompress(data: &[u8]) -> Result<Vec<u8>, String> {
    let damaged = || "its text doesn't decompress".to_string();
    let mut out = Vec::with_capacity(data.len() * 2);
    let mut i = 0;
    while let Some(&byte) = data.get(i) {
        i += 1;
        match byte {
            // The next 1 to 8 bytes, as they are.
            0x01..=0x08 => {
                let run = data.get(i..i + usize::from(byte)).ok_or_else(damaged)?;
                out.extend_from_slice(run);
                i += run.len();
            }
            0x00 | 0x09..=0x7f => out.push(byte),
            // A space and then a character from 0x40 to 0x7f.
            0xc0..=0xff => out.extend_from_slice(&[b' ', byte ^ 0x80]),
            // 11 bits of distance back and 3 of length (3 to 10 bytes),
            // which may overlap what it copies.
            0x80..=0xbf => {
                let next = *data.get(i).ok_or_else(damaged)?;
                i += 1;
                let pair = u16::from_be_bytes([byte, next]) & 0x3fff;
                let distance = usize::from(pair >> 3);
                let length = usize::from(pair & 7) + 3;
                if distance == 0 || distance > out.len() {
                    return Err(damaged());
                }
                let start = out.len() - distance;
                for k in start..start + length {
                    out.push(out[k]);
                }
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::converter::document::native::read::mobi::build::compress;

    #[test]
    fn every_kind_of_code_decompresses() {
        // Literals, a back-reference copying 6 bytes from 2 back (so it
        // overlaps what it copies), a run of raw bytes and a space pair.
        let data = [b'a', b'b', 0x80, 0x13, 0x02, 0xe9, 0x80, 0xc1];
        assert_eq!(decompress(&data).unwrap(), b"abababab\xe9\x80 A");
    }

    #[test]
    fn our_compressor_round_trips() {
        let text = "<p>Café — the same words, the same words, again and again.</p>\n\
                    \u{1}\u{8} control bytes and a space before @ and ~.";
        let packed = compress(text.as_bytes());
        assert!(packed.len() < text.len(), "repeats are packed");
        assert_eq!(decompress(&packed).unwrap(), text.as_bytes());
    }

    #[test]
    fn damaged_records_are_errors() {
        // A copy from before the start, a cut-off pair and a cut-off run.
        for data in [&[b'a', 0x80, 0x10][..], &[b'a', 0x80], &[0x05, b'a']] {
            assert!(decompress(data).is_err(), "{data:?}");
        }
    }
}
