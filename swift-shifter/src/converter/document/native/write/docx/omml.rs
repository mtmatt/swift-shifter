//! MathML, as pulldown-latex writes it for the HTML writer (see
//! `html::math`), → Office Math (OMML), the equations Word edits as its
//! own. What pulldown-latex writes maps onto OMML's structures: scripts,
//! fractions, radicals, accents, bars and braces, limits, large operators
//! with their operand, functions with their argument, `\left…\right`
//! delimiters, and tables (an equation array for `aligned` and its kin, a
//! matrix for the rest). Anything else gives `None`, for the caller to show
//! the TeX instead.
//!
//! The MathML is read with html5ever, as a browser reads it: pulldown-latex
//! writes `&nbsp;` and, for `\Big(`, attributes with no space between them,
//! which an XML parser rejects.

use std::cell::Cell;

use scraper::{ElementRef, Html};
use unicode_math_class::MathClass;

use super::{escape_attr, escape_text};

/// The `<m:oMath>` for `mathml`, a `<math>` element; `display` for math set
/// on its own line, whose large operators take limits above and below.
pub(super) fn from_mathml(mathml: &str, display: bool) -> Option<String> {
    let html = Html::parse_fragment(mathml);
    let math = html
        .root_element()
        .descendants()
        .filter_map(ElementRef::wrap)
        .find(|el| name(el) == "math")?;
    let mut out = String::from("<m:oMath>");
    let converter = Converter {
        display,
        depth: Cell::new(0),
    };
    converter.children(math, &mut out)?;
    out.push_str("</m:oMath>");
    Some(out)
}

/// How deep elements may nest, past which a formula is shown as TeX: the
/// converter's recursion then fits a 2 MiB stack. pulldown-latex sets no
/// such bound, and TeX this deep is never written by hand.
const MAX_DEPTH: usize = 100;

/// Large operators, which become `m:nary` with the rest of their row as
/// their operand.
const LARGE_OPERATORS: &str = "∑∏∐⋀⋁⋂⋃⨀⨁⨂⨄⨆∫∬∭∮∯∰∱∲∳⨌";

/// How a math run is set.
#[derive(Clone, Copy)]
enum Style {
    /// Word's default: letters italic, the rest upright.
    Math,
    Upright,
    Bold,
    Italic,
    BoldItalic,
    /// Text, not math: `\text{…}`.
    Text,
}

struct Converter {
    display: bool,
    /// How deep inside elements the converter is.
    depth: Cell<usize>,
}

impl Converter {
    /// `convert`, one level deeper, or `None` past [`MAX_DEPTH`].
    fn deeper(&self, convert: impl FnOnce() -> Option<()>) -> Option<()> {
        if self.depth.get() >= MAX_DEPTH {
            return None;
        }
        self.depth.set(self.depth.get() + 1);
        let converted = convert();
        self.depth.set(self.depth.get() - 1);
        converted
    }

    fn children(&self, el: ElementRef, out: &mut String) -> Option<()> {
        self.row(&kids(el), out)
    }

    /// A row of elements, some of which take those after them: a function
    /// (followed by U+2061, function application) its argument, and a
    /// large operator what follows it up to a relation or punctuation
    /// (`\sum_i a_i = S` sums `a_i`), as far as TeX sets it as the
    /// operand.
    fn row(&self, row: &[ElementRef], out: &mut String) -> Option<()> {
        let mut i = 0;
        while let Some(&el) = row.get(i) {
            i += 1;
            if row
                .get(i)
                .is_some_and(|next| is_function_application(*next))
            {
                // Spaces after it are spacing; the argument follows them.
                let mut arg = i + 1;
                while row.get(arg).is_some_and(|el| name(el) == "mspace") {
                    arg += 1;
                }
                if let Some(&argument) = row.get(arg) {
                    out.push_str("<m:func><m:fName>");
                    self.node(el, out)?;
                    out.push_str("</m:fName><m:e>");
                    self.node(argument, out)?;
                    out.push_str("</m:e></m:func>");
                    i = arg + 1;
                    continue;
                }
            }
            if let Some(op) = large_operator(el) {
                let end = row[i..]
                    .iter()
                    .position(|el| ends_operand(*el))
                    .map_or(row.len(), |at| i + at);
                if end > i {
                    self.nary(el, op, &row[i..end], out)?;
                    i = end;
                    continue;
                }
            }
            self.node(el, out)?;
        }
        Some(())
    }

