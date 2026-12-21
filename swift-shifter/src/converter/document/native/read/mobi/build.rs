//! A small MOBI writer for the tests, so every fixture is our own: a Palm
//! database with the PalmDOC, MOBI and EXTH headers, text records (stored,
//! PalmDOC- or HUFF/CDIC-compressed, with trailing entries), and image
//! records. `kf8_flows` makes it a KF8 book instead: version 8, with its
//! text split into flows by an FDST record; [`joint`] puts a MOBI and a
//! KF8 book in one file.

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Compression {
    None,
    PalmDoc,
    /// Each byte an 8-bit code for itself (see [`huff_table`]).
    Huff,
}

pub(super) struct Book {
    /// The text, in the encoding `utf8` says.
    pub html: Vec<u8>,
    pub compression: Compression,
    pub utf8: bool,
    /// The PalmDOC header's encryption field: not 0 means DRM.
    pub encryption: u16,
    pub full_name: String,
    pub exth: Vec<(u32, Vec<u8>)>,
    pub images: Vec<Vec<u8>>,
    /// Bytes of text per record: small, so characters and back-references
    /// meet record boundaries.
    pub record_size: usize,
    /// For KF8: the other flows (stylesheets) after the text, each its own
    /// FDST entry.
    pub kf8_flows: Option<Vec<String>>,
}

impl Default for Book {
    fn default() -> Self {
        Book {
            html: Vec::new(),
            compression: Compression::PalmDoc,
            utf8: true,
            encryption: 0,
            full_name: "Full Name".to_string(),
            exth: Vec::new(),
            images: Vec::new(),
            record_size: 64,
            kf8_flows: None,
        }
    }
}

fn put_u16(buf: &mut [u8], at: usize, value: u16) {
    buf[at..at + 2].copy_from_slice(&value.to_be_bytes());
}

fn put_u32(buf: &mut [u8], at: usize, value: u32) {
    buf[at..at + 4].copy_from_slice(&value.to_be_bytes());
}

impl Book {
    pub(super) fn bytes(&self) -> Vec<u8> {
        pdb(&self.records(&[]))
    }

    /// The records of this book, its header with `more_exth` too.
    fn records(&self, more_exth: &[(u32, Vec<u8>)]) -> Vec<Vec<u8>> {
        let mut text = self.html.clone();
        let mut flows = vec![(0, text.len())];
        for flow in self.kf8_flows.iter().flatten() {
            let start = text.len();
            text.extend_from_slice(flow.as_bytes());
            flows.push((start, text.len()));
        }

        let mut records: Vec<Vec<u8>> = vec![Vec::new()];
        let mut start = 0;
        while start < text.len() {
            let end = (start + self.record_size).min(text.len());
            records.push(self.text_record(&text, start, end));
            start = end;
        }
        let text_records = records.len() - 1;
        let first_image = records.len();
        records.extend(self.images.iter().cloned());
        let huff = records.len();
        if self.compression == Compression::Huff {
            let identity: Vec<[u8; 1]> = (0..=255).map(|b| [b]).collect();
            let phrases: Vec<(&[u8], bool)> = identity.iter().map(|b| (&b[..], true)).collect();
            records.push(huff_table());
            records.push(cdic(&phrases));
        }
        let fdst = records.len();
        if self.kf8_flows.is_some() {
            let mut record = b"FDST".to_vec();
            record.extend_from_slice(&12u32.to_be_bytes());
            record.extend_from_slice(&(flows.len() as u32).to_be_bytes());
            for (start, end) in &flows {
                record.extend_from_slice(&(*start as u32).to_be_bytes());
                record.extend_from_slice(&(*end as u32).to_be_bytes());
            }
            records.push(record);
        }
        records[0] = self.header(text.len(), text_records, first_image, huff, fdst, more_exth);
        records
    }

    /// The text in `start..end`, compressed, then the bytes that finish a
    /// character the boundary splits and their count, then an entry of 3
    /// bytes, as flags 0b11 say.
    fn text_record(&self, text: &[u8], start: usize, end: usize) -> Vec<u8> {
        let mut overlap = end;
        while overlap < text.len() && overlap - end < 3 && text[overlap] & 0xc0 == 0x80 {
            overlap += 1;
        }
        let mut record = match self.compression {
            Compression::None | Compression::Huff => text[start..end].to_vec(),
            Compression::PalmDoc => compress(&text[start..end]),
        };
        record.extend_from_slice(&text[end..overlap]);
        record.push((overlap - end) as u8);
        record.extend_from_slice(&[0x07, 0x07, 0x83]);
        record
    }

