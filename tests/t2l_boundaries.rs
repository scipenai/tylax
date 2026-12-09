//! Table column validation regressions.
use tylax::{
    typst_file_to_latex_with_diagnostics, typst_file_to_latex_with_options, typst_to_latex,
    typst_to_latex_with_diagnostics, typst_to_latex_with_options, T2LOptions,
};

fn diagnostics(source: &str) -> tylax::core::typst2latex::ConversionResult {
    typst_to_latex_with_diagnostics(source, &T2LOptions::default())
}

fn table_rows(output: &str) -> Vec<&str> {
    output
        .lines()
        .map(str::trim)
        .filter(|line| line.ends_with(r"\\"))
        .collect()
}

#[test]
fn table_rules_do_not_consume_cells_or_hide_layouts() {
    // Rules are not cells; existing horizontal rules must still be drawn.
    for (name, cells, width, rows, cline) in [
        (
            "table",
            "[a], [b], table.vline(), [c], [d]",
            "2",
            vec![r"a & b \\", r"c & d \\"],
            false,
        ),
        (
            "table",
            "table.vline(x: 1), [a], [b], [c]",
            "3",
            vec![r"a & b & c \\"],
            false,
        ),
        (
            "grid",
            "grid.vline(x: 1), [a], [b]",
            "2",
            vec![r"a & b \\"],
            false,
        ),
        (
            "table",
            "table . vline(), table/* hline header cell */.vline(), (table.vline)(), [a], [b]",
            "2",
            vec![r"a & b \\"],
            false,
        ),
        (
            "table",
            "table.header(table.hline(), [H1], table.vline(x: 1), [H2]), [a], [b]",
            "2",
            vec![r"H1 & H2 \\", r"a & b \\"],
            false,
        ),
        (
            "table",
            "[a], [b], table.hline(start: 0, end: 1), [c], [d]",
            "2",
            vec![r"a & b \\", r"c & d \\"],
            true,
        ),
        (
            "grid",
            "[a], [b], grid.hline(start: 0, end: 1), [c], [d]",
            "2",
            vec![r"a & b \\", r"c & d \\"],
            true,
        ),
    ] {
        for columns in [width, "tracks"] {
            let source = format!("#{name}(columns: {columns}, {cells}) After");
            let plain = typst_to_latex(&source);
            let result = diagnostics(&source);
            if columns == "tracks" {
                assert_eq!(plain, result.output, "{source}");
            }
            for output in [&plain, &result.output] {
                assert!(output.contains("\\begin{tabular}"), "{source}: {output}");
                assert_eq!(table_rows(output), rows, "{source}: {output}");
                assert!(
                    !output.contains("could not determine all table cells"),
                    "{output}"
                );
                assert_eq!(output.contains("approximate"), columns == "tracks");
                assert_eq!(output.contains("\\cline{1-1}"), cline, "{output}");
                assert!(output.ends_with("After"));
            }
            assert!(
                !result
                    .warnings
                    .iter()
                    .any(|w| w.message.contains("table cells")),
                "{:?}",
                result.warnings
            );
        }
    }
}