    fn node(&self, el: ElementRef, out: &mut String) -> Option<()> {
        self.deeper(|| self.element(el, out))
    }

    fn element(&self, el: ElementRef, out: &mut String) -> Option<()> {
        match name(&el) {
            "math" | "mstyle" | "mpadded" => self.children(el, out),
            // The TeX annotation pulldown-latex adds isn't shown.
            "semantics" => match kids(el).first() {
                Some(&shown) => self.node(shown, out),
                None => Some(()),
            },
            "annotation" | "annotation-xml" => Some(()),
            "mrow" => self.mrow(el, out),
            "mi" => {
                run(out, &text(el), identifier_style(el));
                Some(())
            }
            "mn" | "mo" => {
                run(out, &visible(&text(el)), Style::Math);
                Some(())
            }
            "mtext" | "ms" => {
                run(out, &text(el), Style::Text);
                Some(())
            }
            "mspace" => {
                run(
                    out,
                    space(el.value().attr("width").unwrap_or("0")),
                    Style::Math,
                );
                Some(())
            }
            "msub" => self.structure("sSub", "", &["e", "sub"], &kids(el), out),
            "msup" => self.structure("sSup", "", &["e", "sup"], &kids(el), out),
            "msubsup" => self.structure("sSubSup", "", &["e", "sub", "sup"], &kids(el), out),
            "munder" | "mover" | "munderover" => self.limits(el, out),
            "mfrac" => {
                let bar = if el.value().attr("linethickness").and_then(length) == Some(0.0) {
                    "<m:fPr><m:type m:val=\"noBar\"/></m:fPr>"
                } else {
                    ""
                };
                self.structure("f", bar, &["num", "den"], &kids(el), out)
            }
            "msqrt" => {
                out.push_str("<m:rad><m:radPr><m:degHide m:val=\"1\"/></m:radPr><m:deg/><m:e>");
                self.children(el, out)?;
                out.push_str("</m:e></m:rad>");
                Some(())
            }
            "mroot" => match kids(el).as_slice() {
                &[base, index] => self.structure("rad", "", &["deg", "e"], &[index, base], out),
                _ => None,
            },
            "mtable" => self.table(el, out),
            "mphantom" => {
                out.push_str("<m:phant><m:phantPr><m:show m:val=\"0\"/></m:phantPr><m:e>");
                self.children(el, out)?;
                out.push_str("</m:e></m:phant>");
                Some(())
            }
            _ => None,
        }
    }

    /// `<m:{tag}>` with its `properties`, then each of `parts` in the child
    /// of the name `names` gives it.
    fn structure(
        &self,
        tag: &str,
        properties: &str,
        names: &[&str],
        parts: &[ElementRef],
        out: &mut String,
    ) -> Option<()> {
        if parts.len() != names.len() {
            return None;
        }
        out.push_str(&format!("<m:{tag}>{properties}"));
        for (name, part) in names.iter().zip(parts) {
            out.push_str(&format!("<m:{name}>"));
            self.node(*part, out)?;
            out.push_str(&format!("</m:{name}>"));
        }
        out.push_str(&format!("</m:{tag}>"));
        Some(())
    }