    fn header(
        &self,
        text_length: usize,
        text_records: usize,
        first_image: usize,
        huff: usize,
        fdst: usize,
        more_exth: &[(u32, Vec<u8>)],
    ) -> Vec<u8> {
        let mut header = vec![0u8; 16 + 232];
        let compression = match self.compression {
            Compression::None => 1,
            Compression::PalmDoc => 2,
            Compression::Huff => 17480,
        };
        put_u16(&mut header, 0, compression);
        put_u32(&mut header, 4, text_length as u32);
        put_u16(&mut header, 8, text_records as u16);
        put_u16(&mut header, 10, self.record_size as u16);
        put_u16(&mut header, 12, self.encryption);
        header[16..20].copy_from_slice(b"MOBI");
        put_u32(&mut header, 20, 232);
        put_u32(&mut header, 24, 2);
        put_u32(&mut header, 28, if self.utf8 { 65001 } else { 1252 });
        let version = if self.kf8_flows.is_some() { 8 } else { 6 };
        put_u32(&mut header, 0x24, version);
        put_u32(&mut header, 0x68, version);
        put_u32(&mut header, 0x6c, first_image as u32);
        put_u32(&mut header, 0x70, huff as u32);
        put_u32(&mut header, 0x74, 2);
        put_u32(&mut header, 0x80, 0x50);
        if self.kf8_flows.is_some() {
            put_u32(&mut header, 0xc0, fdst as u32);
        } else {
            put_u16(&mut header, 0xc0, 1);
            put_u16(&mut header, 0xc2, text_records as u16);
        }
        put_u16(&mut header, 0xf2, 0b11);

        let mut exth = b"EXTH\0\0\0\0".to_vec();
        let records = self.exth.len() + more_exth.len();
        exth.extend_from_slice(&(records as u32).to_be_bytes());
        for (kind, data) in self.exth.iter().chain(more_exth) {
            exth.extend_from_slice(&kind.to_be_bytes());
            exth.extend_from_slice(&(data.len() as u32 + 8).to_be_bytes());
            exth.extend_from_slice(data);
        }
        while !exth.len().is_multiple_of(4) {
            exth.push(0);
        }
        let exth_length = exth.len() as u32;
        put_u32(&mut exth, 4, exth_length);
        header.extend_from_slice(&exth);
        let name_at = header.len();
        put_u32(&mut header, 0x54, name_at as u32);
        put_u32(&mut header, 0x58, self.full_name.len() as u32);
        header.extend_from_slice(self.full_name.as_bytes());
        header.extend_from_slice(&[0; 2]);
        header
    }
}

/// A joint book, as KindleGen writes: `mobi`'s records, a boundary, and
/// `kf8`'s, which EXTH 121 in the first header points at.
pub(super) fn joint(mobi: &Book, kf8: &Book) -> Vec<u8> {
    let boundary = mobi.records(&[]).len();
    let kf8_header = (boundary as u32 + 1).to_be_bytes().to_vec();
    let mut records = mobi.records(&[(121, kf8_header)]);
    records.push(b"BOUNDARY".to_vec());
    records.extend(kf8.records(&[]));
    pdb(&records)
}

/// A Palm database of `records`, typed as a MOBI book.
pub(super) fn pdb(records: &[Vec<u8>]) -> Vec<u8> {
    let mut out = vec![0u8; 78];
    out[..4].copy_from_slice(b"test");
    out[60..68].copy_from_slice(b"BOOKMOBI");
    put_u16(&mut out, 76, records.len() as u16);
    let mut offset = 78 + 8 * records.len() + 2;
    for (i, record) in records.iter().enumerate() {
        out.extend_from_slice(&(offset as u32).to_be_bytes());
        out.extend_from_slice(&[0, 0, 0, i as u8]);
        offset += record.len();
    }
    out.extend_from_slice(&[0, 0]);
    for record in records {
        out.extend_from_slice(record);
    }
    out
}

/// PalmDOC-compressed `text`, using every kind of code: back-references of
/// 3 to 10 bytes, space pairs, literals and runs of raw bytes.
pub(super) fn compress(text: &[u8]) -> Vec<u8> {
    let literal = |b: u8| b == 0 || (0x09..=0x7f).contains(&b);
    let mut out = Vec::new();
    let mut i = 0;
    while i < text.len() {
        let mut best = (0, 0);
        for from in i.saturating_sub(2047)..i {
            let length = (0..10)
                .take_while(|&k| i + k < text.len() && text[from + k] == text[i + k])
                .count();
            if length > best.0 {
                best = (length, i - from);
            }
        }
        if best.0 >= 3 {
            let pair = 0x8000 | (best.1 << 3) as u16 | (best.0 - 3) as u16;
            out.extend_from_slice(&pair.to_be_bytes());
            i += best.0;
        } else if text[i] == b' ' && text.get(i + 1).is_some_and(|b| (0x40..=0x7f).contains(b)) {
            out.push(text[i + 1] ^ 0x80);
            i += 2;
        } else if literal(text[i]) {
            out.push(text[i]);
            i += 1;
        } else {
            let run = text[i..]
                .iter()
                .take(8)
                .take_while(|&&b| !literal(b))
                .count();
            out.push(run as u8);
            out.extend_from_slice(&text[i..i + run]);
            i += run;
        }
    }
    out
}

/// A HUFF record whose codes are all 8 bits, each byte naming the phrase
/// of its own number.
pub(super) fn huff_table() -> Vec<u8> {
    let mut table = b"HUFF\0\0\0\x18".to_vec();
    table.extend_from_slice(&24u32.to_be_bytes());
    table.extend_from_slice(&(24 + 1024u32).to_be_bytes());
    table.extend_from_slice(&[0; 8]);
    for byte in 0..256u32 {
        // Length 8, final; the largest code is set so that byte b names
        // phrase (max - b) = b.
        table.extend_from_slice(&((2 * byte) << 8 | 0x80 | 8).to_be_bytes());
    }
    table.extend_from_slice(&[0; 256]);
    table
}

/// A CDIC record of `phrases`, each plain or itself compressed.
pub(super) fn cdic(phrases: &[(&[u8], bool)]) -> Vec<u8> {
    let mut record = b"CDIC\0\0\0\x10".to_vec();
    record.extend_from_slice(&(phrases.len() as u32).to_be_bytes());
    record.extend_from_slice(&16u32.to_be_bytes());
    let mut body = Vec::new();
    for (bytes, plain) in phrases {
        let offset = 2 * phrases.len() + body.len();
        record.extend_from_slice(&(offset as u16).to_be_bytes());
        let header = bytes.len() as u16 | if *plain { 0x8000 } else { 0 };
        body.extend_from_slice(&header.to_be_bytes());
        body.extend_from_slice(bytes);
    }
    record.extend_from_slice(&body);
    record
}