#[test]
fn parenthesized_table_rules_match_unwrapped_calls() {
    // Parentheses must not turn a rule into a missing cell or discard hline arguments.
    for (name, rule, header) in [
        ("table", "table.vline(x: 1)", false),
        ("grid", "grid.vline(x: 1)", false),
        ("table", "table.hline(start: 0, end: 1)", false),
        ("grid", "grid.hline(start: 0, end: 1)", false),
        ("table", "table.vline(x: 1)", true),
        ("table", "table.hline()", true),
        ("table", "(table.vline)()", false),
    ] {
        for columns in ["columns: 2, ", "", "columns: tracks, "] {
            let source = |rule: &str| {
                let cells = if header {
                    format!("table.header([H1], {rule}, [H2]), [a], [b]")
                } else {
                    format!("[a], [b], {rule}, [c], [d]")
                };
                format!("#{name}({columns}{cells}) After")
            };
            let expected = typst_to_latex(&source(rule));
            let expected_result = diagnostics(&source(rule));
            assert!(expected.contains("\\begin{tabular}"), "{expected}");
            for wrapped in [format!("({rule})"), format!("((/* rule */ {rule}))")] {
                let input = source(&wrapped);
                let plain = typst_to_latex(&input);
                let result = diagnostics(&input);
                assert_eq!(plain, expected, "{input}");
                assert_eq!(result.output, expected_result.output, "{input}");
                assert_eq!(table_rows(&plain), table_rows(&result.output), "{input}");
                assert_eq!(
                    result
                        .warnings
                        .iter()
                        .map(|w| &w.message)
                        .collect::<Vec<_>>(),
                    expected_result
                        .warnings
                        .iter()
                        .map(|w| &w.message)
                        .collect::<Vec<_>>(),
                    "{input}"
                );
            }
        }
    }
}

#[test]
fn none_cells_and_empty_spreads_keep_their_positions() {
    // A positional none occupies one cell; spreading none adds no arguments.
    for (cells, rows) in [
        ("[a], none, [b], [c]", vec![r"a & \\", r"b & c \\"]),
        ("[a], (none), [b], [c]", vec![r"a & \\", r"b & c \\"]),
        ("[a], ..none, [b]", vec![r"a & b \\"]),
        ("[a], ..((none)), [b]", vec![r"a & b \\"]),
        (
            "table.header([H1], none), [a], [b]",
            vec![r"H1 & \\", r"a & b \\"],
        ),
        (
            "table.header([H1], ..none, [H2]), [a], [b]",
            vec![r"H1 & H2 \\", r"a & b \\"],
        ),
        (
            "table.cell(none), [a], [b], [c]",
            vec![r"& a \\", r"b & c \\"],
        ),
        (
            "table.cell(..none), [a], [b], [c]",
            vec![r"& a \\", r"b & c \\"],
        ),
    ] {
        for columns in ["2", "tracks"] {
            let source = format!("#table(columns: {columns}, {cells}) After");
            let plain = typst_to_latex(&source);
            let result = diagnostics(&source);
            if columns == "tracks" {
                assert_eq!(plain, result.output, "{source}");
            }
            for output in [&plain, &result.output] {
                assert_eq!(table_rows(output), rows, "{source}: {output}");
                assert_eq!(output.contains("approximate"), columns == "tracks");
                assert!(!output.contains("table cells"), "{output}");
                assert!(output.ends_with("After"));
            }
        }
    }
}

#[test]
fn column_limit_covers_scalar_array_and_repeated_tracks() {
    // Alternate syntax must not bypass the guard or silently reshape a table.
    let array = format!("({},)", vec!["auto"; 1001].join(","));
    for tracks in [
        "1001",
        "+1001",
        "(1001)",
        "0x3e9",
        "(auto,) * 1001",
        "1001 * (auto,)",
        "(..((auto,) * 1001),)",
        "(..(auto, auto), ..((auto,) * 999))",
        &array,
    ] {
        for name in ["table", "grid"] {
            let source = format!("#{name}(columns: {tracks}, [kept])");
            let result = diagnostics(&source);
            let plain = typst_to_latex(&source);
            assert_eq!(plain, result.output, "{source}");
            assert!(!plain.contains("\\begin{tabular}"), "{plain}");
            assert!(plain.contains("column count 1001"), "{plain}");
            assert!(plain.contains("kept"), "{plain}");
            assert_eq!(result.warnings.len(), 1, "{:?}", result.warnings);
        }
    }
}

#[test]
fn unsupported_table_is_not_expanded_before_rejection() {
    // Evaluating a rejected table must not abort the rest of the document.
    let maximum = usize::MAX.to_string();
    for (tracks, count) in [
        ("(auto,) * 1001", "1001"),
        (maximum.as_str(), maximum.as_str()),
    ] {
        let result = diagnostics(&format!(
            "#table(columns: {tracks}, [#assert(false)]) After"
        ));
        assert!(result.output.contains("After"));
        assert!(result.output.contains("assert(false)"));
        assert_eq!(result.warnings.len(), 1, "{:?}", result.warnings);
        assert!(result.warnings[0]
            .message
            .contains(&format!("column count {count}")));
    }
}