    /// A row, or, where it opens with a stretchy fence (`\left(`), a
    /// delimiter around the rest, closed by the fence it ends with, if any
    /// (`\right.` writes none).
    fn mrow(&self, el: ElementRef, out: &mut String) -> Option<()> {
        let row = kids(el);
        let [open, rest @ ..] = row.as_slice() else {
            return Some(());
        };
        if !is_fence(*open) {
            return self.row(&row, out);
        }
        let (inner, close) = match rest {
            [inner @ .., close] if is_fence(*close) => (inner, text(*close)),
            _ => (rest, String::new()),
        };
        out.push_str(&format!(
            "<m:d><m:dPr><m:begChr m:val=\"{}\"/><m:endChr m:val=\"{}\"/></m:dPr><m:e>",
            escape_attr(&text(*open)),
            escape_attr(&close)
        ));
        self.row(inner, out)?;
        out.push_str("</m:e></m:d>");
        Some(())
    }

    /// A large operator with its limits, if any, and `operand`.
    fn nary(
        &self,
        el: ElementRef,
        op: char,
        operand: &[ElementRef],
        out: &mut String,
    ) -> Option<()> {
        self.deeper(|| self.operator(el, op, operand, out))
    }

    fn operator(
        &self,
        el: ElementRef,
        op: char,
        operand: &[ElementRef],
        out: &mut String,
    ) -> Option<()> {
        let parts = kids(el);
        let (sub, sup) = match (name(&el), parts.as_slice()) {
            ("mo", _) => (None, None),
            ("msub" | "munder", &[_, sub]) => (Some(sub), None),
            ("msup" | "mover", &[_, sup]) => (None, Some(sup)),
            ("msubsup" | "munderover", &[_, sub, sup]) => (Some(sub), Some(sup)),
            _ => return None,
        };
        // Limits above and below in display math, where TeX sets them so
        // (pulldown-latex writes `munder` and the like for those); beside
        // the operator otherwise.
        let above_below = self.display && matches!(name(&el), "munder" | "mover" | "munderover");
        out.push_str(&format!(
            "<m:nary><m:naryPr><m:chr m:val=\"{}\"/><m:limLoc m:val=\"{}\"/>",
            escape_attr(&op.to_string()),
            if above_below { "undOvr" } else { "subSup" }
        ));
        if sub.is_none() {
            out.push_str("<m:subHide m:val=\"1\"/>");
        }
        if sup.is_none() {
            out.push_str("<m:supHide m:val=\"1\"/>");
        }
        out.push_str("</m:naryPr><m:sub>");
        if let Some(sub) = sub {
            self.node(sub, out)?;
        }
        out.push_str("</m:sub><m:sup>");
        if let Some(sup) = sup {
            self.node(sup, out)?;
        }
        out.push_str("</m:sup><m:e>");
        self.row(operand, out)?;
        out.push_str("</m:e></m:nary>");
        Some(())
    }

