//! TeX math → typst math, via mitex and its vendored scope (`mitex/`).

/// Symbol names mitex 0.2.4 emits that typst has since renamed or removed
/// (checked against typst 0.15: each new name renders the same glyph).
const RENAMES: &[(&str, &str)] = &[
    ("angle.l", "chevron.l"),
    ("angle.r", "chevron.r"),
    ("arrow.l.dash", "arrow.l.dashed"),
    ("arrow.r.dash", "arrow.r.dashed"),
    ("ast.circle", "ast.o"),
    ("bracket.l.double", "bracket.l.stroked"),
    ("bracket.r.double", "bracket.r.stroked"),
    ("circle.nested", "compose.o"),
    ("dash.circle", "dash.o"),
    ("diff", "partial"),
    ("dot.circle", "dot.o"),
    ("dot.circle.big", "dot.o.big"),
    ("minus.circle", "minus.o"),
    ("ohm.inv", "Omega.inv"),
    ("planck.reduce", "planck"),
    ("plus.circle", "plus.o"),
    ("plus.circle.big", "plus.o.big"),
    ("sect", "inter"),
    ("sect.big", "inter.big"),
    ("sect.double", "inter.double"),
    ("sect.sq", "inter.sq"),
    ("times.circle", "times.o"),
    ("times.circle.big", "times.o.big"),
    // Deprecated in typst 0.15.
    ("gt.tri", "gt.closed"),
    ("gt.tri.eq", "gt.closed.eq"),
    ("gt.tri.eq.not", "gt.closed.eq.not"),
    ("gt.tri.not", "gt.closed.not"),
    ("join", "bowtie.big"),
    ("lt.tri", "lt.closed"),
    ("lt.tri.eq", "lt.closed.eq"),
    ("lt.tri.eq.not", "lt.closed.eq.not"),
    ("lt.tri.not", "lt.closed.not"),
    ("tack.r.double", "tack.rr"),
    ("tack.r.double.not", "tack.rr.not"),
];