#[test]
fn column_inference_keeps_supported_layouts() {
    // Trailing commas, nested commas and scalar lengths have different cardinalities.
    for (tracks, columns) in [
        ("2", 2),
        ("+2", 2),
        ("(auto, auto,)", 2),
        ("(calc.max(1pt, 2pt), auto)", 2),
        ("(1fr,)", 1),
        ("(+1fr)", 1),
        ("(1fr,) * 3", 3),
        ("(auto,) * +3", 3),
        ("3 * (1fr,)", 3),
        ("(..(auto, auto, auto),)", 3),
        ("(..(), auto)", 1),
        ("(..none, auto)", 1),
        ("(..(auto, ..(auto,)), auto)", 3),
        ("(..(auto,), ..(auto, auto), auto)", 4),
        ("30pt", 1),
        ("30pt / 2.0", 1),
        ("auto", 1),
    ] {
        let cells = (0..columns * 2)
            .map(|n| format!("[v{n}]"))
            .collect::<Vec<_>>()
            .join(",");
        let source = format!("#table(columns: {tracks}, {cells})");
        let plain = typst_to_latex(&source);
        let evaluated = diagnostics(&source).output;
        assert_eq!(plain, evaluated, "{source}");
        assert_eq!(
            plain.lines().next().unwrap().matches('c').count(),
            columns,
            "{source}: {plain}"
        );
        assert_eq!(
            plain.lines().filter(|line| line.ends_with(r"\\")).count(),
            2,
            "{plain}"
        );
        assert!(plain.contains(&format!("v{}", columns * 2 - 1)));
    }
    // Exactly-at-limit tables still preserve all cells.
    let cells = (0..1000)
        .map(|n| format!("[v{n}]"))
        .collect::<Vec<_>>()
        .join(",");
    let result = diagnostics(&format!("#table(columns: 1000, {cells})"));
    assert!(result.warnings.is_empty(), "{:?}", result.warnings);
    assert_eq!(
        result.output.lines().next().unwrap().matches('c').count(),
        1000
    );
    assert!(result.output.contains("v999"));
    let source = "#table([a], [b], [c], [d])";
    let plain = typst_to_latex(source);
    assert_eq!(plain, diagnostics(source).output);
    assert!(plain.starts_with("\\begin{tabular}{|c|c|}"), "{plain}");
    assert_eq!(
        plain.lines().filter(|line| line.ends_with(r"\\")).count(),
        2
    );
}

#[test]
fn evaluated_column_counts_use_the_same_limit() {
    // Variables are unknown to static inference and must be checked after expansion.
    for source in [
        "#let n = 1001; #table(columns: n, [kept]) After",
        "#let tracks = (auto,) * 1001; #grid(columns: tracks, [kept]) After",
    ] {
        let result = diagnostics(source);
        assert!(!result.output.contains("\\begin{tabular}"));
        assert!(result.output.contains("kept"));
        assert!(result.output.contains("After"));
        assert_eq!(result.warnings.len(), 1, "{:?}", result.warnings);
        assert!(result.warnings[0].message.contains("column count 1001"));
    }
}