    /// Something over or under a base: an accent, a bar, a brace, or a
    /// limit (`\lim_{x \to 0}`, `\overset`).
    fn limits(&self, el: ElementRef, out: &mut String) -> Option<()> {
        let parts = kids(el);
        let wrap = |out: &mut String, open: &str, base: ElementRef, close: &str| {
            out.push_str(open);
            self.node(base, out)?;
            out.push_str(close);
            Some(())
        };
        match (name(&el), parts.as_slice()) {
            ("mover", &[base, over]) => match single_char(over) {
                // `\overline` over more than one character; `\bar` is an
                // accent.
                Some('‾' | '¯' | '\u{304}' | '\u{305}') if text(base).chars().count() > 1 => {
                    wrap(
                        out,
                        "<m:bar><m:barPr><m:pos m:val=\"top\"/></m:barPr><m:e>",
                        base,
                        "</m:e></m:bar>",
                    )
                }
                Some(c) if let Some(accent) = accent(c) => wrap(
                    out,
                    &format!("<m:acc><m:accPr><m:chr m:val=\"{accent}\"/></m:accPr><m:e>"),
                    base,
                    "</m:e></m:acc>",
                ),
                Some(brace @ ('⏞' | '⏜' | '⎴')) => wrap(
                    out,
                    &format!(
                        "<m:groupChr><m:groupChrPr><m:chr m:val=\"{brace}\"/><m:pos m:val=\"top\"/>\
                         <m:vertJc m:val=\"bot\"/></m:groupChrPr><m:e>"
                    ),
                    base,
                    "</m:e></m:groupChr>",
                ),
                _ => self.structure("limUpp", "", &["e", "lim"], &[base, over], out),
            },
            ("munder", &[base, under]) => match single_char(under) {
                Some('_' | '‾' | '¯' | '\u{332}') => wrap(
                    out,
                    "<m:bar><m:barPr><m:pos m:val=\"bot\"/></m:barPr><m:e>",
                    base,
                    "</m:e></m:bar>",
                ),
                Some(brace @ ('⏟' | '⏝' | '⎵')) => wrap(
                    out,
                    &format!(
                        "<m:groupChr><m:groupChrPr><m:chr m:val=\"{brace}\"/><m:pos m:val=\"bot\"/>\
                         <m:vertJc m:val=\"top\"/></m:groupChrPr><m:e>"
                    ),
                    base,
                    "</m:e></m:groupChr>",
                ),
                _ => self.structure("limLow", "", &["e", "lim"], &[base, under], out),
            },
            ("munderover", &[base, under, over]) => {
                out.push_str("<m:limUpp><m:e>");
                self.structure("limLow", "", &["e", "lim"], &[base, under], out)?;
                out.push_str("</m:e><m:lim>");
                self.node(over, out)?;
                out.push_str("</m:lim></m:limUpp>");
                Some(())
            }
            _ => None,
        }
    }

    /// An equation array for `aligned` and the environments like it, whose
    /// cells `&` separates, as Word aligns them; a matrix for the rest,
    /// its columns aligned as pulldown-latex's classes say.
    fn table(&self, el: ElementRef, out: &mut String) -> Option<()> {
        let mut rows: Vec<Vec<ElementRef>> = kids(el)
            .into_iter()
            .filter(|row| name(row) == "mtr")
            .map(|row| {
                kids(row)
                    .into_iter()
                    // Rules between columns and room for equation numbers
                    // are cells of their own.
                    .filter(|cell| {
                        name(cell) == "mtd"
                            && !has_class(*cell, "menv-border-only")
                            && !has_class(*cell, "menv-nonumber")
                    })
                    .collect()
            })
            .collect();
        // A trailing `\\` leaves an empty row, which LaTeX ignores.
        while rows
            .last()
            .is_some_and(|row| row.iter().all(|cell| is_empty(*cell)))
        {
            rows.pop();
        }
        match rows.as_slice() {
            [] => return Some(()),
            [row] if row.len() == 1 => return self.children(row[0], out),
            _ => {}
        }
        if has_class(el, "menv-alignlike") {
            out.push_str("<m:eqArr>");
            for row in &rows {
                out.push_str("<m:e>");
                for (i, cell) in row.iter().enumerate() {
                    if i > 0 {
                        out.push_str("<m:r><m:t>&amp;</m:t></m:r>");
                    }
                    self.children(*cell, out)?;
                }
                out.push_str("</m:e>");
            }
            out.push_str("</m:eqArr>");
            return Some(());
        }
        let columns = rows.iter().map(Vec::len).max().unwrap_or(0);
        let default = if has_class(el, "menv-cells-left") {
            "left"
        } else if has_class(el, "menv-cells-right") {
            "right"
        } else {
            "center"
        };
        out.push_str("<m:m><m:mPr><m:mcs>");
        for column in 0..columns {
            let align = match rows[0].get(column) {
                Some(cell) if has_class(*cell, "cell-left") => "left",
                Some(cell) if has_class(*cell, "cell-right") => "right",
                _ => default,
            };
            out.push_str(&format!(
                "<m:mc><m:mcPr><m:count m:val=\"1\"/><m:mcJc m:val=\"{align}\"/></m:mcPr></m:mc>"
            ));
        }
        out.push_str("</m:mcs></m:mPr>");
        for row in &rows {
            out.push_str("<m:mr>");
            for column in 0..columns {
                out.push_str("<m:e>");
                if let Some(cell) = row.get(column) {
                    self.children(*cell, out)?;
                }
                out.push_str("</m:e>");
            }
            out.push_str("</m:mr>");
        }
        out.push_str("</m:m>");
        Some(())
    }
}