/// Commands mitex 0.2.4 doesn't know. It converts with its built-in command
/// spec whatever spec it's given, so each is defined as a macro instead:
/// (command, its definition). Where typst needs a function mitex never
/// writes, the macro wraps its argument in one mitex knows, behind a
/// private-use marker that [`MARKED`] turns into the right call. A
/// definition may use the other macros: each is defined once mitex meets
/// it, wherever that is. upgreek's letters are defined apart (see
/// [`definition`]).
const MACROS: &[(&str, &str)] = &[
    (
        r"\mathscr",
        "\\newcommand{\\mathscr}[1]{\\mathcal{\u{E000}#1}}",
    ),
    // `mathrlap` and `mathllap` are in our scope (`mitex/`).
    (
        r"\mathrlap",
        "\\newcommand{\\mathrlap}[1]{\\mathclap{\u{E001}#1}}",
    ),
    (
        r"\mathllap",
        "\\newcommand{\\mathllap}[1]{\\mathclap{\u{E002}#1}}",
    ),
    // TeX's `\rlap` and the like hold text.
    (r"\rlap", r"\newcommand{\rlap}[1]{\mathrlap{\text{#1}}}"),
    (r"\llap", r"\newcommand{\llap}[1]{\mathllap{\text{#1}}}"),
    (r"\clap", r"\newcommand{\clap}[1]{\mathclap{\text{#1}}}"),
    // `sideset` is in our scope too; its scripts go on empty bases.
    (
        r"\sideset",
        "\\newcommand{\\sideset}[3]{\\mathclap{\u{E003}{}#1\u{E004}{}#2\u{E004}#3}}",
    ),
    // Symbols, as their characters, which typst sets as it sets its own.
    (r"\iddots", r"\newcommand{\iddots}{⋰}"),
    (r"\iiiint", r"\newcommand{\iiiint}{⨌}"),
    (r"\euro", r"\newcommand{\euro}{€}"),
    (r"\varspadesuit", r"\newcommand{\varspadesuit}{♤}"),
    (r"\varheartsuit", r"\newcommand{\varheartsuit}{♥}"),
    (r"\vardiamondsuit", r"\newcommand{\vardiamondsuit}{♦}"),
    (r"\varclubsuit", r"\newcommand{\varclubsuit}{♧}"),
    (r"\lmoustache", r"\newcommand{\lmoustache}{⎰}"),
    (r"\rmoustache", r"\newcommand{\rmoustache}{⎱}"),
    // Other names of symbols mitex knows.
    (r"\Bbbk", r"\newcommand{\Bbbk}{\mathbb{k}}"),
    (r"\hdots", r"\newcommand{\hdots}{\ldots}"),
    (r"\textbullet", r"\newcommand{\textbullet}{\bullet}"),
    (r"\textdollar", r"\newcommand{\textdollar}{\$}"),
    (r"\shortmid", r"\newcommand{\shortmid}{\mid}"),
    (r"\nshortmid", r"\newcommand{\nshortmid}{\nmid}"),
    (r"\shortparallel", r"\newcommand{\shortparallel}{\parallel}"),
    (
        r"\nshortparallel",
        r"\newcommand{\nshortparallel}{\nparallel}",
    ),
    (r"\nsubseteqq", r"\newcommand{\nsubseteqq}{\nsubseteq}"),
    (r"\nsupseteqq", r"\newcommand{\nsupseteqq}{\nsupseteq}"),
    (r"\ointop", r"\newcommand{\ointop}{\oint}"),
    (r"\idotsint", r"\newcommand{\idotsint}{\int\cdots\int}"),
    // Text and letters in the styles mitex has. Small capitals would be in
    // the math font, which has none.
    (r"\mbox", r"\newcommand{\mbox}[1]{\text{#1}}"),
    (r"\textsl", r"\newcommand{\textsl}[1]{\textit{#1}}"),
    (r"\textsc", r"\newcommand{\textsc}[1]{\text{#1}}"),
    (r"\mathbfit", r"\newcommand{\mathbfit}[1]{\boldsymbol{#1}}"),
    // amsmath's text between an alignment's rows, as a row of its own.
    (r"\intertext", r"\newcommand{\intertext}[1]{\text{#1}\\}"),
    (
        r"\shortintertext",
        r"\newcommand{\shortintertext}[1]{\text{#1}\\}",
    ),
    // Marks over and under, as the ones mitex has that come closest.
    (r"\widebar", r"\newcommand{\widebar}[1]{\overline{#1}}"),
    (r"\utilde", r"\newcommand{\utilde}[1]{\underset{\sim}{#1}}"),
    (r"\overparen", r"\newcommand{\overparen}[1]{\overgroup{#1}}"),
    (
        r"\underparen",
        r"\newcommand{\underparen}[1]{\undergroup{#1}}",
    ),
    (
        r"\underleftarrow",
        r"\newcommand{\underleftarrow}[1]{\underset{\leftarrow}{#1}}",
    ),
    (
        r"\underrightarrow",
        r"\newcommand{\underrightarrow}[1]{\underset{\rightarrow}{#1}}",
    ),
    (
        r"\underleftrightarrow",
        r"\newcommand{\underleftrightarrow}[1]{\underset{\leftrightarrow}{#1}}",
    ),
    (
        r"\overunderset",
        r"\newcommand{\overunderset}[3]{\overset{#1}{\underset{#2}{#3}}}",
    ),
    // cancel's arrow is left out: the value goes where it would point.
    (r"\cancelto", r"\newcommand{\cancelto}[2]{\cancel{#2}^{#1}}"),
    // The frame's colour is left out.
    (
        r"\fcolorbox",
        r"\newcommand{\fcolorbox}[3]{\colorbox{#2}{#3}}",
    ),
    // amsmath's limits marked with arrows and bars.
    (
        r"\varinjlim",
        r"\newcommand{\varinjlim}{\operatorname*{\underset{\longrightarrow}{lim}}}",
    ),
    (
        r"\varprojlim",
        r"\newcommand{\varprojlim}{\operatorname*{\underset{\longleftarrow}{lim}}}",
    ),
    (
        r"\varliminf",
        r"\newcommand{\varliminf}{\operatorname*{\underline{lim}}}",
    ),
    (
        r"\varlimsup",
        r"\newcommand{\varlimsup}{\operatorname*{\overline{lim}}}",
    ),
    // The physics package's delimiters, sized to what they hold.
    (
        r"\abs",
        r"\newcommand{\abs}[1]{\left\lvert #1 \right\rvert}",
    ),
    (
        r"\norm",
        r"\newcommand{\norm}[1]{\left\lVert #1 \right\rVert}",
    ),
    // Adjustments typst makes its own way, or needs no hint for: what they
    // hold is set as it is.
    (r"\smash", r"\newcommand{\smash}[1]{#1}"),
    (r"\shoveleft", r"\newcommand{\shoveleft}[1]{#1}"),
    (r"\shoveright", r"\newcommand{\shoveright}[1]{#1}"),
    (r"\leftroot", r"\newcommand{\leftroot}[1]{}"),
    (r"\uproot", r"\newcommand{\uproot}[1]{}"),
    (r"\hfill", r"\newcommand{\hfill}{}"),
    (r"\hfil", r"\newcommand{\hfil}{}"),
    (r"\strut", r"\newcommand{\strut}{}"),
    (r"\allowbreak", r"\newcommand{\allowbreak}{}"),
    (r"\displaylimits", r"\newcommand{\displaylimits}{}"),
];

