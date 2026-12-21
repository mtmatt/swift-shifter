//! The container a MOBI book is: a Palm database of records. Record 0 holds
//! the PalmDOC header (compression, text length, encryption), the MOBI
//! header and the EXTH metadata; the text follows in records 1 to n, and
//! images further on. Offsets are those of the MobileRead wiki's MOBI page,
//! and calibre's reader where the wiki is silent.
//!
//! A book is untrusted input: every offset is checked before it's used.

use super::huff::Huff;
use super::palmdoc;

/// The most text a book may decompress to, so a damaged or hostile one
/// can't fill memory.
const MAX_TEXT_BYTES: usize = 512 << 20;

/// Values of the PalmDOC header's compression field.
const UNCOMPRESSED: u16 = 1;
const PALMDOC: u16 = 2;
const HUFF_CDIC: u16 = 17480;

pub(super) fn be_u16(data: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes(
        data.get(at..at.checked_add(2)?)?.try_into().ok()?,
    ))
}

pub(super) fn be_u32(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(
        data.get(at..at.checked_add(4)?)?.try_into().ok()?,
    ))
}

/// A book that isn't one, or is damaged, as the message the user sees.
pub(super) fn damaged(what: &str) -> String {
    format!("The MOBI book is damaged: {what}")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Encoding {
    Utf8,
    /// Windows-1252, MOBI's other text encoding.
    Cp1252,
}

impl Encoding {
    pub(super) fn decode(self, bytes: &[u8]) -> String {
        match self {
            Encoding::Utf8 => String::from_utf8_lossy(bytes).into_owned(),
            Encoding::Cp1252 => bytes.iter().map(|&b| cp1252(b)).collect(),
        }
    }
}

/// A Windows-1252 byte as its character: Latin-1, but for the printable
/// characters in 0x80–0x9f.
fn cp1252(byte: u8) -> char {
    const HIGH: [char; 32] = [
        '€', '\u{81}', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '\u{8d}', 'Ž',
        '\u{8f}', '\u{90}', '‘', '’', '“', '”', '•', '–', '—', '˜', '™', 'š', '›', 'œ', '\u{9d}',
        'ž', 'Ÿ',
    ];
    match byte {
        0x80..=0x9f => HIGH[usize::from(byte - 0x80)],
        _ => char::from(byte),
    }
}

/// EXTH record type of the KF8 header's record number in a joint book.
const EXTH_KF8_BOUNDARY: u32 = 121;

/// A MOBI book's records and what its headers say of them. For a joint
/// MOBI/KF8 book, the records from its KF8 header on, which its record
/// numbers count from.
pub(super) struct Mobi<'a> {
    records: Vec<&'a [u8]>,
    pub encoding: Encoding,
    compression: u16,
    text_records: usize,
    /// Bits saying which entries follow the text at the end of each text
    /// record (see [`trailing_size`]).
    extra_flags: u16,
    /// For KF8, the FDST record dividing the text into flows: the parts'
    /// markup first, then stylesheets and the like.
    fdst: Option<usize>,
    /// The records `recindex` and `kindle:embed` count images in, from 1:
    /// from the first image record on, and in a joint book's KF8 part the
    /// MOBI part's before its own, as calibre counts them.
    resources: Vec<&'a [u8]>,
    /// The HUFF record and the number of records it and its CDICs take up.
    huff: Option<(usize, usize)>,
    /// The title from the MOBI header.
    pub full_name: Option<String>,
    /// EXTH records, by type, in the order they're stored.
    pub exth: Vec<(u32, &'a [u8])>,
}

impl<'a> Mobi<'a> {
    /// The records and headers of the book `data`. A joint book is read
    /// from its KF8 part, unless that's damaged: the MOBI part's markup has
    /// lost its headings to font sizes, as KindleGen and calibre write it.
    /// DRM-protected books are refused here, before their text is touched.
    pub(super) fn parse(data: &'a [u8]) -> Result<Mobi<'a>, String> {
        if data.len() < 78 || &data[60..68] != b"BOOKMOBI" {
            return Err("Not a MOBI book".to_string());
        }
        let count = usize::from(be_u16(data, 76).unwrap_or(0));
        let mut offsets = Vec::with_capacity(count);
        for i in 0..count {
            let offset =
                be_u32(data, 78 + 8 * i).ok_or_else(|| damaged("its record list is cut off"))?;
            offsets.push(offset as usize);
        }
        let mut records = Vec::with_capacity(count);
        for (i, &start) in offsets.iter().enumerate() {
            let end = offsets.get(i + 1).copied().unwrap_or(data.len());
            let record = data
                .get(start..end)
                .ok_or_else(|| damaged("a record lies outside the file"))?;
            records.push(record);
        }
        let mobi = Mobi::from_records(records)?;
        Ok(mobi.kf8_part().unwrap_or(mobi))
    }

    /// A joint book's KF8 part, if it has a readable one: the records from
    /// the KF8 header on, which EXTH 121 points at, just past a BOUNDARY
    /// record. Its images are counted after the MOBI part's, as calibre
    /// counts them.
    fn kf8_part(&self) -> Option<Mobi<'a>> {
        let start = self.exth_number(EXTH_KF8_BOUNDARY)? as usize;
        let boundary = start.checked_sub(1)?;
        if !self.record(boundary)?.starts_with(b"BOUNDARY") {
            return None;
        }
        let mut kf8 = Mobi::from_records(self.records.get(start..)?.to_vec()).ok()?;
        kf8.fdst?;
        // The MOBI part's images run from its first image record to the
        // boundary.
        let past_boundary = self.records.len() - boundary;
        let images = self.resources.len().saturating_sub(past_boundary);
        kf8.resources
            .splice(0..0, self.resources[..images].iter().copied());
        Some(kf8)
    }

    /// What the headers in `records[0]` say of `records`.
    fn from_records(records: Vec<&'a [u8]>) -> Result<Mobi<'a>, String> {
        let header = *records
            .first()
            .ok_or_else(|| damaged("it has no records"))?;
        if header.len() < 16 {
            return Err(damaged("its header is cut off"));
        }
        let field = |at: usize| be_u32(header, at);

        if be_u16(header, 12) != Some(0) {
            return Err("The MOBI book is protected with DRM, so it can't be read: \
                        Swift Shifter only converts books without DRM"
                .to_string());
        }
        let compression = be_u16(header, 0).unwrap_or(0);
        if ![UNCOMPRESSED, PALMDOC, HUFF_CDIC].contains(&compression) {
            return Err(damaged(&format!(
                "its text uses an unknown compression ({compression})"
            )));
        }
        let text_records = usize::from(be_u16(header, 8).unwrap_or(0));
        // Without a first image record, images follow the text.
        let resources = records.get(text_records + 1..).unwrap_or(&[]).to_vec();
        let mut mobi = Mobi {
            encoding: Encoding::Cp1252,
            compression,
            text_records,
            extra_flags: 0,
            fdst: None,
            resources,
            huff: None,
            full_name: None,
            exth: Vec::new(),
            records,
        };
        // Old Mobipocket books have the PalmDOC header alone.
        if !header[16..].starts_with(b"MOBI") {
            return Ok(mobi);
        }
        let header_length = field(20).unwrap_or(0) as usize;
        if field(28) == Some(65001) {
            mobi.encoding = Encoding::Utf8;
        }
        // KF8 is version 8 with an FDST record; old books may have any
        // number in the version field.
        if field(0x68).is_some_and(|version| version >= 8) {
            mobi.fdst = field(0xc0)
                .map(|index| index as usize)
                .filter(|&index| mobi.record(index).is_some_and(|r| r.starts_with(b"FDST")));
        }
        // calibre's bounds: the field is there, and a header longer than
        // this is garbage.
        if (0xe4..=500).contains(&header_length) {
            mobi.extra_flags = be_u16(header, 0xf2).unwrap_or(0);
        }
        if let Some(first) = field(0x6c)
            .map(|index| index as usize)
            .filter(|&index| index > 0 && index <= mobi.records.len())
        {
            mobi.resources = mobi.records[first..].to_vec();
        }
        if compression == HUFF_CDIC {
            let first = field(0x70).unwrap_or(0) as usize;
            let count = field(0x74).unwrap_or(0) as usize;
            mobi.huff = Some((first, count));
        }
        if let (Some(offset), Some(length)) = (field(0x54), field(0x58)) {
            let start = offset as usize;
            if let Some(name) = header.get(start..start.saturating_add(length as usize)) {
                mobi.full_name = Some(mobi.encoding.decode(name));
            }
        }
        if field(0x80).is_some_and(|flags| flags & 0x40 != 0) {
            mobi.exth = exth(header.get(16 + header_length..).unwrap_or(&[]));
        }
        Ok(mobi)
    }

    /// Record `index`, if the book has it.
    pub(super) fn record(&self, index: usize) -> Option<&'a [u8]> {
        self.records.get(index).copied()
    }

    /// The record of image `recindex` (counted from 1, as `<img
    /// recindex="00001">`, `kindle:embed:0001` and the EXTH cover offset
    /// + 1 count).
    pub(super) fn image(&self, recindex: usize) -> Option<&'a [u8]> {
        self.resources.get(recindex.checked_sub(1)?).copied()
    }

    /// The EXTH records of `kind`, decoded.
    pub(super) fn exth_text(&self, kind: u32) -> impl Iterator<Item = String> + '_ {
        self.exth
            .iter()
            .filter(move |(k, _)| *k == kind)
            .map(|(_, data)| self.encoding.decode(data).trim().to_string())
            .filter(|text| !text.is_empty())
    }

    /// The first EXTH record of `kind` as a number.
    pub(super) fn exth_number(&self, kind: u32) -> Option<u32> {
        self.exth
            .iter()
            .find(|(k, data)| *k == kind && data.len() == 4)
            .and_then(|(_, data)| be_u32(data, 0))
    }

    /// The markup in `text`: all of it for MOBI, the first flow for KF8.
    pub(super) fn markup<'t>(&self, text: &'t [u8]) -> &'t [u8] {
        let flow = self.fdst.and_then(|index| {
            let fdst = self.record(index)?;
            let start = be_u32(fdst, 12)? as usize;
            let end = be_u32(fdst, 16)? as usize;
            text.get(start..end.min(text.len()))
        });
        flow.unwrap_or(text)
    }

    /// Whether the book is KF8 (AZW3), whose parts are each a whole page.
    pub(super) fn is_kf8(&self) -> bool {
        self.fdst.is_some()
    }

    /// The book's text, decompressed: its markup (with `filepos` links
    /// counting bytes in it), and for KF8 its other flows after it.
    pub(super) fn text(&self) -> Result<Vec<u8>, String> {
        let mut huff = match self.huff {
            Some((first, count)) => {
                let tables = first
                    .checked_add(count)
                    .and_then(|end| self.records.get(first..end))
                    .filter(|tables| !tables.is_empty())
                    .ok_or_else(|| damaged("its compression tables are missing"))?;
                Some(Huff::new(tables[0], &tables[1..]).map_err(|e| damaged(&e))?)
            }
            None => None,
        };
        let mut text = Vec::new();
        for index in 1..=self.text_records {
            let record = self
                .record(index)
                .ok_or_else(|| damaged("its text is cut off"))?;
            let size = trailing_size(record, self.extra_flags)
                .ok_or_else(|| damaged("a text record is cut off"))?;
            let record = &record[..record.len() - size];
            let budget = MAX_TEXT_BYTES - text.len();
            let plain = match (self.compression, &mut huff) {
                (PALMDOC, _) => palmdoc::decompress(record),
                (HUFF_CDIC, Some(huff)) => huff.decompress(record, budget),
                (HUFF_CDIC, None) => Err("its compression tables are missing".to_string()),
                _ => Ok(record.to_vec()),
            }
            .map_err(|e| damaged(&e))?;
            if plain.len() > budget {
                return Err(damaged("its text is too large to convert"));
            }
            text.extend_from_slice(&plain);
        }
        Ok(text)
    }
}

