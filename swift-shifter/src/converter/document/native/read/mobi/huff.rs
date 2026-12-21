//! HUFF/CDIC, the compression some MOBI books store their text in: Huffman
//! codes name phrases in a dictionary, and a phrase may itself be
//! compressed. Every table comes from the book, so each is checked as it's
//! used: a damaged one is an error, never a panic.

use std::borrow::Cow;

use super::pdb::{be_u16, be_u32};

/// Phrases nest inside one another no deeper than this, so a damaged
/// dictionary can't overflow the stack.
const MAX_DEPTH: usize = 32;

pub(super) struct Huff<'a> {
    /// By a code's top byte: its length in bits, whether that length is
    /// final, and the largest code of that length, left-aligned in 32 bits.
    by_top_byte: Vec<(usize, bool, u64)>,
    /// By code length, for codes longer than their top byte tells: the
    /// smallest and largest code, left-aligned in 32 bits.
    min_code: [u64; 33],
    max_code: [u64; 33],
    phrases: Vec<Phrase<'a>>,
    /// Total bytes allocated by expanding compressed phrases.
    expanded_bytes: usize,
}

enum Phrase<'a> {
    /// Still compressed.
    Packed(&'a [u8]),
    /// Being expanded: met again inside itself, the dictionary loops.
    Expanding,
    Plain(Cow<'a, [u8]>),
}

fn damaged() -> String {
    "its text doesn't decompress".to_string()
}

impl<'a> Huff<'a> {
    /// The code tables in the HUFF record and the phrases in the CDIC
    /// records after it.
    pub(super) fn new(huff: &[u8], cdics: &[&'a [u8]]) -> Result<Huff<'a>, String> {
        let u32_at = |data: &[u8], at: usize| be_u32(data, at).ok_or_else(damaged);
        if !huff.starts_with(b"HUFF\0\0\0\x18") {
            return Err(damaged());
        }
        let top_bytes = u32_at(huff, 8)? as usize;
        let lengths = u32_at(huff, 12)? as usize;

        let mut by_top_byte = Vec::with_capacity(256);
        for i in 0..256 {
            let entry = u32_at(huff, top_bytes.saturating_add(4 * i))?;
            let length = (entry & 0x1f) as usize;
            let last = entry & 0x80 != 0;
            if length == 0 || (length <= 8 && !last) {
                return Err(damaged());
            }
            let max = ((u64::from(entry >> 8) + 1) << (32 - length)) - 1;
            by_top_byte.push((length, last, max));
        }
        let mut min_code = [0; 33];
        let mut max_code = [u32::MAX.into(); 33];
        for length in 1..=32 {
            let at = lengths.saturating_add(8 * (length - 1));
            min_code[length] = u64::from(u32_at(huff, at)?) << (32 - length);
            max_code[length] = ((u64::from(u32_at(huff, at + 4)?) + 1) << (32 - length)) - 1;
        }

        let mut phrases = Vec::new();
        for cdic in cdics {
            if !cdic.starts_with(b"CDIC\0\0\0\x10") {
                return Err(damaged());
            }
            let total = u32_at(cdic, 8)? as usize;
            let bits = u32_at(cdic, 12)?;
            let here = 1usize
                .checked_shl(bits)
                .unwrap_or(usize::MAX)
                .min(total.saturating_sub(phrases.len()));
            for i in 0..here {
                let u16_at = |at: usize| be_u16(cdic, at).ok_or_else(damaged);
                let offset = usize::from(u16_at(16 + 2 * i)?);
                let header = u16_at(16 + offset)?;
                let start = 18 + offset;
                let bytes = cdic
                    .get(start..start + usize::from(header & 0x7fff))
                    .ok_or_else(damaged)?;
                phrases.push(if header & 0x8000 != 0 {
                    Phrase::Plain(Cow::Borrowed(bytes))
                } else {
                    Phrase::Packed(bytes)
                });
            }
        }
        Ok(Huff {
            by_top_byte,
            min_code,
            max_code,
            phrases,
            expanded_bytes: 0,
        })
    }

    /// One record's text, which may be no longer than `budget` bytes.
    pub(super) fn decompress(&mut self, data: &[u8], budget: usize) -> Result<Vec<u8>, String> {
        let mut out = Vec::new();
        self.unpack(data, &mut out, budget, 0)?;
        Ok(out)
    }

    fn unpack(
        &mut self,
        data: &[u8],
        out: &mut Vec<u8>,
        budget: usize,
        depth: usize,
    ) -> Result<(), String> {
        if depth > MAX_DEPTH {
            return Err(damaged());
        }
        // 64 bits of the input from byte `at`, zeros past its end.
        let window = |at: usize| {
            let mut bytes = [0; 8];
            for (k, byte) in bytes.iter_mut().enumerate() {
                *byte = data.get(at + k).copied().unwrap_or(0);
            }
            u64::from_be_bytes(bytes)
        };
        let mut bits_left = data.len() as i64 * 8;
        let mut at = 0;
        let mut bits = window(at);
        // The next code starts this many bits above the window's low half.
        let mut shift: i64 = 32;
        loop {
            if bits_left <= 0 {
                return Ok(());
            }
            if shift <= 0 {
                at += 4;
                bits = window(at);
                shift += 32;
            }
            let code = (bits >> shift) & 0xffff_ffff;
            let (mut length, last, mut max) = self.by_top_byte[(code >> 24) as usize];
            if !last {
                while code < self.min_code[length] {
                    length += 1;
                    if length as i64 > bits_left {
                        return Ok(());
                    }
                    if length > 32 {
                        return Err(damaged());
                    }
                }
                max = self.max_code[length];
            }
            shift -= length as i64;
            bits_left -= length as i64;
            if bits_left < 0 {
                return Ok(());
            }
            let index = max.checked_sub(code).ok_or_else(damaged)? >> (32 - length);
            let index = usize::try_from(index).map_err(|_| damaged())?;
            self.expand(index, budget, depth)?;
            let Some(Phrase::Plain(phrase)) = self.phrases.get(index) else {
                unreachable!("expand leaves the phrase plain");
            };
            if depth > 0 {
                if self.expanded_bytes.saturating_add(phrase.len()) > budget {
                    return Err("its text is too large to convert".to_string());
                }
                self.expanded_bytes += phrase.len();
            } else if out.len().saturating_add(phrase.len()) > budget {
                return Err("its text is too large to convert".to_string());
            }
            out.extend_from_slice(phrase);
        }
    }

    /// Makes phrase `index` plain, expanding it if it's compressed.
    fn expand(&mut self, index: usize, budget: usize, depth: usize) -> Result<(), String> {
        let phrase = self.phrases.get_mut(index).ok_or_else(damaged)?;
        let packed = match std::mem::replace(phrase, Phrase::Expanding) {
            Phrase::Packed(packed) => packed,
            Phrase::Expanding => return Err(damaged()),
            plain => {
                *phrase = plain;
                return Ok(());
            }
        };
        let mut plain = Vec::new();
        self.unpack(packed, &mut plain, budget, depth + 1)?;
        self.phrases[index] = Phrase::Plain(Cow::Owned(plain));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::converter::document::native::read::mobi::build::{cdic, huff_table};

    /// Our test tables: each byte is an 8-bit code for its own phrase,
    /// `phrases[byte]`.
    fn with_huff(phrases: &[(&[u8], bool)], f: impl FnOnce(&mut Huff<'_>)) {
        let table = huff_table();
        let dict = cdic(phrases);
        let mut huff = Huff::new(&table, &[&dict]).unwrap();
        f(&mut huff);
    }

    #[test]
    fn codes_name_plain_and_compressed_phrases() {
        let mut phrases: Vec<(&[u8], bool)> = vec![(b"?", true); 256];
        phrases[b'a' as usize] = (b"Hello", true);
        phrases[b'b' as usize] = (b", ", true);
        // A compressed phrase: its codes name other phrases.
        phrases[b'c' as usize] = (b"ab", false);
        with_huff(&phrases, |huff| {
            assert_eq!(huff.decompress(b"abc", 100).unwrap(), b"Hello, Hello, ");
            assert!(huff.decompress(b"abc", 10).is_err(), "over budget");
        });
    }

    #[test]
    fn looping_or_damaged_tables_are_errors() {
        let mut phrases: Vec<(&[u8], bool)> = vec![(b"?", true); 256];
        phrases[b'a' as usize] = (b"a", false);
        with_huff(&phrases, |huff| {
            assert!(huff.decompress(b"a", 100).is_err());
        });
        assert!(Huff::new(b"HUFF\0\0\0\x18", &[]).is_err());
        assert!(Huff::new(&huff_table(), &[b"CDIC"]).is_err());
        // A code naming a phrase past the dictionary's end.
        let table = huff_table();
        let dict = cdic(&[(b"x", true)]);
        let short = Huff::new(&table, &[&dict]);
        assert!(short.unwrap().decompress(b"a", 100).is_err());
    }

    #[test]
    fn non_full_tree_handles_byte_boundary_and_zero_padding() {
        // 2-bit codes: `11` -> phrase 0 ("A"), `10` -> phrase 1 ("B").
        // Top bytes `0xxxxxxx` are unused (`length = 9, last = false`) with
        // `min_code > 0` for all lengths >= 9.
        let mut table = b"HUFF\0\0\0\x18".to_vec();
        let top_bytes: u32 = 24;
        let lengths: u32 = top_bytes + 256 * 4;
        table.extend_from_slice(&top_bytes.to_be_bytes());
        table.extend_from_slice(&lengths.to_be_bytes());
        table.extend_from_slice(&[0; 8]);
        for top in 0u32..256 {
            let entry: u32 = if top >= 0x80 { (3 << 8) | 0x80 | 2 } else { 9 };
            table.extend_from_slice(&entry.to_be_bytes());
        }
        for len in 1..=32 {
            let (min, max) = if len >= 9 { (1u32, 1u32) } else { (0, 0) };
            table.extend_from_slice(&min.to_be_bytes());
            table.extend_from_slice(&max.to_be_bytes());
        }
        let dict = cdic(&[(b"A", true), (b"B", true)]);
        let mut huff = Huff::new(&table, &[&dict]).unwrap();
        // Ends exactly on a byte boundary: 10 11 10 11 -> "BABA".
        assert_eq!(huff.decompress(&[0b1011_1011], 100).unwrap(), b"BABA");
        // Ends with trailing zero padding: 10 11 0000 -> "BA".
        assert_eq!(huff.decompress(&[0b1011_0000], 100).unwrap(), b"BA");
        // Single code with 6 zero padding bits: 11 000000 -> "A".
        assert_eq!(huff.decompress(&[0b1100_0000], 100).unwrap(), b"A");
        // Empty record.
        assert_eq!(huff.decompress(&[], 100).unwrap(), b"");
    }

    #[test]
    fn overlapping_cdic_entries_are_bounded() {
        // Build a CDIC record where entry 0 is a 64-byte plain phrase and
        // entries 1..=255 all share the same offset to a 1-byte packed
        // phrase `[0]` (expanding to 64 bytes each).
        let count: usize = 256;
        let mut record = b"CDIC\0\0\0\x10".to_vec();
        record.extend_from_slice(&(count as u32).to_be_bytes());
        record.extend_from_slice(&8u32.to_be_bytes());
        let plain_offset = (count * 2) as u16;
        let packed_offset = plain_offset + 2 + 64;
        record.extend_from_slice(&plain_offset.to_be_bytes());
        for _ in 1..count {
            record.extend_from_slice(&packed_offset.to_be_bytes());
        }
        // Entry 0: plain 64-byte slice.
        record.extend_from_slice(&(0x8000u16 | 64).to_be_bytes());
        record.extend_from_slice(&[b'x'; 64]);
        // Shared packed slice: 1 byte naming entry 0.
        record.extend_from_slice(&1u16.to_be_bytes());
        record.push(0);

        let table = huff_table();
        let mut huff = Huff::new(&table, &[&record]).unwrap();
        // Borrowing keeps Huff::new free of eager allocations.
        assert_eq!(huff.expanded_bytes, 0);
        // Expanding 3 distinct packed entries (3 * 64 = 192 <= 200) succeeds.
        assert_eq!(huff.decompress(&[1, 2, 3], 200).unwrap().len(), 192);
        assert_eq!(huff.expanded_bytes, 192);
        // Expanding a 4th packed entry pushes expanded_bytes past budget (256 > 200).
        let err = huff.decompress(&[4], 200).unwrap_err();
        assert!(err.contains("too large"), "{err}");
    }
}