/// The Greek letters upgreek has upright forms of: `\upalpha` is
/// `\mathrm{\alpha}`, and `\Upgamma` `\mathrm{\Gamma}`.
const GREEK: &str = "alpha beta gamma delta epsilon varepsilon zeta eta theta vartheta iota \
    kappa lambda mu nu xi pi varpi rho varrho sigma varsigma tau upsilon phi varphi chi psi omega";

/// The marked calls [`MACROS`] and [`known_environment`] leave in mitex's
/// output, and what they become.
const MARKED: &[(&str, &str)] = &[
    ("cal(\u{E000} ", "scr("),
    ("mathclap(\u{E001} ", "mathrlap("),
    ("mathclap(\u{E002} ", "mathllap("),
    // mitex escapes the commas in arguments (`\,`), so these are the only
    // ones between `sideset`'s.
    ("mathclap(\u{E003} ", "sideset("),
    ("\u{E004}", ","),
    ("aligned(\u{E005} ", "eqnarray("),
];

/// Escaped characters mitex writes as the names of symbols (`dollar`),
/// which typst shows as those names in text (`\text{\$5}`): (character,
/// the private-use character it's passed through mitex as). Each is written
/// as typst's escape (`\$`), which is right in math and text alike.
const ESCAPED: &[(char, char)] = &[('$', '\u{E006}'), ('&', '\u{E007}'), ('#', '\u{E008}')];

/// Typst math code for a TeX formula, to be evaluated with mitex's scope
/// (`eval(…, mode: "math", scope: mitex-scope)`).
pub fn tex_to_typst(tex: &str) -> Result<String, String> {
    let mut code = rename_symbols(&with_macros(tex)?);
    for (escaped, marker) in ESCAPED {
        code = code.replace(*marker, &format!("\\{escaped}"));
    }
    for (marked, call) in MARKED {
        code = code.replace(marked, call);
    }
    // A marker left over (the formula redefines `\mathclap`, say) would
    // show as a stray glyph, and the call it marks would be wrong.
    if code.contains(['\u{E000}', '\u{E001}', '\u{E002}', '\u{E003}', '\u{E005}']) {
        return Err("error: the formula redefines a command its conversion uses".into());
    }
    Ok(code)
}

/// `tex` with the [`ESCAPED`] characters (`\$`) as their private-use ones.
fn mark_escapes(tex: &str) -> String {
    let mut out = String::with_capacity(tex.len());
    let mut chars = tex.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        // `\\` is a command of its own, not the escape of what follows.
        match chars.next() {
            Some(next) => match ESCAPED.iter().find(|(escaped, _)| *escaped == next) {
                Some((_, marker)) => out.push(*marker),
                None => {
                    out.push('\\');
                    out.push(next);
                }
            },
            None => out.push('\\'),
        }
    }
    out
}