fn name<'a>(el: &ElementRef<'a>) -> &'a str {
    el.value().name()
}

fn kids(el: ElementRef) -> Vec<ElementRef> {
    el.children().filter_map(ElementRef::wrap).collect()
}

fn text(el: ElementRef) -> String {
    el.text().collect()
}

fn has_class(el: ElementRef, class: &str) -> bool {
    el.value().classes().any(|c| c == class)
}

fn is_empty(el: ElementRef) -> bool {
    kids(el).is_empty() && text(el).trim().is_empty()
}

/// `text` without the invisible operators (function application,
/// invisible times, separator and plus), which Word doesn't need.
fn visible(text: &str) -> String {
    text.chars()
        .filter(|c| !('\u{2061}'..='\u{2064}').contains(c))
        .collect()
}

fn is_function_application(el: ElementRef) -> bool {
    name(&el) == "mo" && text(el) == "\u{2061}"
}

/// A `\left` or `\right` fence: stretchy, at no size of its own (`\Big(`
/// has one, and isn't a pair's).
fn is_fence(el: ElementRef) -> bool {
    name(&el) == "mo"
        && el.value().attr("stretchy") == Some("true")
        && el.value().attr("minsize").is_none()
}

/// A relation or punctuation, which ends a large operator's operand.
fn ends_operand(el: ElementRef) -> bool {
    name(&el) == "mo"
        && single_char(el).is_some_and(|c| {
            matches!(
                unicode_math_class::class(c),
                Some(MathClass::Relation | MathClass::Punctuation)
            )
        })
}

/// The large operator `el` is, with its limits or alone.
fn large_operator(el: ElementRef) -> Option<char> {
    let base = match name(&el) {
        "mo" => el,
        "msub" | "msup" | "msubsup" | "munder" | "mover" | "munderover" => *kids(el).first()?,
        _ => return None,
    };
    if name(&base) != "mo" {
        return None;
    }
    single_char(base).filter(|c| LARGE_OPERATORS.contains(*c))
}

/// The one character a token element (`mi`, `mo`) shows.
fn single_char(el: ElementRef) -> Option<char> {
    if !matches!(name(&el), "mi" | "mo") {
        return None;
    }
    let text = visible(&text(el));
    let mut chars = text.chars();
    let c = chars.next()?;
    chars.next().is_none().then_some(c)
}

/// The combining character Word's accent `m:chr` takes for the accent
/// pulldown-latex writes as `c`.
fn accent(c: char) -> Option<char> {
    Some(match c {
        '^' | 'ˆ' | '\u{302}' => '\u{302}',
        '~' | '˜' | '\u{303}' => '\u{303}',
        '‾' | '¯' | '\u{304}' | '\u{305}' => '\u{305}',
        '˙' | '\u{307}' => '\u{307}',
        '¨' | '\u{308}' => '\u{308}',
        '\u{20DB}' => '\u{20DB}',
        'ˇ' | '\u{30C}' => '\u{30C}',
        '˘' | '\u{306}' => '\u{306}',
        '´' | '\u{301}' => '\u{301}',
        '`' | '\u{300}' => '\u{300}',
        '˚' | '\u{30A}' => '\u{30A}',
        '→' | '\u{20D7}' => '\u{20D7}',
        '←' | '\u{20D6}' => '\u{20D6}',
        '↔' | '\u{20E1}' => '\u{20E1}',
        _ => return None,
    })
}

/// How an identifier is set: as its `mathvariant` says, or upright where
/// it's a word (`sin`, `lim`), as MathML sets those.
fn identifier_style(el: ElementRef) -> Style {
    match el.value().attr("mathvariant") {
        Some("normal") => Style::Upright,
        Some("bold") => Style::Bold,
        Some("italic") => Style::Italic,
        Some("bold-italic") => Style::BoldItalic,
        _ if text(el).chars().count() > 1 => Style::Upright,
        _ => Style::Math,
    }
}

