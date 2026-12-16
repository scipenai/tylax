//! Regression tests: short rows in a declared-column tabular must be padded with empty cells.
//!
//! LaTeX keeps a row's unfilled trailing columns empty. Typst's table fills cells row-major, so
//! emitting only the authored cells shifted the following row's cells into the same row. The
//! converter now emits `[]` for each free trailing column and keeps empty logical rows.

fn doc(body: &str) -> String {
    tylax::latex_document_to_typst(&format!(
        "\\documentclass{{article}}\n\\begin{{document}}\n{body}\n\\end{{document}}"
    ))
}

#[test]
fn a_two_cell_row_in_a_four_column_spec_is_padded() {
    let out = doc(r"\begin{table}\begin{tabular}{l |ccc}
\hline
Method & ARP(\%) \\
\hline
A & 39.2 \\
\hline
\end{tabular}\end{table}");
    assert!(out.contains("columns: (auto, auto, auto, auto)"), "{out}");
    assert!(
        out.contains("[Method], [ARP(%)], [], [],"),
        "the header row must keep its trailing columns: {out}"
    );
    assert!(
        out.contains("[A], [39.2], [], [],"),
        "the data row must keep its trailing columns: {out}"
    );
}

#[test]
fn short_rows_are_padded_without_hline_helpers() {
    let out = doc(r"\begin{table}\begin{tabular}{lccc}
Method & ARP(\%) \\
A & 39.2 \\
\end{tabular}\end{table}");
    assert!(
        out.contains("[Method], [ARP(%)], [], [],") && out.contains("[A], [39.2], [], [],"),
        "padding must not depend on horizontal rules: {out}"
    );
}

#[test]
fn a_six_cell_row_in_a_seven_column_spec_is_padded() {
    let out = doc(r"\begin{table}\begin{tabular}{lcccccc}
\hline
$\gamma$ & 1 & 2 & 3 & 4 & 5 \\
\hline
\end{tabular}\end{table}");
    assert!(
        out.contains("columns: (auto, auto, auto, auto, auto, auto, auto)"),
        "{out}"
    );
    assert!(
        out.contains("[],") && out.contains("[$gamma$], [1], [2], [3], [4], [5], [],"),
        "the short row must receive one trailing empty cell: {out}"
    );
}

#[test]
fn complete_rows_and_spans_stay_unpadded() {
    let out = doc(r"\begin{table}\begin{tabular}{lccc}
\hline
\multirow{2}{*}{Model} & \multicolumn{3}{c}{Group} \\
 & A & B & C \\
X & 1 & 2 & 3 \\
\hline
\end{tabular}\end{table}");
    assert!(out.contains("rowspan: 2"), "{out}");
    assert!(out.contains("colspan: 3"), "{out}");
    assert!(
        !out.contains("[X], [1], [2], [3], [],"),
        "a complete row must not receive padding: {out}"
    );
}

#[test]
fn explicit_empty_cells_and_empty_rows_are_preserved() {
    let explicit = doc(r"\begin{table}\begin{tabular}{cccc}
A & & C & \\
& B & & D \\
\end{tabular}\end{table}");
    assert!(
        explicit.contains("[A], [], [C], [],") && explicit.contains("[], [B], [], [D],"),
        "explicit empty cells must keep their coordinates: {explicit}"
    );

    let blank = doc(r"\begin{table}\begin{tabular}{cc}
A & B \\
\\
C & D \\
\end{tabular}\end{table}");
    assert!(
        blank.contains("[A], [B],\n    [], [],\n    [C], [D],"),
        "an empty logical row must remain a row: {blank}"
    );
}

#[test]
fn a_short_row_does_not_leak_an_active_rowspan_into_the_next_row() {
    let out = doc(r"\begin{table}\begin{tabular}{ccc}
A & B & \multirow{2}{*}{C} \\
X & Y \\
P & Q & R \\
\end{tabular}\end{table}");
    assert!(
        out.contains("[A], [B], table.cell(rowspan: 2)[C],"),
        "{out}"
    );
    assert!(out.contains("[X], [Y],"), "{out}");
    assert!(
        out.contains("[P], [Q], [R],"),
        "a short row without a trailing placeholder must still consume one row of the span: {out}"
    );
}

#[test]
fn empty_row_intersecting_an_active_rowspan_keeps_its_slots() {
    let out = doc(r"\begin{table}\begin{tabular}{ccc}
\multirow{2}{*}{A} & B & C \\
\\
D & E & F \\
\end{tabular}\end{table}");
    assert!(
        out.contains(
            "table.cell(rowspan: 2)[A], [B], [C],\n    [], [],\n    [D], [E], [F],"
        ),
        "the blank middle row should keep the two free columns and the span should end there: {out}"
    );
}

#[test]
fn combined_rowspans_colspans_and_short_rows_keep_cell_coordinates() {
    let mixed = doc(r"\begin{table}\begin{tabular}{cccc}
\multirow{2}{*}{A} & \multicolumn{2}{c}{G} & D \\
 & E \\
\end{tabular}\end{table}");
    assert!(
        mixed.contains("table.cell(rowspan: 2)[A], table.cell(colspan: 2)[G], [D],")
            && mixed.contains("[E], [], [],"),
        "{mixed}"
    );
    assert!(
        mixed.contains("[E], [], [],"),
        "the short row under spans must fill the free trailing columns: {mixed}"
    );

    let both = doc(r"\begin{table}\begin{tabular}{cccc}
\multicolumn{2}{c}{\multirow{2}{*}{A}} & B & C \\
 & & D & E \\
\end{tabular}\end{table}");
    assert!(
        both.contains("table.cell(rowspan: 2, colspan: 2)[A], [B], [C],")
            && both.contains("[D], [E],"),
        "a single cell with both spans must occupy its 2x2 block: {both}"
    );
}

#[test]
fn column_count_overflow_preserves_authored_cells() {
    let out = doc(r"\begin{table}\begin{tabular}{cc}
A & B & C & D \\
E & F \\
\end{tabular}\end{table}");
    assert!(
        out.contains("[A], [B], [C], [D],") && out.contains("[E], [F],"),
        "overflow cells must not be dropped or padded away: {out}"
    );
    assert!(
        !out.contains("[A], [B], [], [], [C]"),
        "overflow must not insert fabricated padding: {out}"
    );
}
