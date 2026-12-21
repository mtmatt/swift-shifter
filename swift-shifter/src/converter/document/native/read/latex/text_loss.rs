//! What of a document's text the reader may lose without a word: the
//! words of its source's text that its reading doesn't hold. Run on the
//! bench's documents before a change goes to review:
//!
//! `cargo test --release --bin swift-shifter text_loss -- --ignored --nocapture`
//!
//! A word is three letters or more. One a command splits, as an accent's
//! (`Erd\H{o}s`), is looked for within the reading's words too.

use super::words::{Word, source_words};
use std::collections::HashSet;

/// The strings of `debug`, a value's `Debug` form, as they are: what's
/// between its quotes, unescaped, and none of its types' names.
fn debug_strings(debug: &str) -> String {
    let mut out = String::new();
    let mut chars = debug.chars();
    while chars.by_ref().any(|c| c == '"') {
        while let Some(c) = chars.next() {
            match c {
                '"' => break,
                '\\' => match chars.next() {
                    Some('n') => out.push('\n'),
                    Some('t') => out.push('\t'),
                    Some('r') => out.push('\r'),
                    Some('0') => out.push('\0'),
                    Some('u') => {
                        let hex: String =
                            chars.by_ref().skip(1).take_while(|c| *c != '}').collect();
                        out.extend(u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32));
                    }
                    Some(escaped) => out.push(escaped),
                    None => {}
                },
                c => out.push(c),
            }
        }
        out.push('\n');
    }
    out
}

/// The words of `source` that `reading`, all the text of a reading of it,
/// doesn't hold: each once, with where it first is.
fn lost_words<'a>(source: &'a str, reading: &str) -> Vec<Word<'a>> {
    let read: HashSet<&str> = reading
        .split(|c: char| !c.is_alphabetic())
        .filter(|word| !word.is_empty())
        .collect();
    let mut seen = HashSet::new();
    let mut lost = Vec::new();
    for word in source_words(source) {
        let first = word.text.chars().next().map_or(0, char::len_utf8);
        let kept = read.contains(word.text)
            || word.split && reading.contains(word.text)
            || word.accented && reading.contains(&word.text[first..]);
        if kept || !seen.insert(word.text) {
            continue;
        }
        lost.push(word);
    }
    lost
}

#[cfg(test)]
mod tests {
    use super::super::{inputs, read};
    use super::*;

    #[test]
    fn lost_words_are_those_the_reading_lacks() {
        let source = "\\begin{document}Kept, Erd\\H{o}s, M\\\"obius, Ha\\ss ler, {TQFT}s, Schr\\\"{o}dinger and lost, lost, cat\\end{document}";
        let lost = lost_words(
            source,
            "Kept, Erdős, Möbius, Haßler, TQFTs, Schrödinger and concatenate",
        );
        let lost: Vec<&str> = lost.iter().map(|word| word.text).collect();
        assert_eq!(lost, ["lost", "cat"]);
        // The first word, after a group that's no text, is one of its own.
        let lost = lost_words("\\begin{document}cat dog\\end{document}", "dog concatenate");
        let lost: Vec<&str> = lost.iter().map(|word| word.text).collect();
        assert_eq!(lost, ["cat"]);
    }

    #[test]
    fn debug_strings_are_its_text_alone() {
        let debug = format!("{:?}", vec![("Ann \"B\"\\", "e\u{301}\n\ta\rb\0")]);
        assert_eq!(debug_strings(&debug), "Ann \"B\"\\\ne\u{301}\n\ta\rb\0\n");
    }

    /// The baseline's lines: a document and a word it loses, now.
    fn baseline_path() -> std::path::PathBuf {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/text-loss/baseline.txt")
    }

    /// The bench's documents' words their readings lack, and their
    /// warnings: failing on those the baseline doesn't hold, which
    /// `TEXT_LOSS_UPDATE=1` writes from what's lost now.
    #[test]
    #[ignore = "a report on the bench's documents, run by hand"]
    fn text_loss() {
        let bench = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../bench");
        let manifest = std::fs::read_to_string(bench.join("documents.toml")).unwrap();
        let mut all_lost = std::collections::BTreeSet::new();
        let mut dir = String::new();
        for line in manifest.lines() {
            let value = line.split('"').nth(1).unwrap_or("");
            if line.starts_with("dir =") {
                dir = value.to_string();
            } else if line.starts_with("main =") {
                let folder = bench.join("documents").join(&dir);
                let bytes = std::fs::read(folder.join(value)).unwrap();
                let inlined = inputs::inlined(&String::from_utf8_lossy(&bytes), &folder);
                let (doc, mut warnings) = read(&inlined.source);
                warnings.extend(inlined.warnings());
                let source = &inlined.source;
                let lost = lost_words(source, &debug_strings(&format!("{doc:?}")));
                let warned: usize = warnings.iter().map(|warning| warning.count).sum();
                println!("{dir}: {} lost, {warned} warned", lost.len());
                for word in lost.iter().take(10) {
                    let start = source.floor_char_boundary(word.at.saturating_sub(30));
                    let end = source.ceil_char_boundary((word.at + 30).min(source.len()));
                    println!("  {}: {:?}", word.text, &source[start..end]);
                }
                all_lost.extend(lost.iter().map(|word| format!("{dir} {}", word.text)));
            }
        }
        let path = baseline_path();
        if std::env::var_os("TEXT_LOSS_UPDATE").is_some() {
            let lines: String = all_lost.iter().map(|line| format!("{line}\n")).collect();
            std::fs::write(&path, lines).unwrap();
            println!("Wrote {}", path.display());
            return;
        }
        let baseline = std::fs::read_to_string(&path).unwrap_or_default();
        let baseline: std::collections::BTreeSet<String> =
            baseline.lines().map(str::to_string).collect();
        let found: Vec<&String> = baseline.difference(&all_lost).collect();
        if !found.is_empty() {
            println!("Read now, the baseline should lose them (TEXT_LOSS_UPDATE=1): {found:?}");
        }
        let new: Vec<&String> = all_lost.difference(&baseline).collect();
        assert!(
            new.is_empty(),
            "lost, and not in {}: {new:?}",
            path.display()
        );
    }
}