/// The number a length like `0.1667em` or `0` starts with.
fn length(value: &str) -> Option<f64> {
    let value = value.trim();
    let end = value
        .find(|c: char| !(c.is_ascii_digit() || c == '.' || c == '-'))
        .unwrap_or(value.len());
    value[..end].parse().ok()
}

/// The space characters closest to the width of an `mspace`, which Word
/// keeps as typed: `\,` is a thin space, `\quad` an em space.
fn space(width: &str) -> &'static str {
    let Some(number) = length(width) else {
        return "";
    };
    let unit = width
        .trim()
        .trim_start_matches(|c: char| c.is_ascii_digit() || c == '.' || c == '-');
    let em = number
        * match unit {
            "ex" => 0.43,
            "pt" => 0.1,
            "px" => 1.0 / 16.0,
            "mm" => 0.28,
            "cm" => 2.8,
            "in" => 7.2,
            "mu" => 1.0 / 18.0,
            _ => 1.0,
        };
    match em {
        em if em < 0.1 => "",
        em if em < 0.2 => "\u{2009}",
        em if em < 0.25 => "\u{205F}",
        em if em < 0.4 => "\u{2004}",
        em if em < 0.75 => "\u{2002}",
        em if em < 1.5 => "\u{2003}",
        _ => "\u{2003}\u{2003}",
    }
}

fn run(out: &mut String, text: &str, style: Style) {
    if text.is_empty() {
        return;
    }
    out.push_str("<m:r>");
    out.push_str(match style {
        Style::Math => "",
        Style::Upright => "<m:rPr><m:sty m:val=\"p\"/></m:rPr>",
        Style::Bold => "<m:rPr><m:sty m:val=\"b\"/></m:rPr>",
        Style::Italic => "<m:rPr><m:sty m:val=\"i\"/></m:rPr>",
        Style::BoldItalic => "<m:rPr><m:sty m:val=\"bi\"/></m:rPr>",
        Style::Text => "<m:rPr><m:nor/></m:rPr>",
    });
    out.push_str("<m:t xml:space=\"preserve\">");
    out.push_str(&escape_text(text));
    out.push_str("</m:t></m:r>");
}

#[cfg(test)]
mod tests {
    use super::*;
    use pulldown_latex::config::DisplayMode;

    /// The OMML for TeX `tex`, without the `xml:space` noise, checked to be
    /// well-formed.
    fn convert(tex: &str, display: bool) -> Option<String> {
        let mathml = super::super::mathml(tex, DisplayMode::Block);
        let omml = from_mathml(&mathml, display)?;
        let wrapped = format!(
            "<w xmlns:m=\"http://schemas.openxmlformats.org/officeDocument/2006/math\">{omml}</w>"
        );
        roxmltree::Document::parse(&wrapped).unwrap_or_else(|e| panic!("{tex}: {e}\n{omml}"));
        Some(omml.replace(" xml:space=\"preserve\"", ""))
    }

    fn display(tex: &str) -> String {
        convert(tex, true).unwrap_or_else(|| panic!("{tex} wasn't converted"))
    }