#[test]
fn unresolved_columns_keep_known_cells_with_a_warning() {
    // Unknown widths must not hide obtainable cells or silently claim an exact layout.
    for (source, columns) in [
        ("#table(columns: tracks, [kept], [last]) After", 2),
        ("#table(columns: (..tracks, auto), [kept], [last]) After", 2),
        (
            "#let n = 1001; #table(columns: (auto,) * n, [#assert(false) kept], [last]) After",
            2,
        ),
        (
            "#table(columns: tracks, table.header([kept], [H]), table.cell[last], []) After",
            2,
        ),
        (
            "#table(columns: tracks, \"\", [kept], [last], [end]) After",
            2,
        ),
        ("#grid(columns: tracks, text[kept], [last]) After", 2),
    ] {
        let plain = typst_to_latex(source);
        let result = diagnostics(source);
        assert_eq!(plain, result.output, "{source}");
        assert!(
            plain.contains(&format!("an approximate {columns}-column layout")),
            "{plain}"
        );
        assert!(!plain.contains("layout not converted"), "{plain}");
        let table = plain.find("\\begin{tabular}").unwrap();
        let end = plain[table..].find("\\end{tabular}").unwrap() + table;
        assert!(plain[table..end].contains("kept"), "{plain}");
        assert!(plain[table..end].contains("last"), "{plain}");
        assert_eq!(
            plain[table..].lines().next().unwrap().matches('c').count(),
            columns
        );
        assert!(plain.ends_with("After"), "{plain}");
        assert_eq!(
            result
                .warnings
                .iter()
                .filter(|w| w.message.contains("approximate"))
                .count(),
            1
        );
    }
}

#[test]
fn unresolved_cells_keep_the_whole_table_as_source() {
    // A known prefix must not conceal a dropped spread, header item or cell body.
    for columns in ["tracks", "2"] {
        for (cells, recovered) in [
            ("..cells", false),
            ("[visible], ..cells", true),
            ("[visible], cell", true),
            ("table.header([visible], ..cells)", true),
            ("table.header([visible], cell)", true),
            ("table.header([visible], table.cell(cell))", true),
            ("table.cell(cell)", false),
            ("table.cell(..cells)", false),
            ("align(left, body)", false),
        ] {
            if columns == "2" && recovered {
                continue;
            }
            let table = format!("#table(columns: {columns}, {cells})");
            let source = format!("{table} After");
            let plain = typst_to_latex(&source);
            let result = diagnostics(&source);
            assert_eq!(plain, result.output, "{source}");
            assert!(!plain.contains("\\begin{tabular}"), "{plain}");
            assert!(
                plain.contains("could not determine all table cells"),
                "{plain}"
            );
            assert!(
                plain.contains(&format!("% {table}\n\\relax{{}}")),
                "{plain}"
            );
            assert!(plain.ends_with("After"));
            assert_eq!(
                result
                    .warnings
                    .iter()
                    .filter(|w| w.message.contains("could not determine all table cells"))
                    .count(),
                1
            );
        }
    }
}

#[test]
fn known_columns_keep_partial_cells_with_a_warning() {
    // Recoverable bodies before or after unknown arguments must not be discarded.
    for cells in [
        "[KEPT], ..cells, [LAST]",
        "[KEPT], missing, [LAST]",
        "[KEPT], sym.checkmark, [LAST]",
        "table.header([KEPT], ..cells), [LAST]",
        "table.cell([KEPT], ..attrs), [LAST]",
        "table.cell(..attrs)[KEPT], [LAST]",
        "table.header(table.cell(..attrs)[KEPT]), [LAST]",
    ] {
        let source = format!("#table(columns: 2, {cells}) After");
        let plain = typst_to_latex(&source);
        let result = diagnostics(&source);
        assert_eq!(plain, result.output, "{source}");
        assert_eq!(table_rows(&plain), vec![r"KEPT & LAST \\"], "{plain}");
        assert!(!plain.contains("layout not converted"), "{plain}");
        assert!(plain.contains("may be incomplete or misaligned"), "{plain}");
        assert!(plain.ends_with("After"));
        assert_eq!(
            result
                .warnings
                .iter()
                .filter(|w| w.message.contains("may be incomplete or misaligned"))
                .count(),
            1
        );
    }
}

