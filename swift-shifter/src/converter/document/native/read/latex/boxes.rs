//! `tcolorbox`'s boxes (#175): a `tcolorbox` environment, and those
//! `\newtcolorbox` defines, show their text and their title, as a quote, as
//! no writer draws boxes. Only `title` and `attach title to upper` among the
//! options are read; the rest are colors, frames and sizes.

use super::listings;

/// A box `\newtcolorbox` defines: as its environment's `\begin` is given
/// arguments, its options, as written, with them put in.
#[derive(Clone)]
pub(super) struct Definition {
    /// How many arguments it takes.
    pub(super) parameters: usize,
    /// What its first argument is where it's not given, if it's optional.
    pub(super) default: Option<String>,
    /// TeX as written, with `#1` and so on where its arguments go.
    pub(super) options: String,
}

/// What a box's options say of its title.
#[derive(Debug, PartialEq)]
pub(super) struct Title {
    /// TeX as written.
    pub(super) tex: String,
    /// Set at the start of the box's text rather than above it, and what's
    /// set between them, TeX as written: `attach title to upper`'s value.
    pub(super) attached: Option<String>,
}

/// The title `options`, a box's, give it, if any: the last `title`, unless
/// `notitle` follows it.
pub(super) fn title(options: &str) -> Option<Title> {
    let mut title = None;
    let mut attached = None;
    for (key, value) in listings::options(options) {
        let key = key.split_whitespace().collect::<Vec<_>>().join(" ");
        match key.as_str() {
            "title" => title = value,
            "notitle" => title = None,
            "attach title to upper" => attached = Some(value.unwrap_or_default()),
            "detach title" => attached = None,
            _ => {}
        }
    }
    title.map(|tex| Title { tex, attached })
}

/// `options`, a definition's, with `#1` to `#9` each its argument, and
/// `##` a `#`, as TeX puts a macro's arguments in. `None` if that's over
/// `limit` bytes.
pub(super) fn substituted(options: &str, args: &[String], limit: usize) -> Option<String> {
    let mut out = String::with_capacity(options.len().min(limit));
    let mut chars = options.chars().peekable();
    while let Some(c) = chars.next() {
        let mut buf = [0u8; 4];
        let piece = if c != '#' {
            c.encode_utf8(&mut buf)
        } else {
            match chars.peek().copied() {
                Some('#') => {
                    chars.next();
                    "#"
                }
                Some(digit @ '1'..='9') => {
                    chars.next();
                    let index = digit as usize - '1' as usize;
                    args.get(index).map_or("", String::as_str)
                }
                _ => "#",
            }
        };
        if out.len().saturating_add(piece.len()) > limit {
            return None;
        }
        out.push_str(piece);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::super::read;
    use super::*;
    use crate::converter::document::native::ast::{Block, Inline};

    fn text(s: &str) -> Inline {
        Inline::Text(s.into())
    }

    fn strong(s: &str) -> Inline {
        Inline::Strong(vec![text(s)])
    }

    fn para(inlines: &[Inline]) -> Block {
        Block::Paragraph(inlines.to_vec())
    }

    /// A box is a quote of its text, after its title: attached, as the
    /// book of #175's tips are, or a paragraph of its own. What's defined
    /// to take arguments puts them in its options.
    #[test]
    fn boxes_keep_their_titles() {
        let source = "\\newtcolorbox{tip}{frame empty, colback=white!90!blue,
%title=Old,
attach title to upper, fonttitle=\\bfseries, title={Tip:\\,}}
\\newtcolorbox{note}[1]{title=#1}
\\newtcolorbox{mybox}[2][Default]{title={#1: #2}}
\\begin{tip}

Body one.
\\end{tip}
\\begin{note}{Heads up}Body two.\\end{note}
\\begin{mybox}{Second}Three.\\end{mybox}
\\begin{mybox}[Given]{Second}Four.\\end{mybox}
\\begin{tcolorbox}[title=Plain]Five.\\end{tcolorbox}
\\begin{tcolorbox}Six.\\end{tcolorbox}
\\tcbset{colback=red}\\tcbuselibrary{skins}";
        let quote = |blocks: &[Block]| Block::Quote(blocks.to_vec());
        let (doc, warnings) = read(source);
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(
            doc.blocks,
            [
                quote(&[para(&[strong("Tip:"), text(" Body one.")])]),
                quote(&[para(&[strong("Heads up")]), para(&[text("Body two.")])]),
                quote(&[para(&[strong("Default: Second")]), para(&[text("Three.")])]),
                quote(&[para(&[strong("Given: Second")]), para(&[text("Four.")])]),
                quote(&[para(&[strong("Plain")]), para(&[text("Five.")])]),
                quote(&[para(&[text("Six.")])]),
            ]
        );
    }

    #[test]
    fn titles_are_the_last_given() {
        let title = |options: &str| super::title(options);
        assert_eq!(title("colback=white, frame empty"), None);
        assert_eq!(
            title(
                "frame empty,\n%title=Old,\ncoltitle=blue,\nattach title to upper,\nfonttitle=\\bfseries,\ntitle={Tip:\\,}\n"
            ),
            Some(Title {
                tex: "Tip:\\,".to_string(),
                attached: Some(String::new()),
            })
        );
        assert_eq!(
            title("title=Box, title={Other, too}, attach title to upper={\\ ---\\ }"),
            Some(Title {
                tex: "Other, too".to_string(),
                attached: Some("\\ ---\\ ".to_string()),
            })
        );
        assert_eq!(title("title=Box, notitle"), None);
        assert_eq!(
            title("attach  title\n to upper, detach title, title=T"),
            Some(Title {
                tex: "T".to_string(),
                attached: None,
            })
        );
    }

    #[test]
    fn arguments_are_put_in_the_options() {
        let args = ["First".to_string(), "Second".to_string()];
        assert_eq!(
            substituted("title=#2, #1, ##3, #9, #", &args, 64),
            Some("title=Second, First, #3, , #".to_string())
        );
        assert_eq!(substituted("title=#2, #1", &args, 10), None);
    }

    #[test]
    fn recursive_box_titles_terminate_within_bounds() {
        let open = "{".repeat(500);
        let close = "}".repeat(500);
        let deep = format!(
            "\\newtcolorbox{{a}}{{title={{{open}\\begin{{a}}\\end{{a}}{close}}}}}\\begin{{a}}\\end{{a}}"
        );
        let (_, warnings) = read(&deep);
        assert!(
            warnings.iter().any(|w| w.one.contains("unexpanded")),
            "{warnings:?}"
        );

        let branching =
            "\\newtcolorbox{a}{title={\\begin{a}\\end{a}\\begin{a}\\end{a}}}\\begin{a}\\end{a}";
        let (_, warnings) = read(branching);
        assert!(
            warnings
                .iter()
                .any(|w| w.one.contains("unexpanded") || w.one.contains("nested too deeply")),
            "{warnings:?}"
        );
    }
}
