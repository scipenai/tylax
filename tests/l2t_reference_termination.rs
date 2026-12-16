//! Regression tests: generated references must end where the LaTeX reference ends.
//!
//! `Fig.~\ref{fig:x}.A` previously became `@fig-x.A` (Typst reads the target as `<fig-x.A>`) or
//! `#ref(<Figure.Norm>).B` (Typst reads `.B` as a field access). A `;` terminates the expression
//! and is not printed. The lookahead follows emitted output, so groups and commands that follow a
//! reference are classified by what they emit rather than by their leading source character.

fn doc(body: &str) -> String {
    tylax::latex_document_to_typst(&format!(
        "\\documentclass{{article}}\n\\begin{{document}}\n{body}\n\\end{{document}}"
    ))
}

#[test]
fn a_simple_reference_followed_by_a_period_uses_an_explicit_terminated_call() {
    let out =
        doc(r"\begin{figure}\caption{Plot}\label{fig:x}\end{figure} See Figure~\ref{fig:x}.A.");
    assert!(
        out.contains("See #ref(<fig-x>);.A."),
        "dotted panel letter after a reference must not extend the target: {out}"
    );
    assert!(!out.contains("@fig-x.A"), "{out}");
}

#[test]
fn a_non_simple_reference_followed_by_a_period_is_terminated() {
    let out = doc(
        r"\begin{figure}\caption{Plot}\label{Figure.VisualizationOfGradient}\end{figure}
See Figure~\ref{Figure.VisualizationOfGradient}.B.",
    );
    assert!(
        out.contains("See #ref(<Figure.VisualizationOfGradient>);.B."),
        "the call must be terminated before the field access: {out}"
    );
}

#[test]
fn ordinary_references_keep_their_short_spelling() {
    let out = doc(r"\section{Intro}\label{sec:intro} See Section~\ref{sec:intro} for details.");
    assert!(out.contains("See @sec-intro for details."), "{out}");
    assert!(!out.contains("#ref(<sec-intro>);"), "{out}");
}

#[test]
fn a_comma_after_a_reference_does_not_force_termination() {
    let out = doc(r"\section{Intro}\label{sec:intro} See Section~\ref{sec:intro}, and text.");
    assert!(out.contains("@sec-intro,"), "{out}");
    assert!(!out.contains("#ref(<sec-intro>);"), "{out}");
}

#[test]
fn a_sentence_final_period_keeps_the_ordinary_spelling() {
    let out = doc(r"\section{Intro}\label{sec:intro} See Section~\ref{sec:intro}.");
    assert!(out.contains("See @sec-intro."), "{out}");
    assert!(!out.contains("#ref(<sec-intro>);"), "{out}");
}

#[test]
fn dot_and_colon_runs_are_checked_as_a_whole_label_run() {
    // A run of trailing dots is stripped by Typst, but a dot run followed by a
    // label character extends the target.
    let double_dot = doc(r"\section{Intro}\label{sec:intro} See \ref{sec:intro}..A.");
    assert!(
        double_dot.contains("#ref(<sec-intro>);..A"),
        "double-dot continuation must terminate: {double_dot}"
    );

    let colon_label = doc(r"\section{Intro}\label{sec:intro} See \ref{sec:intro}:A.");
    assert!(
        colon_label.contains("#ref(<sec-intro>);:A"),
        "colon followed by a label char must terminate: {colon_label}"
    );

    let colon_note = doc(r"\section{Intro}\label{sec:intro} See \ref{sec:intro}: note.");
    assert!(
        colon_note.contains("@sec-intro: note."),
        "a trailing colon before a space stays simple punctuation: {colon_note}"
    );
}

#[test]
fn groups_and_text_commands_are_classified_by_emitted_text() {
    let group = doc(r"\section{Intro}\label{sec:intro} See \ref{sec:intro}{A}.");
    assert!(
        group.contains("#ref(<sec-intro>);A"),
        "a following group emits A and would extend the target: {group}"
    );

    let text = doc(r"\section{Intro}\label{sec:intro} See \ref{sec:intro}\text{A}.");
    assert!(
        text.contains("#ref(<sec-intro>);A"),
        "a following \\text command emits A: {text}"
    );

    let emph = doc(r"\section{Intro}\label{sec:intro} See \ref{sec:intro}\emph{A}.");
    assert!(
        emph.contains("#ref(<sec-intro>);_A_"),
        "a following emphasis command starts with _: {emph}"
    );

    let strong = doc(r"\section{Intro}\label{sec:intro} See \ref{sec:intro}\textbf{A}.");
    assert!(
        strong.contains("#ref(<sec-intro>);*A*"),
        "a following strong command starts with *: {strong}"
    );
}

#[test]
fn explicit_calls_terminate_before_group_call_or_field_markup() {
    let field = doc(
        r"\begin{figure}\caption{Plot}\label{Figure.VisualizationOfGradient}\end{figure}
See \ref{Figure.VisualizationOfGradient}{.B}.",
    );
    assert!(
        field.contains("#ref(<Figure.VisualizationOfGradient>);.B"),
        "a group emitting .B must not become field access: {field}"
    );

    let call = doc(
        r"\begin{figure}\caption{Plot}\label{Figure.VisualizationOfGradient}\end{figure}
See \ref{Figure.VisualizationOfGradient}(x).",
    );
    assert!(
        call.contains("#ref(<Figure.VisualizationOfGradient>);(x)"),
        "a following call must be separated: {call}"
    );

    let plain_group = doc(
        r"\begin{figure}\caption{Plot}\label{Figure.VisualizationOfGradient}\end{figure}
See \ref{Figure.VisualizationOfGradient}{A}.",
    );
    assert!(
        plain_group.contains("#ref(<Figure.VisualizationOfGradient>)A"),
        "a plain following word does not continue the call: {plain_group}"
    );
}

#[test]
fn a_comment_line_break_keeps_the_short_reference() {
    let out = doc("\\section{Intro}\\label{sec:intro} See \\ref{sec:intro}% note\nA.");
    assert!(
        out.contains("@sec-intro\nA."),
        "the comment line break separates A from the reference: {out}"
    );
    assert!(!out.contains("@sec-introA"), "{out}");
}
