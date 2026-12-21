# Vendored mitex Typst scope

The Typst definitions that the `mitex` crate's TeX→Typst math output refers
to (`mitexsqrt`, `pmatrix`, …). They are copied from
<https://github.com/mitex-rs/mitex/tree/f69eb43b52372e141b35661c049ce522567adbf0/packages/mitex>,
the commit the `mitex` 0.2.4 crate was published from, so the scope matches
the converter's output. Licensed Apache-2.0 (see `LICENSE`), as mitex is,
whatever Swift Shifter's own license.

Local changes:

- `specs/latex/standard.typ` imports `../../xarrow.typ` instead of
  `@preview/xarrow:0.2.0`, which is GPL-3.0 and would need a network fetch.
- `xarrow.typ` is our own implementation of the one function used.
- `\KaTeX` renders as `K A T E X`: the original used `kai`, a symbol typst
  0.15 removed.
- `Vmatrix` uses the delimiter `"‖"`: typst 0.15 takes one character, not
  the original `"||"`.
- `mathrlap` and `mathllap` are added, and `mathclap` centres its content
  (the original set it to the right). All three take no width and keep
  their content on one line. `typst/math.rs` turns `\mathrlap`,
  `\mathllap`, `\rlap`, `\llap` and `\clap` into these.
- `sideset` is added: it sets the scripts of its first two arguments at
  the left and right corners of its third. `typst/math.rs` turns
  `\sideset` into it.
- `eqnarray` is added: `aligned` with its three columns set right, centred
  and left. `typst/math.rs` turns `eqnarray` and `eqnarray*` into it.
- `\bra`, `\ket`, `\braket` and their capitalized forms use `chevron.l`
  and `chevron.r`: typst 0.15 removed `angle.l` and `angle.r`.
- `\argmax` and `\argmin` are operators (typst has no `argmax`).
- `\xcancel` crosses its content out with two strokes, not one.
- `array` sets each column as its letter says (`{lcr}`), not every column
  as the first.
- Colours include xcolor's `lime` and `violet`, and its mixes (`red!30`,
  `red!30!blue`).

When upgrading the `mitex` crate, re-copy `specs/` from the commit the new
version was published from (see its `.cargo_vcs_info.json`) and reapply the
changes above.
