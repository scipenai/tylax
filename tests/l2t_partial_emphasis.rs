//! Regression tests: word-adjacent strong/emphasis must use Typst's explicit markup form.
//!
//! `\textbf{Grad}ient` previously converted to `*Grad*ient`, which Typst rejects or renders as
//! literal asterisks because shorthand strong/emph delimiters require a non-word outside
//! boundary. The explicit `#strong[...]` / `#emph[...]` form has no such boundary requirement.

fn doc(body: &str) -> String {
    tylax::latex_document_to_typst(&format!(
        "\\documentclass{{article}}\n\\begin{{document}}\n{body}\n\\end{{document}}"
    ))
}

#[test]
fn partial_word_bold_uses_and_empties_the_explicit_form_without_changing_whole_words() {
    let partial = doc(r"A \textbf{Grad}ient method.");
    assert!(
        partial.contains("A #strong[Grad]ient method."),
        "partial word bold must be explicit: {partial}"
    );
    assert!(!partial.contains("*Grad*ient"), "{partial}");

    let leading = doc(r"foo\textbf{bar}");
    assert!(
        leading.contains("foo#strong[bar]"),
        "word before the opening delimiter must use explicit strong: {leading}"
    );

    let whole = doc(r"A \textbf{bold} word and (\emph{em}).");
    assert!(
        whole.contains("A *bold* word and (_em_)."),
        "whole-word shorthand stays unchanged: {whole}"
    );
}

#[test]
fn partial_word_emphasis_uses_the_explicit_form() {
    let partial = doc(r"A \emph{em}ph method.");
    assert!(
        partial.contains("A #emph[em]ph method."),
        "partial word emphasis must be explicit: {partial}"
    );
    assert!(!partial.contains("_em_ph"), "{partial}");

    let leading = doc(r"foo\emph{bar}");
    assert!(
        leading.contains("foo#emph[bar]"),
        "word before the opening delimiter must use explicit emph: {leading}"
    );
}

#[test]
fn adjacent_word_characters_after_a_quiet_command_do_not_change_shorthand() {
    // The lookahead must stop at whitespace: a normal whole-word span followed by another word
    // still uses the shorthand form.
    let doc = doc(r"A \textbf{bold} word.");
    assert!(doc.contains("A *bold* word."), "{doc}");
}

#[test]
fn adjacent_formatting_commands_keep_safe_shorthand() {
    let mixed = doc(r"A \textbf{foo}\emph{bar} and \textbf{baz}\textbf{qux}.");
    assert!(
        mixed.contains("*foo*_bar_") && mixed.contains("*baz**qux*"),
        "safe adjacent formatting commands should stay shorthand: {mixed}"
    );
    assert!(!mixed.contains("#strong[foo]"), "{mixed}");
}

#[test]
fn nested_groups_and_text_commands_preserve_the_word_boundary() {
    // A following group is transparent in Typst output, so its first emitted char counts.
    let grouped = doc(r"A \textbf{Grad}{ient} method.");
    assert!(grouped.contains("#strong[Grad]ient"), "{grouped}");

    let nested = doc(r"{\textbf{foo}{bar}}");
    assert!(nested.contains("#strong[foo]bar"), "{nested}");

    let empty_group = doc(r"\textbf{Grad}{}ient");
    assert!(empty_group.contains("#strong[Grad]ient"), "{empty_group}");

    // `\text{...}` emits its argument text without a wrapper.
    let text_cmd = doc(r"\textbf{foo}\text{bar}");
    assert!(text_cmd.contains("#strong[foo]bar"), "{text_cmd}");
}

#[test]
fn comments_are_skipped_but_a_following_word_is_still_seen() {
    let commented = doc("\\textbf{Grad}% note\nient");
    assert!(
        !commented.contains("% note"),
        "the TeX comment must not be emitted: {commented}"
    );
    assert!(
        !commented.contains("*Grad*ient") && !commented.contains("#strong[Grad]ient"),
        "the comment's line break separates the two words: {commented}"
    );
}

#[test]
fn unicode_word_boundaries_match_typst_script_rules() {
    for (body, expected) in [
        (r"\textbf{Grad}é", "#strong[Grad]é"),
        (r"\textbf{Grad}α", "#strong[Grad]α"),
        (r"\textbf{Grad}і", "#strong[Grad]і"),
        (r"\emph{em}é", "#emph[em]é"),
        // Typst deliberately omits CJK scripts from its word-character test.
        (r"\textbf{Grad}中", "*Grad*中"),
        (r"\emph{em}中", "_em_中"),
    ] {
        let out = doc(body);
        assert!(
            out.contains(expected),
            "{body} -> expected {expected}, got: {out}"
        );
    }
}

#[test]
fn explicit_markup_is_terminated_before_call_or_field_markup() {
    let field = doc(r"foo\textbf{bar}.A");
    assert!(field.contains("foo#strong[bar];.A"), "{field}");

    let call = doc(r"foo\textbf{bar}(x)");
    assert!(call.contains("foo#strong[bar];(x)"), "{call}");

    let content_arg = doc(r"foo\textbf{bar}[x]");
    assert!(content_arg.contains("foo#strong[bar];[x]"), "{content_arg}");

    // A plain following word does not continue the embedded call.
    let word = doc(r"foo\textbf{bar}A");
    assert!(word.contains("foo#strong[bar]A"), "{word}");
}

#[test]
fn slash_adjacency_is_handled_for_strong_and_keeps_emph_shorthand() {
    let after = doc(r"\textbf{Grad}/path");
    assert!(after.contains("#strong[Grad]/path"), "{after}");

    let before = doc(r"foo/\textbf{bar}");
    assert!(before.contains("#strong[bar]"), "{before}");
    assert!(!before.contains("/*"), "{before}");

    // `*/` is only special for the star delimiter; `_..._` before `/` is valid Typst.
    let emph = doc(r"\emph{em}/path");
    assert!(emph.contains("_em_/path"), "{emph}");
}
