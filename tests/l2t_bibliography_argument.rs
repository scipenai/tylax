//! Regression tests: body-level bibliography command arguments must not leak into prose.
//!
//! MiTeX leaves the braced argument of `\bibliography{refs}` as a sibling element. The command
//! was dropped but that sibling still emitted `refs` as body text even though the importer/author
//! never wrote it as prose.

fn doc(body: &str) -> String {
    tylax::latex_document_to_typst(&format!(
        "\\documentclass{{article}}\n\\begin{{document}}\n{body}\n\\end{{document}}"
    ))
}

#[test]
fn a_single_bibliography_file_is_not_emitted_as_body_text() {
    let out = doc(r"Text.\par\bibliography{refs}");
    assert!(out.contains("Text."), "{out}");
    assert!(
        !out.lines().any(|line| line.trim() == "refs"),
        "the bibliography argument leaked as body prose: {out}"
    );
    assert!(
        out.contains("External bibliography"),
        "the external-bibliography warning must still be reported: {out}"
    );
}

#[test]
fn multiple_bibliography_files_are_not_emitted_as_body_text() {
    let out = doc(r"Text.\par\bibliography{refs/first,refs/second}");
    assert!(
        !out.contains("refs/first") && !out.contains("refs/second"),
        "the bibliography arguments leaked: {out}"
    );
    assert!(out.contains("Text."), "{out}");
}

#[test]
fn a_braced_group_inside_normal_prose_is_not_discarded() {
    let out = doc(r"Text with {braced words} after.");
    assert!(out.contains("braced words"), "{out}");
}

#[test]
fn printbibliography_is_argumentless_and_keeps_following_grouped_prose() {
    let out = doc(r"Text.\par\printbibliography {kept group} after.");
    assert!(out.contains("Text."), "{out}");
    assert!(
        out.contains("kept group"),
        "argumentless \\printbibliography must not consume grouped prose: {out}"
    );
    assert!(
        out.contains("External bibliography"),
        "the external-bibliography warning must still be reported: {out}"
    );
}

#[test]
fn bibliography_style_command_keeps_the_scope_of_this_fix() {
    // `\bibliographystyle` is a separate pre-existing residue and is intentionally
    // not consumed here; the `\bibliography` argument itself must still be discarded.
    let out = doc(r"Text.\par\bibliographystyle{unsrt}\bibliography{refs}");
    assert!(out.contains("Text."), "{out}");
    assert!(
        !out.lines().any(|line| line.trim() == "refs"),
        "the bibliography argument must not leak: {out}"
    );
    assert!(
        out.contains("External bibliography"),
        "the warning must still be reported: {out}"
    );
}