#[test]
fn successful_evaluation_keeps_exact_dynamic_layouts() {
    // Safe fallback must neither enable evaluation in the plain API nor disable it in MiniEval.
    let source = "#let n = 3; #table(columns: n, [a], [b], [c], [d]) After";
    let plain = typst_to_latex(source);
    assert!(plain.contains("an approximate 2-column layout"), "{plain}");
    let result = diagnostics(source);
    assert!(result.warnings.is_empty(), "{:?}", result.warnings);
    assert!(
        result.output.contains("\\begin{tabular}{|c|c|c|}"),
        "{}",
        result.output
    );
    for output in [&plain, &result.output] {
        let table = &output[output.find("\\begin{tabular}").unwrap()..];
        assert!(table.contains(" a & b"), "{table}");
        assert!(table.contains(" d"), "{table}");
        assert!(output.ends_with("After"));
    }
    let source = "#let cells = ([A], [B]); #table(columns: 2, ..cells) After";
    assert!(!typst_to_latex(source).contains("\\begin{tabular}"));
    let result = diagnostics(source);
    assert!(result.warnings.is_empty(), "{:?}", result.warnings);
    assert!(result.output.contains(" A & B"), "{}", result.output);
    assert!(result.output.ends_with("After"));

    // MiniEval's existing raw and parenthesized cells must keep working.
    for value in ["`RESOLVED`", "([RESOLVED])"] {
        let source = format!("#table(columns: 2, [KEPT], {value}, [LAST]) After");
        let plain = typst_to_latex(&source);
        assert_eq!(table_rows(&plain), vec![r"KEPT & LAST \\"], "{plain}");
        assert!(plain.contains("may be incomplete or misaligned"));
        let result = diagnostics(&source);
        assert!(result.warnings.is_empty(), "{:?}", result.warnings);
        assert!(result.output.contains("RESOLVED"), "{}", result.output);
        assert!(result.output.contains("KEPT"));
        assert!(result.output.contains("LAST"));
        assert!(result.output.ends_with("After"));
    }
}

#[test]
fn nested_layout_warnings_preserve_content_and_parent() {
    // A child warning must survive, and its source comment must not consume its parent.
    let table = "#table(columns: 1001, [two  spaces], [kept])";
    for source in [
        format!("#figure[{table}] After"),
        format!("#table(columns: 2, [{table}], [After])"),
        format!("#table(columns: 2, table.cell[{table}], [After])"),
    ] {
        let plain = typst_to_latex(&source);
        assert!(
            plain.contains(&format!("% {table}\n\\relax{{}}")),
            "{plain}"
        );
        let result = diagnostics(&source);
        assert!(result.output.contains("After"), "{}", result.output);
        assert_eq!(result.warnings.len(), 1, "{:?}", result.warnings);
    }
    // Approximate layouts must also keep their warning outside nested LaTeX syntax.
    let table = "#table(columns: tracks, [INNERONE], [INNERTWO])";
    for source in [
        format!("#figure[{table}] After"),
        format!("#table(columns: 2, [{table}], [After])"),
        format!("#table(columns: 2, table.cell[{table}], [After])"),
        format!("#box[{table}] After"),
        format!("- {table}\n\nAfter"),
    ] {
        let plain = typst_to_latex(&source);
        let result = diagnostics(&source);
        assert_eq!(plain, result.output, "{source}");
        assert!(plain.contains("INNERONE & INNERTWO"), "{plain}");
        assert!(plain.contains("After"), "{plain}");
        assert_eq!(
            result
                .warnings
                .iter()
                .filter(|w| w.message.contains("approximate"))
                .count(),
            1
        );
    }
    // Discard warnings from abandoned cells, retaining warnings for earlier output.
    let source = format!("{table}\n#table(columns: tracks, [{table}], ..cells) After");
    let plain = typst_to_latex(&source);
    let result = diagnostics(&source);
    assert_eq!(plain, result.output);
    assert_eq!(plain.matches("approximate").count(), 1, "{plain}");
    assert_eq!(
        result
            .warnings
            .iter()
            .filter(|w| w.message.contains("approximate"))
            .count(),
        1,
        "{:?}",
        result.warnings
    );
    assert!(plain.contains("could not determine all table cells"));
    assert!(plain.ends_with("After"));
}