/// mitex's conversion of `tex`, defining each of the [`MACROS`] only once
/// mitex says it doesn't know the command, so a formula's own definition
/// (`\newcommand`, `\providecommand`) of it wins wherever mitex reads it.
/// Environments it doesn't know are renamed the same way (see
/// [`known_environment`]). The [`ESCAPED`] characters go through mitex as
/// private-use ones.
fn with_macros(tex: &str) -> Result<String, String> {
    // (command, definition), in the order mitex met them.
    let mut defined: Vec<(String, String)> = Vec::new();
    let mut renamed: Vec<String> = Vec::new();
    loop {
        let defines: String = defined.iter().map(|(_, define)| define.as_str()).collect();
        // Our definitions' escapes (`\textdollar`'s) are marked too.
        let source = mark_escapes(&format!("{defines}{}", rename_environments(tex, &renamed)));
        let err = match mitex::convert_math(&source, None) {
            Ok(converted) => return Ok(converted),
            Err(err) => err,
        };
        if let Some(command) = err.strip_prefix("error: unknown command: ")
            && !defined.iter().any(|(known, _)| known == command)
            && let Some(define) = definition(command)
        {
            defined.push((command.to_string(), define));
        } else if let Some(name) = err.strip_prefix("error: unknown environment: \\")
            && !renamed.iter().any(|known| known == name)
            && known_environment(name).is_some()
        {
            renamed.push(name.to_string());
        } else {
            return Err(err);
        }
    }
}

/// Our definition of a command mitex doesn't know, if we have one: one of
/// the [`MACROS`], or an upright Greek letter of upgreek's ([`GREEK`]).
fn definition(command: &str) -> Option<String> {
    if let Some((_, define)) = MACROS.iter().find(|(known, _)| *known == command) {
        return Some(define.to_string());
    }
    let letter = match command.strip_prefix(r"\up") {
        Some(letter) => letter.to_string(),
        // Capitals have no `var` forms.
        None => {
            let letter = command.strip_prefix(r"\Up")?;
            if letter.starts_with("var") {
                return None;
            }
            let mut chars = letter.chars();
            chars.next()?.to_ascii_uppercase().to_string() + chars.as_str()
        }
    };
    GREEK
        .split_whitespace()
        .any(|greek| greek.eq_ignore_ascii_case(&letter))
        .then(|| format!(r"\newcommand{{{command}}}{{\mathrm{{\{letter}}}}}"))
}

/// How an environment mitex 0.2.4 doesn't know is written as one it knows.
struct KnownAs<'a> {
    environment: &'a str,
    /// A private-use marker put at its start, where it needs a function of
    /// ours (see [`MARKED`]), or "".
    mark: &'static str,
    /// Whether it takes an optional argument after `\begin{…}`, which is
    /// dropped.
    option: bool,
}

impl<'a> KnownAs<'a> {
    fn plain(environment: &'a str) -> Self {
        KnownAs {
            environment,
            mark: "",
            option: false,
        }
    }
}

/// What an environment mitex 0.2.4 doesn't know is written as. Like the
/// [`MACROS`], it's renamed only once mitex says it doesn't know it, so a
/// formula's own `\newenvironment` wins (mitex can't define a starred one).
fn known_environment(name: &str) -> Option<KnownAs<'_>> {
    Some(match name {
        // amsmath's starred forms leave out the equation numbers, which we
        // never show. `multline`'s lines are centred, not set from left
        // to right.
        "gather*" | "multline" | "multline*" => KnownAs::plain("gather"),
        "alignat" | "alignat*" => KnownAs::plain("alignedat"),
        "flalign" | "flalign*" => KnownAs::plain("align"),
        // Its columns are set as `aligned`'s can't be, by our `eqnarray`.
        "eqnarray" | "eqnarray*" => KnownAs {
            mark: "\u{E005}",
            ..KnownAs::plain("aligned")
        },
        // mathtools' display-style cases.
        "dcases" => KnownAs::plain("cases"),
        // mathtools' matrices take their columns' alignment (`[r]`); they're
        // centred instead.
        "matrix*" | "pmatrix*" | "bmatrix*" | "Bmatrix*" | "vmatrix*" | "Vmatrix*" => KnownAs {
            option: true,
            ..KnownAs::plain(name.trim_end_matches('*'))
        },
        _ => return None,
    })
}