    #[test]
    fn scripts_fractions_and_radicals() {
        let cases = [
            (
                "x_i^2",
                "<m:sSubSup><m:e><m:r><m:t>x</m:t></m:r></m:e><m:sub><m:r><m:t>i</m:t></m:r></m:sub>\
                 <m:sup><m:r><m:t>2</m:t></m:r></m:sup></m:sSubSup>",
            ),
            (
                "\\frac{a}{b}",
                "<m:f><m:num><m:r><m:t>a</m:t></m:r></m:num><m:den><m:r><m:t>b</m:t></m:r></m:den></m:f>",
            ),
            (
                "\\sqrt{x}",
                "<m:rad><m:radPr><m:degHide m:val=\"1\"/></m:radPr><m:deg/><m:e><m:r><m:t>x</m:t></m:r></m:e></m:rad>",
            ),
            (
                "\\sqrt[3]{x}",
                "<m:rad><m:deg><m:r><m:t>3</m:t></m:r></m:deg><m:e><m:r><m:t>x</m:t></m:r></m:e></m:rad>",
            ),
            // `\binom` is a fraction without a bar in parentheses.
            (
                "\\binom{n}{k}",
                "<m:d><m:dPr><m:begChr m:val=\"(\"/><m:endChr m:val=\")\"/></m:dPr><m:e>\
                 <m:f><m:fPr><m:type m:val=\"noBar\"/></m:fPr>",
            ),
        ];
        for (tex, expected) in cases {
            let omml = display(tex);
            assert!(omml.contains(expected), "{tex}:\n{omml}");
        }
    }

    #[test]
    fn large_operators_take_their_operand_up_to_a_relation() {
        let omml = display("\\sum_{i=1}^n i^2 = S");
        assert!(
            omml.starts_with(
                "<m:oMath><m:nary><m:naryPr><m:chr m:val=\"∑\"/><m:limLoc m:val=\"undOvr\"/></m:naryPr>"
            ),
            "{omml}"
        );
        // The operand is `i^2`; `= S` follows the sum.
        assert!(
            omml.contains("<m:e><m:sSup><m:e><m:r><m:t>i</m:t></m:r></m:e>")
                && omml.contains("</m:nary><m:r><m:t>=</m:t></m:r><m:r><m:t>S</m:t></m:r>"),
            "{omml}"
        );
        // In text, limits go beside the operator; an integral's always do.
        let inline = convert("\\sum_{i} x", false).unwrap();
        assert!(
            inline.contains("<m:limLoc m:val=\"subSup\"/><m:supHide m:val=\"1\"/>"),
            "{inline}"
        );
        assert!(display("\\int_0^1 f").contains("<m:limLoc m:val=\"subSup\"/>"));
        // An operator with nothing after it is its character with scripts.
        let alone = display("x = \\sum_i");
        assert!(
            !alone.contains("m:nary") && alone.contains("<m:limLow>"),
            "{alone}"
        );
    }

    #[test]
    fn functions_take_their_argument() {
        let omml = display("\\sin x + \\lim_{n \\to \\infty} a_n");
        assert!(
            omml.contains(
                "<m:func><m:fName><m:r><m:rPr><m:sty m:val=\"p\"/></m:rPr><m:t>sin</m:t></m:r></m:fName>\
                 <m:e><m:r><m:t>x</m:t></m:r></m:e></m:func>"
            ),
            "{omml}"
        );
        assert!(
            omml.contains(
                "<m:func><m:fName><m:limLow><m:e><m:r><m:rPr><m:sty m:val=\"p\"/></m:rPr><m:t>lim</m:t></m:r></m:e>"
            ),
            "{omml}"
        );
        // The function application character itself isn't shown.
        assert!(!omml.contains('\u{2061}'), "{omml}");
    }

    #[test]
    fn accents_bars_and_braces() {
        let omml =
            display("\\hat{x} \\vec{v} \\bar{y} \\overline{ab} \\underline{c} \\overbrace{a}^{n}");
        for expected in [
            "<m:acc><m:accPr><m:chr m:val=\"\u{302}\"/></m:accPr><m:e>",
            "<m:acc><m:accPr><m:chr m:val=\"\u{20D7}\"/></m:accPr><m:e>",
            "<m:acc><m:accPr><m:chr m:val=\"\u{305}\"/></m:accPr><m:e><m:r><m:t>y</m:t>",
            "<m:bar><m:barPr><m:pos m:val=\"top\"/></m:barPr><m:e><m:r><m:t>a</m:t></m:r><m:r><m:t>b</m:t>",
            "<m:bar><m:barPr><m:pos m:val=\"bot\"/></m:barPr>",
            "<m:limUpp><m:e><m:groupChr><m:groupChrPr><m:chr m:val=\"⏞\"/><m:pos m:val=\"top\"/>",
        ] {
            assert!(omml.contains(expected), "{expected}:\n{omml}");
        }
    }

