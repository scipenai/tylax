//! Regression tests: references, citations and inline formatting inside captions.
//!
//! Captions used a reduced text converter that dropped the backslash of `\ref`/`\cite` and
//! emitted their braced argument as literal text (`{eq:a}`, `{knuth}`). Caption arguments must
//! go through the document converter like ordinary markup.

fn doc(body: &str) -> String {
    tylax::latex_document_to_typst(&format!(
        "\\documentclass{{article}}\n\\begin{{document}}\n{body}\n\\end{{document}}"
    ))
}

#[test]
fn a_reference_in_a_caption_keeps_its_reference_semantics() {
    let out = doc(
        r"\begin{figure}\caption{See Eq.~\ref{eq:a}.}\label{fig:a}\end{figure}
\begin{equation}\label{eq:a}x=1\end{equation}",
    );
    assert!(
        out.contains("caption: [See Eq. #ref(<eq-a>, supplement: none).]"),
        "the caption reference must render as 'Eq. 1', not duplicate Typst's supplement: {out}"
    );
    assert!(!out.contains("{eq:a}"), "raw label braces leaked: {out}");
}

#[test]
fn a_full_supplement_word_in_a_caption_still_uses_shorthand() {
    let out = doc(
        r"\begin{figure}\caption{See Section~\ref{sec:a}.}\end{figure}
\section{Intro}\label{sec:a}",
    );
    assert!(
        out.contains("caption: [See @sec-a.]"),
        "the full word replaces Typst's supplement without changing the reference form: {out}"
    );
}

#[test]
fn a_protected_reference_in_a_caption_resolves() {
    let out = doc(
        r"\begin{figure}\caption{See \protect\ref{eq:a}.}\end{figure}
\begin{equation}\label{eq:a}x=1\end{equation}",
    );
    assert!(out.contains("@eq-a"), "protected \\ref must resolve: {out}");
    assert!(!out.contains("{eq:a}"), "raw label braces leaked: {out}");
}

#[test]
fn a_citation_in_a_caption_keeps_its_citation_semantics() {
    let out = doc(
        r"\begin{figure}\caption{See \cite{knuth}.}\label{fig:a}\end{figure}
\begin{thebibliography}{1}\bibitem{knuth} Knuth. \end{thebibliography}",
    );
    assert!(
        out.contains("caption: [See @knuth.]"),
        "caption citation must resolve against the manual bibliography: {out}"
    );
    assert!(
        !out.contains("{knuth}"),
        "raw citation braces leaked: {out}"
    );
}

#[test]
fn formatting_and_math_in_a_caption_still_convert() {
    let out =
        doc(r"\begin{figure}\caption{A \textbf{bold} and \emph{em} plot with $x^2$.}\end{figure}");
    assert!(out.contains("*bold*"), "{out}");
    assert!(out.contains("_em_"), "{out}");
    assert!(out.contains("$x^(2)$"), "{out}");
}

#[test]
fn plain_and_table_captions_use_the_same_conversion_path() {
    let plain = doc(r"\begin{figure}\caption{A plain caption.}\end{figure}");
    assert!(plain.contains("caption: [A plain caption.]"), "{plain}");

    let table = doc(
        r"\begin{table}\caption{Table \textbf{cap} with \ref{sec:a}.}\label{tab:a}
\begin{tabular}{c}A\end{tabular}\end{table}
\section{Intro}\label{sec:a}",
    );
    assert!(
        table.contains("caption: [Table *cap* with @sec-a.]"),
        "table captions share the converted-argument path: {table}"
    );
}