/// The EXTH records in `data`, which starts with the EXTH header. A record
/// running past the end ends the list: metadata isn't worth failing for.
fn exth(data: &[u8]) -> Vec<(u32, &[u8])> {
    let mut records = Vec::new();
    if !data.starts_with(b"EXTH") {
        return records;
    }
    let count = be_u32(data, 8).unwrap_or(0);
    let mut at = 12;
    for _ in 0..count {
        let (Some(kind), Some(length)) = (be_u32(data, at), be_u32(data, at + 4)) else {
            break;
        };
        let length = length as usize;
        let Some(value) = length
            .checked_sub(8)
            .and_then(|len| data.get(at + 8..at + 8 + len))
        else {
            break;
        };
        records.push((kind, value));
        at += length;
    }
    records
}

/// How many bytes at the end of a text record aren't text: one entry per
/// bit set in `flags` above the lowest, each ending in its own size
/// (written backwards, 7 bits a byte), and, when the lowest bit is set,
/// the bytes of a character the record boundary splits. `None` if they
/// would take up more than the record.
fn trailing_size(record: &[u8], flags: u16) -> Option<usize> {
    let mut size = 0usize;
    let mut entries = flags >> 1;
    while entries != 0 {
        if entries & 1 != 0 {
            let end = record.len().checked_sub(size)?;
            let mut entry = 0usize;
            for (k, &byte) in record[..end].iter().rev().take(4).enumerate() {
                entry |= usize::from(byte & 0x7f) << (7 * k);
                if byte & 0x80 != 0 {
                    break;
                }
            }
            size = size.checked_add(entry)?;
        }
        entries >>= 1;
    }
    if flags & 1 != 0 {
        let at = record.len().checked_sub(size)?.checked_sub(1)?;
        size += usize::from(record[at] & 3) + 1;
    }
    (size <= record.len()).then_some(size)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trailing_entries_are_measured_from_the_end() {
        // Text, a split character's 2 bytes and their count, then an entry
        // of 3 bytes whose size is written backwards as one byte.
        let record = b"text\xe2\x82\x02ab\x83";
        assert_eq!(trailing_size(record, 0b11), Some(6));
        assert_eq!(trailing_size(record, 0b10), Some(3));
        assert_eq!(trailing_size(record, 0), Some(0));
        // A size in 2 bytes, the last the lowest 7 bits: 1 << 7 | 1.
        let mut long = vec![b'x'; 130];
        long.extend_from_slice(&[0x81, 0x01]);
        assert_eq!(trailing_size(&long, 0b10), Some(129));
        assert_eq!(trailing_size(b"\x85", 0b10), None, "more than the record");
        assert_eq!(trailing_size(b"", 0b01), None);
    }

    #[test]
    fn cp1252_maps_its_high_characters() {
        assert_eq!(
            Encoding::Cp1252.decode(b"\x93caf\xe9\x94 \x80 \x97"),
            "“café” € —"
        );
    }

    #[test]
    fn exth_stops_at_a_record_running_past_the_end() {
        let mut data = b"EXTH\0\0\0\0\0\0\0\x02".to_vec();
        data.extend_from_slice(&[0, 0, 0, 100, 0, 0, 0, 11, b'A', b'n', b'n']);
        data.extend_from_slice(&[0, 0, 0, 100, 0, 0, 0, 99, b'B']);
        assert_eq!(exth(&data), [(100, &b"Ann"[..])]);
    }
}