    #[test]
    fn delimiters_and_tables() {
        let cases = display("\\begin{cases} a & x > 0 \\\\ b & \\text{else} \\end{cases}");
        assert!(
            cases.contains(
                "<m:d><m:dPr><m:begChr m:val=\"{\"/><m:endChr m:val=\"\"/></m:dPr><m:e><m:m>"
            ) && cases.contains("<m:mcJc m:val=\"left\"/>")
                && cases.contains("<m:r><m:rPr><m:nor/></m:rPr><m:t>else</m:t></m:r>"),
            "{cases}"
        );
        let aligned = display("\\begin{aligned} a &= b \\\\ c &= d \\\\ \\end{aligned}");
        assert_eq!(
            aligned,
            "<m:oMath><m:eqArr>\
             <m:e><m:r><m:t>a</m:t></m:r><m:r><m:t>&amp;</m:t></m:r><m:r><m:t>=</m:t></m:r><m:r><m:t>b</m:t></m:r></m:e>\
             <m:e><m:r><m:t>c</m:t></m:r><m:r><m:t>&amp;</m:t></m:r><m:r><m:t>=</m:t></m:r><m:r><m:t>d</m:t></m:r></m:e>\
             </m:eqArr></m:oMath>",
            "the empty row a trailing \\\\ leaves is dropped"
        );
        let array = display("\\begin{array}{c|r} 1 & 2 \\end{array}");
        assert!(
            array.contains("<m:mcJc m:val=\"center\"/></m:mcPr></m:mc><m:mc><m:mcPr><m:count m:val=\"1\"/><m:mcJc m:val=\"right\"/>")
                && array.matches("<m:e>").count() == 2,
            "the rule between the columns isn't a cell: {array}"
        );
    }

    #[test]
    fn spaces_and_styles() {
        let omml = display("a\\,b\\quad \\mathrm{d}x \\mathbf{v} \\text{if } x");
        for expected in [
            "<m:t>\u{2009}</m:t>",
            "<m:t>\u{2003}</m:t>",
            "<m:r><m:rPr><m:sty m:val=\"p\"/></m:rPr><m:t>d</m:t></m:r>",
            "<m:t>𝐯</m:t>",
            "<m:r><m:rPr><m:nor/></m:rPr><m:t>if\u{a0}</m:t></m:r>",
        ] {
            assert!(omml.contains(expected), "{expected:?}:\n{omml}");
        }
        // `\Big(` has attributes run together, which html5ever reads.
        assert!(display("\\Big( x \\Big)").contains("<m:t>(</m:t>"));
    }

    /// Regression: TeX nested deeper than anyone writes is shown as TeX,
    /// rather than overflowing the stack of the thread converting it.
    #[test]
    fn math_nested_too_deep_gives_none_within_a_small_stack() {
        let fine = format!("{}x{}", "\\frac{1}{".repeat(30), "}".repeat(30));
        let deep = format!("{}x{}", "\\frac{1}{".repeat(3000), "}".repeat(3000));
        let operators = format!("{}x", "\\sum_i ".repeat(3000));
        std::thread::Builder::new()
            .stack_size(2 << 20)
            .spawn(move || {
                assert!(convert(&fine, true).is_some());
                assert_eq!(convert(&deep, true), None);
                assert_eq!(convert(&operators, true), None);
            })
            .unwrap()
            .join()
            .unwrap();
    }

    #[test]
    fn what_has_no_office_math_form_gives_none() {
        let mathml = "<math><merror><mtext>x</mtext></merror></math>";
        assert_eq!(from_mathml(mathml, true), None);
        assert_eq!(from_mathml("<code>x</code>", true), None);
    }
}