#[test]
fn column_guard_ignores_raw_text_and_shadowed_functions() {
    // A function called table need not be Typst's table, and raw code is literal.
    for source in [
        "`#table(columns: 66666666, [kept])`",
        "#let table(body, columns: 0) = body; #table(columns: 1001)[kept]",
    ] {
        let result = diagnostics(source);
        assert!(result.warnings.is_empty(), "{:?}", result.warnings);
        assert!(result.output.contains("kept"));
        assert!(!result.output.contains("supported limit"));
    }
}

#[test]
fn content_node_exhaustive_match_stays_source_compatible() {
    fn tag(node: &tylax::ContentNode) -> &'static str {
        use tylax::ContentNode;
        match node {
            ContentNode::Text(_) => "text",
            ContentNode::Space => "space",
            ContentNode::Linebreak => "linebreak",
            ContentNode::Parbreak => "parbreak",
            ContentNode::Strong(_) => "strong",
            ContentNode::Emph(_) => "emph",
            ContentNode::Raw { .. } => "raw",
            ContentNode::Math { .. } => "math",
            ContentNode::Heading { .. } => "heading",
            ContentNode::ListItem(_) => "list_item",
            ContentNode::EnumItem { .. } => "enum_item",
            ContentNode::Element { .. } => "element",
            ContentNode::Label(_) => "label",
            ContentNode::Citation { .. } => "citation",
            ContentNode::Reference { .. } => "reference",
            ContentNode::LabelDef(_) => "label_def",
            ContentNode::Bibliography { .. } => "bibliography",
            ContentNode::FuncCall { .. } => "func_call",
            ContentNode::RawSource(_) => "raw_source",
            ContentNode::State { .. } => "state",
            ContentNode::CounterDisplay { .. } => "counter_display",
        }
    }

    assert_eq!(tag(&tylax::ContentNode::Space), "space");
}