/// `tex` with the environments `renamed` written as the ones mitex knows
/// (see [`known_environment`]).
fn rename_environments(tex: &str, renamed: &[String]) -> String {
    let mut tex = tex.to_string();
    for name in renamed {
        let Some(known) = known_environment(name) else {
            continue;
        };
        let environment = known.environment;
        tex = tex.replace(
            &format!(r"\end{{{name}}}"),
            &format!(r"\end{{{environment}}}"),
        );
        let begin = format!(r"\begin{{{name}}}");
        let mut parts = tex.split(&begin);
        let mut out = parts.next().unwrap_or_default().to_string();
        for part in parts {
            out.push_str(&format!(r"\begin{{{environment}}}{}", known.mark));
            out.push_str(if known.option {
                without_option(part)
            } else {
                part
            });
        }
        tex = out;
    }
    tex
}

/// `tex` without the optional argument (`[r]`) it starts with, if it does.
fn without_option(tex: &str) -> &str {
    match tex
        .trim_start()
        .strip_prefix('[')
        .and_then(|rest| rest.split_once(']'))
    {
        Some((_, rest)) => rest,
        None => tex,
    }
}

/// Replace whole dotted identifiers (`plus.circle`, never the `plus.circle`
/// inside `plus.circle.big`) from [`RENAMES`]. Text is copied through
/// untouched: string literals (`"…"`, e.g. from `\operatorname{…}`) and the
/// content blocks of function calls (`#textmath[…]` from `\text{…}`,
/// `#strong[…]` from `\textbf{…}`). A bare `[` is a math delimiter and its
/// contents are still renamed.
fn rename_symbols(code: &str) -> String {
    let mut out = String::with_capacity(code.len());
    let mut chars = code.char_indices().peekable();
    while let Some((start, c)) = chars.next() {
        if c == '#' {
            out.push('#');
            while let Some(&(_, next)) = chars.peek() {
                if !(next.is_ascii_alphanumeric() || matches!(next, '.' | '-' | '_')) {
                    break;
                }
                out.push(next);
                chars.next();
            }
            // `#[…]` and `#func[…]` are both content blocks.
            if chars.peek().is_some_and(|&(_, next)| next == '[') {
                let mut depth = 0usize;
                let mut escaped = false;
                for (_, c) in chars.by_ref() {
                    out.push(c);
                    match c {
                        '\\' if !escaped => {
                            escaped = true;
                            continue;
                        }
                        '[' if !escaped => depth += 1,
                        ']' if !escaped => depth -= 1,
                        _ => {}
                    }
                    escaped = false;
                    if depth == 0 {
                        break;
                    }
                }
            }
            continue;
        }
        if c == '"' {
            out.push('"');
            let mut escaped = false;
            for (_, c) in chars.by_ref() {
                out.push(c);
                match c {
                    '\\' if !escaped => escaped = true,
                    '"' if !escaped => break,
                    _ => escaped = false,
                }
            }
            continue;
        }
        let joined_to_previous = out
            .chars()
            .last()
            .is_some_and(|p| p.is_ascii_alphanumeric() || p == '.' || p == '_');
        if !c.is_ascii_alphabetic() || joined_to_previous {
            out.push(c);
            continue;
        }
        // An identifier: letters, digits and dots, without a trailing dot.
        let mut end = start + c.len_utf8();
        while let Some(&(i, next)) = chars.peek() {
            if next.is_ascii_alphanumeric() || next == '.' {
                end = i + next.len_utf8();
                chars.next();
            } else {
                break;
            }
        }
        let ident = &code[start..end];
        let trimmed = ident.trim_end_matches('.');
        match RENAMES.iter().find(|(old, _)| *old == trimmed) {
            Some((_, new)) => {
                out.push_str(new);
                out.push_str(&ident[trimmed.len()..]);
            }
            None => out.push_str(ident),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mathscr_becomes_scr() {
        let code = |tex: &str| tex_to_typst(tex).unwrap().replace(' ', "");
        assert_eq!(code(r"\mathscr{F}"), "scr(F)");
        assert_eq!(code(r"\mathscr F + \mathcal{F}"), "scr(F)+cal(F)");
        assert_eq!(code(r"x_\mathscr{F}"), "x_(scr(F))");
        assert_eq!(code(r"\frac{\mathscr{AB}}{2}"), "frac(scr(AB),2)");
        assert!(!code(r"\mathscr{\mathscr{F}}").contains('\u{E000}'));
        // A formula's own definition wins.
        for define in [r"\newcommand", r"\providecommand"] {
            assert_eq!(
                code(&format!(
                    r"{define}{{\mathscr}}[1]{{\mathbf{{#1}}}} \mathscr{{F}}"
                )),
                code(r"\mathbf{F}"),
                "{define}"
            );
        }
    }

    #[test]
    fn laps_become_our_lap_functions() {
        let code = |tex: &str| tex_to_typst(tex).unwrap().replace(' ', "");
        assert_eq!(code(r"a\mathrlap{x}b"), "amathrlap(x)b");
        assert_eq!(code(r"\mathllap{x+1}"), "mathllap(x+1)");
        assert_eq!(code(r"\mathclap{x}"), "mathclap(x)");
        assert_eq!(code(r"\rlap{y}"), "mathrlap(#textmath[y];)");
        assert_eq!(code(r"\llap{y}"), "mathllap(#textmath[y];)");
        assert_eq!(
            code(r"\clap{y} \mathscr{F}"),
            "mathclap(#textmath[y];)scr(F)"
        );
        assert_eq!(code(r"\mathrlap{\mathllap{x}}"), "mathrlap(mathllap(x))");
        assert!(code(r"\rlap{$\mathllap{x}$}").contains("$mathllap(x)$"));
        // A formula's own definition wins, beside the macros it still needs.
        assert_eq!(
            code(r"\newcommand{\rlap}[1]{\mathbf{#1}} \rlap{y}+\mathllap{x}"),
            code(r"\mathbf{y}") + "+mathllap(x)"
        );
        for name in [
            "{\\mathscr}",
            "*{\\mathscr}",
            " {\\mathscr}",
            "* { \\mathscr }",
        ] {
            assert_eq!(
                code(&format!(
                    r"\providecommand{name}[1]{{\mathbf{{#1}}}} \mathscr{{F}}+\mathrlap{{x}}"
                )),
                code(r"\mathbf{F}") + "+mathrlap(x)",
                "{name}"
            );
        }
        assert_eq!(
            code("\\newcommand % note\n{\\rlap}[1]{\\mathbf{#1}} \\rlap{y}"),
            code(r"\mathbf{y}")
        );
        assert_eq!(
            code(r"\newcommand{\rlapx}[1]{#1} \rlapx{y}+\rlap{y}"),
            "y+mathrlap(#textmath[y];)"
        );
        // A definition in a comment defines nothing.
        assert_eq!(
            code("% \\newcommand{\\mathscr}[1]{#1}\n\\mathscr{F}").trim(),
            "scr(F)"
        );
        assert_eq!(
            code("% \\providecommand{\\rlap}[1]{#1}\n\\rlap{y}").trim(),
            "mathrlap(#textmath[y];)"
        );
        // A definition inside another's body defines nothing yet.
        assert_eq!(
            code(r"\newcommand{\foo}{\newcommand{\mathscr}[1]{#1}} \mathscr{F}"),
            "scr(F)"
        );
        // ... and doesn't cost the formula its other, real definitions.
        assert_eq!(
            code(
                r"\providecommand{\rlap}[1]{\mathbf{#1}} \newcommand{\foo}{\newcommand{\mathscr}[1]{#1}} \rlap{y}+\mathscr{F}"
            ),
            code(r"\mathbf{y}") + "+scr(F)"
        );
        // A definition in a group counts too.
        assert_eq!(
            code(
                r"\newcommand{\unused}{\newcommand{\mathscr}[1]{#1}} {\providecommand{\rlap}[1]{\mathbf{#1}} \rlap{y}}+\mathscr{F}"
            ),
            code(r"{\mathbf{y}}") + "+scr(F)"
        );
        // With `\mathclap` redefined the macros can't mark their calls.
        for lap in [r"\mathllap", r"\mathrlap"] {
            assert!(
                tex_to_typst(&format!(
                    r"\providecommand{{\mathclap}}[1]{{\mathbf{{#1}}}} {lap}{{x}}"
                ))
                .is_err(),
                "{lap}"
            );
        }
        // `\rlap` uses the formula's `\mathrlap`.
        assert_eq!(
            code(r"\newcommand{\mathrlap}[1]{\mathbf{#1}} \rlap{y}"),
            code(r"\mathbf{\text{y}}")
        );
    }

    #[test]
    fn sideset_becomes_our_sideset_function() {
        let code = |tex: &str| tex_to_typst(tex).unwrap().replace(' ', "");
        assert_eq!(
            code(r"\sideset{_a^b}{_c^d}\sum"),
            "sideset(zws_(a)^(b),zws_(c)^(d),sum)"
        );
        assert_eq!(
            code(r"\sideset{}{'}\prod_{i,j}"),
            r"sideset(zws,zws',product)_(i\,j)"
        );
        // A formula's own definition wins.
        assert_eq!(
            code(r"\newcommand{\sideset}[3]{#3} \sideset{_a}{_b}\sum"),
            "sum"
        );
        // With `\mathclap` redefined the macro can't mark its call.
        assert!(tex_to_typst(r"\providecommand{\mathclap}[1]{#1} \sideset{_a}{_b}\sum").is_err());
    }

    #[test]
    fn unknown_commands_become_ones_mitex_knows() {
        let code = |tex: &str| tex_to_typst(tex).unwrap().replace(' ', "");
        for (tex, known) in [
            (r"\mbox{if }x", r"\text{if }x"),
            (r"\iddots + \euro", "⋰ + €"),
            (r"\abs{\frac{a}{b}}", r"\left\lvert\frac{a}{b}\right\rvert"),
            (r"\cancelto{0}{x}", r"\cancel{x}^{0}"),
            (r"\sqrt[\leftroot{2}\uproot{2}n]{x}", r"\sqrt[n]{x}"),
            (r"\sum\displaylimits_i x", r"\sum_i x"),
            (
                r"\begin{aligned}a&=b\\\intertext{so}c&=d\end{aligned}",
                r"\begin{aligned}a&=b\\\text{so}\\c&=d\end{aligned}",
            ),
            // upgreek's letters.
            (
                r"\upmu \uppi \Upgamma \upvarepsilon",
                r"\mathrm{\mu}\mathrm{\pi}\mathrm{\Gamma}\mathrm{\varepsilon}",
            ),
        ] {
            assert_eq!(code(tex), code(known), "{tex}");
        }
        // Only Greek letters are upgreek's, and capitals have no `var` forms.
        for tex in [r"\upfoo", r"\Upvarepsilon", r"\Upfoo"] {
            assert!(tex_to_typst(tex).is_err(), "{tex}");
        }
        // A formula's own definition wins.
        assert_eq!(code(r"\newcommand{\upmu}{u} \upmu"), "u");
        assert_eq!(code(r"\providecommand{\abs}[1]{|#1|} \abs{x}"), "|x|");
    }

    #[test]
    fn escaped_characters_are_typsts_escapes() {
        let code = |tex: &str| tex_to_typst(tex).unwrap().replace(' ', "");
        assert_eq!(code(r"\text{\$5 \& \#1}"), r"#textmath[\$5\&\#1];");
        assert_eq!(code(r"\$5 + \# + \&"), r"\$5+\#+\&");
        assert_eq!(code(r"\textdollar 5"), r"\$5");
        // `\\` is a command of its own.
        assert_eq!(
            code(r"\begin{aligned}a\\&b\end{aligned}"),
            code(r"\begin{aligned}a\\ &b\end{aligned}")
        );
    }

    #[test]
    fn unknown_environments_become_ones_mitex_knows() {
        let code = |tex: &str| tex_to_typst(tex).unwrap().replace(' ', "");
        for (tex, known) in [
            (
                r"\begin{gather*}a\\b\end{gather*}",
                r"\begin{gather}a\\b\end{gather}",
            ),
            (
                r"\begin{multline}a\\b\end{multline}",
                r"\begin{gather}a\\b\end{gather}",
            ),
            (
                r"\begin{alignat*}{2}a&=b&c&=d\end{alignat*}",
                r"\begin{alignedat}{2}a&=b&c&=d\end{alignedat}",
            ),
            (
                r"\begin{flalign}a&=b\end{flalign}",
                r"\begin{align}a&=b\end{align}",
            ),
            (
                r"\begin{dcases}a&b\end{dcases}",
                r"\begin{cases}a&b\end{cases}",
            ),
            // mathtools' matrices lose their alignment.
            (
                r"\begin{pmatrix*}[r]-1&2\end{pmatrix*}",
                r"\begin{pmatrix}-1&2\end{pmatrix}",
            ),
            (
                r"\begin{Vmatrix*}a\end{Vmatrix*}",
                r"\begin{Vmatrix}a\end{Vmatrix}",
            ),
            // ... and only they take one.
            (
                r"\begin{gather*}[a]\end{gather*}",
                r"\begin{gather}[a]\end{gather}",
            ),
            // Nested, and more than one.
            (
                r"\begin{gather*}\begin{multline*}a\end{multline*}\\\begin{multline*}b\end{multline*}\end{gather*}",
                r"\begin{gather}\begin{gather}a\end{gather}\\\begin{gather}b\end{gather}\end{gather}",
            ),
        ] {
            assert_eq!(code(tex), code(known), "{tex}");
        }
        // `eqnarray` is our own function, given `aligned`'s argument.
        assert_eq!(
            code(r"\begin{eqnarray*}x&=&1\\y&<&2\end{eqnarray*}"),
            code(r"\begin{aligned}x&=&1\\y&<&2\end{aligned}").replacen("aligned", "eqnarray", 1)
        );
        // A formula's own definition wins.
        assert_eq!(
            code(
                r"\newenvironment{multline}{\begin{aligned}}{\end{aligned}}\begin{multline}a&=b\end{multline}"
            ),
            code(r"\begin{aligned}a&=b\end{aligned}")
        );
        // One we don't know still fails.
        assert!(tex_to_typst(r"\begin{CD}A@>>>B\end{CD}").is_err());
    }

    #[test]
    fn renames_whole_identifiers_only() {
        assert_eq!(rename_symbols("plus.circle.big x"), "plus.o.big x");
        assert_eq!(
            rename_symbols("lr(angle.l u angle.r)"),
            "lr(chevron.l u chevron.r)"
        );
        assert_eq!(
            rename_symbols("diff x + difference"),
            "partial x + difference"
        );
        assert_eq!(rename_symbols("a2sect"), "a2sect");
        assert_eq!(rename_symbols("sect."), "inter.");
    }

    #[test]
    fn renames_symbols_typst_deprecated() {
        let code = |tex: &str| tex_to_typst(tex).unwrap().replace(' ', "");
        assert_eq!(
            code(r"\vartriangleleft,\ntrianglerighteq,\unlhd,\Join,\vDash,\nvDash"),
            r"lt.closed\,gt.closed.eq.not\,lt.closed.eq\,bowtie.big\,tack.rr\,tack.rr.not"
        );
    }

    #[test]
    fn leaves_string_literals_alone() {
        assert_eq!(rename_symbols(r#""diff" diff"#), r#""diff" partial"#);
        assert_eq!(
            rename_symbols(r#"op("a \" sect") sect"#),
            r#"op("a \" sect") inter"#
        );
    }

    #[test]
    fn leaves_content_blocks_alone() {
        assert_eq!(
            rename_symbols("#textmath[diff] diff"),
            "#textmath[diff] partial"
        );
        assert_eq!(
            rename_symbols(r"#strong[a [sect\]] b] sect"),
            r"#strong[a [sect\]] b] inter"
        );
        // A bare bracket is a math delimiter.
        assert_eq!(rename_symbols("lr([ diff x ])"), "lr([ partial x ])");
        for tex in [r"\text{diff sect}", r"\textbf{diff}", r"\textit{sect}"] {
            let code = tex_to_typst(tex).unwrap();
            assert!(
                !code.contains("partial") && !code.contains("inter"),
                "{tex}: {code}"
            );
        }
        assert!(tex_to_typst(r"\partial x").unwrap().contains("partial"));
    }
}