#[test]
fn smart_quotes_and_apostrophes_preserve_tex_quotes_in_all_modes() {
    let cases = [
        (
            r#"The agent's line and "quoted" text."#,
            r"The agent's line and ``quoted'' text.",
        ),
        (r#"He said:"quoted"."#, r"He said:``quoted''."),
        ("He said:'quoted'.", "He said:`quoted'."),
        (
            r#"a;"b" a,"b" a."b" a="b""#,
            r#"a;``b'' a,``b'' a.``b'' a=``b''"#,
        ),
        (
            r#"*agent*'s and *said*:"quoted""#,
            r"\textbf{agent}'s and \textbf{said}:``quoted''",
        ),
        (
            r#"5" tall and "quoted" vs "5" is a number"#,
            r"5'' tall and ``quoted'' vs ``5'' is a number",
        ),
        (r#""$f''(x)$""#, r"``$f''\left(x\right)$''"),
        ("\"unclosed\n\n\"next para\"", "``unclosed\n\n``next para''"),
        (
            "don't, students', O'Brien, and 'single' quotes.",
            "don't, students', O'Brien, and `single' quotes.",
        ),
        (
            r#""'nested'" and '"reversed"' and "" empty."#,
            "``{}`nested'{}'' and `{}``reversed''{}' and ``'' empty.",
        ),
        (
            r#""quoted" and *"bold"* and ("grouped")"#,
            r"``quoted'' and \textbf{``bold''} and (``grouped'')",
        ),
        (
            r#"A *"inside* and "outside"."#,
            r"A \textbf{``inside} and ``outside''.",
        ),
        (
            r#"A "inside and "outside"."#,
            r"A ``inside and ``outside''.",
        ),
        (r#"A "outer "inner" still""#, r"A ``outer ``inner'' still''"),
        (
            "A *'inside* and 'outside'.",
            r"A \textbf{`inside} and `outside'.",
        ),
        (
            r#"A *"inside*" and "outside"."#,
            r"A \textbf{``inside}'' and ``outside''.",
        ),
        ("= \"Title\"", "``Title''}"),
        (
            r#"Escaped \' and \" plus ’ “ ”."#,
            "Escaped ' and \" plus ’ “ ”.",
        ),
        (
            "#let q = [The agent's \"quoted\" line.]\n#q",
            "The agent's ``quoted'' line.",
        ),
    ];

    for (input, expected) in cases {
        let diag_out = typst_to_latex_with_diagnostics(input, &T2LOptions::default()).output;
        assert!(
            diag_out.contains(expected),
            "eval output mismatch for `{input}`:\nexpected: {expected}\ngot: {diag_out}"
        );
    }

    // Exercise direct AST (--no-eval) path without MiniEval preprocessing.
    for &(input, expected) in &cases[..cases.len() - 1] {
        let no_eval_out = typst_to_latex_with_options(input, &T2LOptions::default());
        assert!(
            no_eval_out.contains(expected),
            "no-eval AST mismatch for `{input}`:\nexpected: {expected}\ngot: {no_eval_out}"
        );
    }
}

#[test]
fn smart_quotes_scale_linearly_in_long_single_paragraph() {
    let pair_count = 2000usize;
    let source = std::iter::repeat_n(r#"He said:"quoted"."#, pair_count)
        .collect::<Vec<_>>()
        .join(" ");
    let expected = std::iter::repeat_n("He said:``quoted''.", pair_count)
        .collect::<Vec<_>>()
        .join(" ");

    let eval_out = typst_to_latex_with_diagnostics(&source, &T2LOptions::default()).output;
    let no_eval_out = typst_to_latex_with_options(&source, &T2LOptions::default());
    assert!(eval_out.contains(&expected), "eval long-paragraph mismatch");
    assert!(
        no_eval_out.contains(&expected),
        "no-eval long-paragraph mismatch"
    );
}

#[test]
fn smart_quote_state_does_not_leak_across_consecutive_conversions() {
    let pairs = [
        (r#"prefix "unclosed"#, r#"prefix He said:"quoted"."#),
        (r#"prefix A *"inside*"#, r#"prefix "clean"."#),
    ];

    for (first, second) in pairs {
        for _ in 0..8 {
            let _ = typst_to_latex_with_options(first, &T2LOptions::default());
            let ast_second = typst_to_latex_with_options(second, &T2LOptions::default());
            let expected = if second.contains("He said:") {
                r"prefix He said:``quoted''."
            } else {
                "prefix ``clean''."
            };
            assert!(
                ast_second.contains(expected),
                "no-eval state leaked from `{first}` into `{second}`:\n{ast_second}"
            );

            let _ = typst_to_latex_with_diagnostics(first, &T2LOptions::default());
            let eval_second =
                typst_to_latex_with_diagnostics(second, &T2LOptions::default()).output;
            assert!(
                eval_second.contains(expected),
                "eval state leaked from `{first}` into `{second}`:\n{eval_second}"
            );

            let _ = typst_to_latex(first);
            let plain_second = typst_to_latex(second);
            assert!(
                plain_second.contains(expected),
                "typst_to_latex state leaked from `{first}` into `{second}`:\n{plain_second}"
            );
        }
    }
}

#[cfg(feature = "cli")]
#[test]
fn cli_preserves_smart_quotes_in_default_and_no_eval_modes() {
    use std::io::Write;
    use std::process::{Command, Stdio};

    let input = "The agent's line and \"quoted\" text.\nHe said:\"quoted\".\nA *\"inside* and \"outside\".\n";
    for extra in [&[][..], &["--no-eval"][..]] {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_t2l"));
        cmd.args(["-d", "t2l"])
            .args(extra)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = cmd.spawn().expect("spawn t2l");
        child
            .stdin
            .take()
            .expect("stdin")
            .write_all(input.as_bytes())
            .expect("write stdin");
        let output = child.wait_with_output().expect("wait t2l");
        assert!(output.status.success(), "extra={extra:?}");
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            stdout.contains("The agent's line and ``quoted'' text.")
                && stdout.contains("He said:``quoted''.")
                && stdout.contains(r"A \textbf{``inside} and ``outside''."),
            "extra={extra:?} got:\n{stdout}"
        );
    }
}

#[test]
fn bibliography_style_maps_typst_builtin_styles_to_bibtex() {
    let dir = std::env::temp_dir().join(format!(
        "tylax-t2l-bib-style-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("after epoch")
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).expect("create temp dir");
    let bib_path = dir.join("refs.bib");
    let src_path = dir.join("in.typ");
    std::fs::write(
        &bib_path,
        "@article{smith2020, title={A Title}, author={Smith, J.}, year={2020}, journal={J}}\n",
    )
    .expect("write refs.bib");

    let cases = [
        (r#"#bibliography("refs.bib", style: "ieee")"#, "IEEEtran"),
        (r#"#bibliography("refs.bib", style: "IEEE")"#, "IEEEtran"),
        (
            r#"#bibliography("refs.bib", style: "alphanumeric")"#,
            "alpha",
        ),
        (r#"#bibliography("refs.bib", style: "apa")"#, "apalike"),
        (r#"#bibliography("refs.bib", style: "unsrt")"#, "unsrt"),
        (r#"#bibliography("refs.bib", style: plain)"#, "plain"),
        (r#"#bibliography("refs.bib")"#, "plain"),
    ];

    for (bib_decl, expected_style) in cases {
        let typst = format!(
            "As shown previously @smith2020, this holds. See also @sec-one.\n\n= One <sec-one>\n\n{bib_decl}\n"
        );
        std::fs::write(&src_path, &typst).expect("write in.typ");

        let opts_out = typst_file_to_latex_with_options(&typst, &src_path, &T2LOptions::default());
        let diag_out =
            typst_file_to_latex_with_diagnostics(&typst, &src_path, &T2LOptions::default()).output;
        let expected_cmd = format!(r"\bibliographystyle{{{expected_style}}}");
        assert!(
            opts_out.contains(&expected_cmd) && opts_out.contains(r"\cite{smith2020}"),
            "{bib_decl} opts_out:\n{opts_out}"
        );
        assert!(
            diag_out.contains(&expected_cmd) && diag_out.contains(r"\cite{smith2020}"),
            "{bib_decl} diag_out:\n{diag_out}"
        );
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(feature = "cli")]
#[test]
fn cli_bibliography_ieee_style_uses_ieeetran_in_eval_and_no_eval() {
    use std::process::Command;

    let dir = std::env::temp_dir().join(format!(
        "tylax-cli-bib-style-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("after epoch")
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).expect("create temp dir");
    let src_path = dir.join("in.typ");
    std::fs::write(
        dir.join("refs.bib"),
        "@article{smith2020, title={A Title}, author={Smith, J.}, year={2020}, journal={J}}\n",
    )
    .expect("write refs.bib");
    std::fs::write(
        &src_path,
        "As shown previously @smith2020, this holds. See also @sec-one.\n\n= One <sec-one>\n\n#bibliography(\"refs.bib\", style: \"ieee\")\n",
    )
    .expect("write in.typ");

    for extra in [&[][..], &["--no-eval"][..]] {
        let out = Command::new(env!("CARGO_BIN_EXE_t2l"))
            .arg(&src_path)
            .args(["-d", "t2l", "-f"])
            .args(extra)
            .output()
            .expect("run t2l");
        assert!(out.status.success(), "extra={extra:?}");
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            stdout.contains(r"\bibliographystyle{IEEEtran}")
                && stdout.contains(r"\bibliography{refs}")
                && stdout.contains(r"\cite{smith2020}")
                && stdout.contains(r"\ref{sec-one}"),
            "extra={extra:?} got:\n{stdout}"
        );
    }

    let _ = std::fs::remove_dir_all(&dir);
}
