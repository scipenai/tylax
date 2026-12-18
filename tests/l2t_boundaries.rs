//! Recovery and source-boundary regressions.
use tylax::{latex_document_to_typst, latex_to_typst};

#[test]
fn script_recovery_handles_comments_in_both_modes() {
    // A comment may separate a script operator from the command that panics MiTeX.
    for source in [
        "__% comment\n\\limits",
        "^^% comment\r\n\\over",
        "_% first\n^% second\n\\choose",
        "__\u{2009}\\limits",
    ] {
        latex_to_typst(source);
        latex_document_to_typst(&format!("\\begin{{document}}${source}$\\end{{document}}"));
        tylax::diagnostics::check_latex(source);
    }
}

#[test]
fn literal_code_survives_recovery_and_macro_expansion() {
    // Protect before expansion and cleanup, retaining code indentation and line endings.
    for newline in ["\n", "\r\n"] {
        let body = format!("    \\sample{newline}__\\limits{newline}% literal comment{newline}^^\\over{newline}\tcode  {newline}{newline}    done()");
        for (env, header, separator) in [
            (
                "lstlisting",
                "[language=TeX,caption={a [b]}]",
                "% tag comment\n",
            ),
            ("minted", "{tex}", " "),
            ("verbatim", "", ""),
            ("Verbatim*", "% header note\n", ""),
        ] {
            let code = format!("\\begin{separator}{{{env}}}{header}{newline}{body}{newline}\\end{separator}{{{env}}}");
            let source = format!("\\newcommand{{\\sample}}{{expanded}}\n{code}");
            for options in [tylax::L2TOptions::default(), tylax::L2TOptions::no_expand()] {
                let result = tylax::latex_to_typst_with_diagnostics_options(&source, options);
                assert!(result.output.contains(&body), "{source}: {}", result.output);
                assert!(!result.output.contains("TylaxParserLiteral"));
                if env == "Verbatim*" {
                    assert!(!result.output.contains("header note"));
                }
            }
            let output = latex_to_typst(&code);
            assert!(output.contains(&body), "{code}: {output}");
        }
    }
}

#[test]
fn header_comments_do_not_close_literal_environments() {
    // End tags in header comments are text; braces in the body remain literal.
    let body = "% literal comment\n  { \\catcode";
    for header in [
        "% example \\end{lstlisting}\n[language=TeX,caption={\\SI{1}{m}}]",
        "[language=TeX,% example \\end{lstlisting}\ncaption={\\SI{1}{m}}]",
    ] {
        for newline in ["\n", "\r\n"] {
            let source = format!(
                "\\begin{{lstlisting}}{header}\n{body}\n\\end{{lstlisting}}\nAfter \\catcode"
            )
            .replace('\n', newline);
            let body = body.replace('\n', newline);
            let output = latex_document_to_typst(&source);
            let result = tylax::latex_to_typst_with_diagnostics_options(
                &source,
                tylax::L2TOptions::default(),
            );
            assert_eq!(output, result.output);
            assert!(output.contains(&body), "{output}");
            assert!(output.contains("After"), "{output}");
            let math = latex_to_typst(&source);
            assert!(math.contains(&body), "{math}");
            assert_eq!(
                math,
                tylax::latex_math_to_typst_with_diagnostics(&source).output
            );
            assert!(math
                .chars()
                .filter(|c| !c.is_whitespace())
                .collect::<String>()
                .contains("After"));
            let report = tylax::diagnostics::check_latex(&source);
            assert_eq!(report.errors, 0, "{report:?}");
            for command in ["SI", "catcode"] {
                let diagnostics: Vec<_> = report
                    .diagnostics
                    .iter()
                    .filter(|d| d.message.contains(&format!("'\\{command}'")))
                    .collect();
                assert_eq!(diagnostics.len(), 1, "{report:?}");
                let at = if command == "SI" {
                    source.find("\\SI").unwrap()
                } else {
                    source.rfind("\\catcode").unwrap()
                };
                let line = source[..at].bytes().filter(|b| *b == b'\n').count() + 1;
                let column = at - source[..at].rfind('\n').map_or(0, |n| n + 1) + 1;
                assert_eq!(
                    (diagnostics[0].line, diagnostics[0].column),
                    (Some(line), Some(column))
                );
            }
        }
    }
}

#[test]
fn malformed_headers_cannot_capture_following_text() {
    // A closing delimiter after the environment must not complete its header.
    for (env, header, ending) in [
        ("lstlisting", "[language=TeX", "]"),
        ("minted", "[linenos", "]"),
        ("minted", "{python", "}"),
    ] {
        let source = format!("\\begin{{{env}}}{header}\nx = 1\n\\end{{{env}}}\nText{ending} more");
        for output in [latex_document_to_typst(&source), latex_to_typst(&source)] {
            let compact: String = output.chars().filter(|c| !c.is_whitespace()).collect();
            assert!(compact.contains("more"), "{source}: {output}");
            assert!(!compact.contains("Tylax"), "{source}: {output}");
        }
        tylax::diagnostics::check_latex(&source);
    }
}

#[test]
fn literal_markers_do_not_replace_user_content() {
    // User text resembling either marker namespace must survive every restoration pass.
    let mut source = String::new();
    let mut bodies = Vec::new();
    for i in 0..2 {
        let body = format!(
            "  block-{i} \u{E010}TylaxVerbatim{i}X\u{E011} \u{E010}TylaxParserLiteral{i}X\u{E011}"
        );
        source.push_str(&format!(
            "\\begin{{lstlisting}}\n{body}\n\\end{{lstlisting}}\n"
        ));
        bodies.push(body);
    }
    for output in [latex_document_to_typst(&source), latex_to_typst(&source)] {
        for body in &bodies {
            assert_eq!(output.matches(body).count(), 1, "{output}");
        }
    }
}

#[test]
fn recovered_diagnostics_use_original_positions() {
    // Recovery insertions and contracted environment tags must compose, including UTF-8/CRLF.
    for prefix in [
        "__\\limits ",
        "__% comment\n\\limits ^^\\over\n",
        "文本 __\\limits\r\n",
        "\\begin{minted}{tex}\n__\\limits\n\\end{minted}\n__\\limits\n",
    ] {
        let source = format!("{prefix}\\SI{{1}}{{m}} \\catcode");
        let report = tylax::diagnostics::check_latex(&source);
        for command in ["SI", "catcode"] {
            let at = source.find(&format!("\\{command}")).unwrap();
            let line = source[..at].bytes().filter(|b| *b == b'\n').count() + 1;
            let column = at - source[..at].rfind('\n').map_or(0, |i| i + 1) + 1;
            let diagnostic = report
                .diagnostics
                .iter()
                .find(|d| d.message.contains(&format!("'\\{command}'")))
                .unwrap();
            assert_eq!(
                (diagnostic.line, diagnostic.column),
                (Some(line), Some(column)),
                "{source}"
            );
        }
    }
}

#[test]
fn inline_literal_content_and_diagnostic_bounds_agree() {
    // Shared scanning must distinguish escaped content, starred verbs and byte offsets.
    let body = "文本 __\\limits % \\catcode { [";
    for star in ["", "*"] {
        for delimiter in ['|', '界'] {
            let source = format!("前缀 \\verb{star}{delimiter}{body}{delimiter} 后文 \\catcode");
            let output = latex_document_to_typst(&source);
            assert!(output.contains(body), "{source}: {output}");
            let report = tylax::diagnostics::check_latex(&source);
            let diagnostics: Vec<_> = report
                .diagnostics
                .iter()
                .filter(|d| d.message.contains("'\\catcode'"))
                .collect();
            assert_eq!(diagnostics.len(), 1, "{report:?}");
            assert_eq!(
                diagnostics[0].column,
                Some(source.rfind("\\catcode").unwrap() + 1)
            );
        }
    }
}

#[test]
fn text_quotes_and_at_signs_stay_text() {
    let out = latex_document_to_typst(
        "\\begin{document}He said ``hello'' to me. The `best' option. Contact jane@example.com.\\end{document}",
    );
    assert!(
        out.contains("He said \u{201C}hello\u{201D} to me."),
        "{out}"
    );
    assert!(out.contains("The \u{2018}best' option."), "{out}");
    assert!(out.contains("jane\\@example.com"), "{out}");
}

#[test]
fn at_signs_in_title_caption_and_link_text_stay_text() {
    let out = latex_document_to_typst(concat!(
        r"\title{P}\author{Jane Doe \\ jane@example.com}",
        r"\begin{document}\maketitle ",
        r"\begin{figure}\caption{Contact me@x.org and https://www.youtube.com/@creator // note}\end{figure}",
        r"\href{mailto:a@b.com}{a@b.com} ",
        r"\href{https://e.com}{the `site'} ",
        r"\href{https://www.youtube.com/@creator}{https://www.youtube.com/@creator} ",
        r"\href{https://e.com}{[0, 1)}",
        r"\end{document}",
    ));
    assert!(out.contains("jane\\@example.com]"), "{out}");
    // `#set document` takes a string, where `\@` is not a valid escape.
    assert!(out.contains("jane@example.com\","), "{out}");
    assert!(
        out.contains("Contact me\\@x.org and https://www.youtube.com/@creator /\\/ note"),
        "{out}"
    );
    assert!(
        out.contains("#link(\"mailto:a@b.com\")[a\\@b.com]"),
        "{out}"
    );
    assert!(
        out.contains("#link(\"https://e.com\")[the \u{2018}site']"),
        "{out}"
    );
    assert!(
        out.contains(
            "#link(\"https://www.youtube.com/@creator\")[https://www.youtube.com/@creator]"
        ),
        "{out}"
    );
    assert!(out.contains(r"#link("), "{out}");
    assert!(out.contains(r"[\[0, 1)]"), "{out}");
}

#[test]
fn text_quotes_and_at_signs_respect_boundaries() {
    let out = latex_document_to_typst(concat!(
        r"\begin{document}",
        r"Nested: ``He said `hi'{}'' ",
        r"Styled: ``\emph{hello}'' ",
        r"Triple: ```hi''' ",
        r"Note\footnote{Email: jane@example.com}",
        r"\end{document}",
    ));
    assert!(
        out.contains("Nested: \u{201C}He said \u{2018}hi'\u{201D}"),
        "{out}"
    );
    assert!(out.contains("Styled: \u{201C}_hello_\u{201D}"), "{out}");
    assert!(out.contains("Triple: \u{201C}\u{2018}hi\u{201D}'"), "{out}");
    assert!(
        out.contains("#footnote[Email: jane\\@example.com]"),
        "{out}"
    );

    // Braces, commands, and spaces break the `''` ligature rather than merging.
    for broken in [
        r"\begin{document}\text{a'}'\end{document}",
        r"\begin{document}\mbox{a'}'\end{document}",
        r"\begin{document}{a'}'\end{document}",
        r"\begin{document}a'\relax'b\end{document}",
        r"\begin{document}a' 'b\end{document}",
    ] {
        let converted = latex_document_to_typst(broken);
        assert!(!converted.contains('\u{201D}'), "{broken} -> {converted}");
    }

    // Math mode keeps primes and `@` untouched.
    let math_doc = latex_document_to_typst(r"\begin{document}$f''(x) + a@b$\end{document}");
    assert!(math_doc.contains("f''(x)"), "{math_doc}");
    assert!(!math_doc.contains('\u{201D}'), "{math_doc}");
    assert!(!math_doc.contains("\\@"), "{math_doc}");

    // Embedded math text blocks keep symmetric backslash escaping instead of smart quotes.
    assert_eq!(
        latex_to_typst(r"\text{``hello'' $x$}"),
        r"#text[\`\`hello'' $x$]"
    );
    assert_eq!(latex_to_typst(r"\textbf{a `b $x$}"), r"#strong[a \`b $x$]");
    assert_eq!(latex_to_typst(r"\textbf{a @b $x$}"), r"#strong[a \@b $x$]");

    // Verbatim, inline code, and URLs keep literal content; preamble `@` does not leak.
    let literal_doc = latex_document_to_typst(concat!(
        r"\documentclass{article} stray@preamble",
        "\n",
        r"\begin{document}",
        r"\verb|``a'' @b| \texttt{`a' @b} \url{https://example.com/@user}",
        r"\end{document}",
    ));
    assert!(literal_doc.contains("``a'' @b"), "{literal_doc}");
    assert!(literal_doc.contains("#raw(\"`a' @b\");"), "{literal_doc}");
    assert!(
        literal_doc.contains("#link(\"https://example.com/@user\")"),
        "{literal_doc}"
    );
    let body_start = literal_doc.find("```").unwrap();
    assert!(!literal_doc[..body_start].contains('@'), "{literal_doc}");
    assert!(!literal_doc.contains("stray"), "{literal_doc}");
    assert!(!literal_doc.contains("preamble"), "{literal_doc}");
    assert!(!literal_doc.contains("\\@"), "{literal_doc}");
}

#[test]
fn text_accents_keep_their_letter() {
    let out = latex_document_to_typst(
        "\\begin{document}Caf\\'e, \\'{e}t\\'{e}, \\`a la, h\\^otel, Schr\\\"odinger, fa\\c{c}ade, \\'{ete}.\\end{document}",
    );
    assert!(
        out.contains("Café, été, à la, hôtel, Schrödinger, façade, éte."),
        "{out}"
    );
    // Math accents are separate commands and stay accent calls.
    assert!(latex_to_typst("\\hat{x} + \\acute{e}").contains("hat(x)"));
}

#[test]
fn text_accents_on_dotless_letters_and_commands() {
    let out =
        latex_document_to_typst("\\begin{document}ma\\^{\\i}tre, na\\\"{\\i}ve.\\end{document}");
    assert!(out.contains("maître, naïve."), "{out}");
}

#[test]
fn texttt_resolves_latex_escapes() {
    let out = latex_document_to_typst(concat!(
        r"\begin{document}",
        r"Run \texttt{my\_script.py} at \texttt{50\%} from \texttt{C:\textbackslash{}tmp\textbackslash{}\_x} and \texttt{\^{}a} and \texttt{\^b}.",
        r"\begin{figure}\caption{\texttt{my\_script.py} \texttt{C:\textbackslash{}tmp}}\end{figure}",
        r"\end{document}",
    ));
    assert!(
        out.contains("Run `my_script.py` at `50%` from `C:\\tmp\\_x` and `^a` and `^b`."),
        "{out}"
    );
    assert!(out.contains("caption: [`my_script.py` `C:\\tmp`]"), "{out}");
}

#[test]
fn texttt_drops_space_after_command_words() {
    let out = latex_document_to_typst(
        "\\begin{document}\\texttt{\\textbackslash n} and \\texttt{\\textbackslash{} n} and \\texttt{\\~{}/.bashrc}.\\end{document}",
    );
    assert!(out.contains("`\\n` and `\\ n` and `~/.bashrc`."), "{out}");
}

#[test]
fn tikz_node_labels_translate_latex_and_math_in_standalone_and_document_modes() {
    let tikz = concat!(
        r"\begin{tikzpicture}",
        "\n",
        r"  \draw[->] (z) -- node[above left] {$\dfrac{\partial z}{\partial x}$} (x);",
        "\n",
        r"  \node (lbl) at (1,2) {50\% of \textbf{items} with $x = 1$ and [0, 1) at (9,9)};",
        "\n",
        r"  \node at (2,0) {\(\frac{a}{b}\)};",
        "\n",
        r"\end{tikzpicture}",
    );

    let standalone = tylax::tikz::convert_tikz_to_cetz(tikz);
    let doc = format!(
        "\\documentclass{{article}}\n\\usepackage{{tikz}}\n\\begin{{document}}\n{tikz}\n\\end{{document}}\n"
    );
    let full_doc = latex_document_to_typst(&doc);

    for out in [&standalone, &full_doc] {
        assert!(
            out.contains("[$display(frac(partial z, partial x))$]"),
            "missing converted math in:\n{out}"
        );
        assert!(
            out.contains("anchor: \"east\""),
            "missing CeTZ anchor in:\n{out}"
        );
        assert!(
            out.contains(
                r#"content((1, 2), [50% of *items* with $x = 1$ and \[0, 1) at (9,9)], name: "lbl")"#
            ),
            "missing mixed label / coordinate preservation in:\n{out}"
        );
        assert!(
            out.contains("content((2, 0), [$a/b$])"),
            "missing inline \\(\\) math conversion in:\n{out}"
        );
        assert!(
            !out.contains(r"\dfrac") && !out.contains(r"\partial") && !out.contains(r"\textbf"),
            "raw LaTeX leaked into CeTZ content in:\n{out}"
        );
    }

    // Ensure the document preamble did not leak inside any content(...) label.
    for line in full_doc
        .lines()
        .filter(|l| l.trim_start().starts_with("content("))
    {
        assert!(!line.contains("#set page"), "preamble leaked into {line}");
    }
}

#[cfg(feature = "cli")]
#[test]
fn cli_tikz_node_labels_translate_latex_in_tikz_and_document_modes() {
    use std::process::Command;

    let dir = std::env::temp_dir().join(format!(
        "tylax-cli-tikz-labels-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("after epoch")
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).expect("create temp dir");

    let tikz_src = "\\begin{tikzpicture}\n\\draw[->] (z) -- node[above left] {$\\dfrac{\\partial z}{\\partial x}$} (x);\n\\end{tikzpicture}\n";
    let tikz_path = dir.join("fig.tex");
    std::fs::write(&tikz_path, tikz_src).expect("write fig.tex");

    let tikz_out = Command::new(env!("CARGO_BIN_EXE_t2l"))
        .arg("tikz")
        .arg(&tikz_path)
        .output()
        .expect("run t2l tikz");
    assert!(tikz_out.status.success(), "{tikz_out:?}");
    let tikz_stdout = String::from_utf8_lossy(&tikz_out.stdout);
    assert!(
        tikz_stdout.contains("[$display(frac(partial z, partial x))$]")
            && !tikz_stdout.contains(r"\dfrac"),
        "t2l tikz got:\n{tikz_stdout}"
    );

    let doc_src = format!(
        "\\documentclass{{article}}\n\\usepackage{{tikz}}\n\\begin{{document}}\n{tikz_src}\\end{{document}}\n"
    );
    let doc_path = dir.join("doc.tex");
    std::fs::write(&doc_path, &doc_src).expect("write doc.tex");

    let doc_out = Command::new(env!("CARGO_BIN_EXE_t2l"))
        .arg(&doc_path)
        .args(["-d", "l2t", "-f"])
        .output()
        .expect("run t2l -d l2t");
    assert!(doc_out.status.success(), "{doc_out:?}");
    let doc_stdout = String::from_utf8_lossy(&doc_out.stdout);
    assert!(
        doc_stdout.contains("[$display(frac(partial z, partial x))$]")
            && !doc_stdout.contains(r"\dfrac"),
        "t2l -d l2t got:\n{doc_stdout}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn tikz_unicode_node_names_and_prose_slashes_remain_compilable() {
    let tikz = concat!(
        r"\begin{tikzpicture}",
        "\n",
        r"  \node (café) at (1,0) {A // B};",
        "\n",
        r"  \draw (café) -- (0,0);",
        "\n",
        r"\end{tikzpicture}",
    );
    let standalone = tylax::tikz::convert_tikz_to_cetz(tikz);
    let full_doc = latex_document_to_typst(&format!(
        "\\begin{{document}}\nProse A // B and C /// D.\n{tikz}\n\\end{{document}}\n"
    ));

    for out in [&standalone, &full_doc] {
        assert!(
            out.contains(r#"content((1, 0), [A /\/ B], name: "café")"#),
            "Unicode node name and escaped `//` missing in:\n{out}"
        );
        assert!(
            out.contains(r#"line("café", (0, 0))"#),
            "Unicode coordinate reference missing in:\n{out}"
        );
    }
    assert!(
        full_doc.contains(r"Prose A /\/ B and C /\/\/ D."),
        "prose slashes should escape `//` against Typst comments:\n{full_doc}"
    );
}

#[test]
fn tikz_texttt_labels_preserve_square_brackets() {
    let tikz = r"\begin{tikzpicture}
  \node at (0,0) {\texttt{http://example.org [a]}};
  \node at (1,0) {\texttt{a{b} [x]}};
  \node at (2,0) {\texttt{a\{b\} [x]}};
\end{tikzpicture}";
    let standalone = tylax::tikz::convert_tikz_to_cetz(tikz);
    let doc_src = format!(
        "\\begin{{document}}\n\\texttt{{http://example.org [a]}} \\texttt{{a{{b}} [x]}} \\texttt{{a\\{{b\\}} [x]}}\n{tikz}\n\\end{{document}}\n"
    );
    let full_doc = latex_document_to_typst(&doc_src);

    for out in [&standalone, &full_doc] {
        assert!(
            out.contains("content((0, 0), [`http://example.org [a]`])")
                && out.contains("content((1, 0), [`ab [x]`])")
                && out.contains("content((2, 0), [`a{b} [x]`])"),
            "\\texttt conversion mismatch in:\n{out}"
        );
    }
    assert!(
        full_doc.contains("`http://example.org [a]`")
            && full_doc.contains("`ab [x]`")
            && full_doc.contains("`a{b} [x]`"),
        "full document \\texttt mismatch:\n{full_doc}"
    );
}

#[test]
fn prose_urls_stay_clickable_while_non_url_double_slashes_escape() {
    let doc = latex_document_to_typst(concat!(
        r"\begin{document}",
        "\n",
        r"See https://example.org/path and http://example.org/a//b and https://example.org/(a)//b and https://example.org/[a]//b and https://example.org/(a[b])//c and https://example.org/(a//b) and A // B and ftp://example.org and https://example.org // note and (https://example.org)//foo and (https://example.org/(a))//b and [https://example.org/[a]]//b.",
        "\n",
        r"\end{document}",
        "\n",
    ));
    assert!(doc.contains("https://example.org/path"), "{doc}");
    assert!(doc.contains("http://example.org/a//b"), "{doc}");
    assert!(doc.contains("https://example.org/(a)//b"), "{doc}");
    assert!(doc.contains("https://example.org/[a]//b"), "{doc}");
    assert!(doc.contains("https://example.org/(a[b])//c"), "{doc}");
    assert!(doc.contains("https://example.org/(a//b)"), "{doc}");
    assert!(doc.contains(r"A /\/ B"), "{doc}");
    assert!(doc.contains(r"ftp:/\/example.org"), "{doc}");
    assert!(doc.contains(r"https://example.org /\/ note"), "{doc}");
    assert!(doc.contains(r"(https://example.org)/\/foo"), "{doc}");
    assert!(doc.contains(r"(https://example.org/(a))/\/b"), "{doc}");
    assert!(doc.contains(r"[https://example.org/[a]]/\/b"), "{doc}");
}

#[test]
fn tikz_and_prose_urls_keep_at_asterisk_and_punctuation_unescaped() {
    let tikz = r"\begin{tikzpicture}
  \node at (0,0) {https://www.youtube.com/@creator};
  \draw (0,0) -- node {https://example.org/a*b} (1,0);
  \draw (0,1) -- node {https://www.youtube.com/@creator} (1,1);
  \node at (2,0) {See https://example.org/a\_b\#sec\$1 and jane@example.com and x*y};
\end{tikzpicture}";
    let standalone = tylax::tikz::convert_tikz_to_cetz(tikz);
    let doc = latex_document_to_typst(&format!(
        "\\begin{{document}}\nProse https://www.youtube.com/@creator and https://example.org/a*b and jane@example.com.\n{tikz}\n\\end{{document}}\n"
    ));

    for out in [&standalone, &doc] {
        assert!(
            out.contains("content((0, 0), [https://www.youtube.com/@creator])"),
            "standalone/doc \\node URL lost @:\n{out}"
        );
        assert!(
            out.contains("content((0, 0), [https://example.org/a*b])"),
            "standalone/doc \\draw node URL lost *:\n{out}"
        );
        assert!(
            out.contains("content((0, 1), [https://www.youtube.com/@creator])"),
            "standalone/doc \\draw node URL lost @:\n{out}"
        );
        assert!(
            out.contains(
                r"content((2, 0), [See https://example.org/a_b#sec$1 and jane\@example.com and x\*y])"
            ),
            "escaped URL punctuation or trailing prose escaping wrong:\n{out}"
        );
    }
    assert!(
        doc.contains(
            r"Prose https://www.youtube.com/@creator and https://example.org/a*b and jane\@example.com."
        ),
        "prose URL @ or * wrong:\n{doc}"
    );
}

#[test]
fn repeated_double_slashes_without_spaces_scale_linearly() {
    let body = "a//".repeat(2000);
    let doc = latex_document_to_typst(&format!("\\begin{{document}}\n{body}\n\\end{{document}}\n"));
    let expected = "a/\\/".repeat(2000);
    assert!(
        doc.contains(&expected),
        "unexpected repeated-slash conversion"
    );
}

#[test]
fn repeated_headings_and_subbuffers_do_not_leak_prose_url_state() {
    let mut sections = String::from("\\begin{document}\n");
    for _ in 0..80 {
        sections.push_str("\\section*{https://www.youtube.com/@creator}\n");
        sections.push_str("\\section*{abcdefghwww.youtube.com/@creator//tail}\n");
        sections.push_str("\\section{https://www.youtube.com/@creator}\n");
        sections.push_str("\\section{abcdefghwww.youtube.com/@creator//tail}\n");
    }
    sections.push_str("\\subsection*{https://www.youtube.com/@creator}\n");
    sections.push_str("\\subsection*{abcdefghwww.youtube.com/@creator//tail}\n");
    sections.push_str("\\textbf{https://www.youtube.com/@creator} \\textbf{abcdefghwww.youtube.com/@creator//tail}\n");
    sections.push_str("\\begin{figure}https://www.youtube.com/@creator\\end{figure}\n");
    sections.push_str("\\begin{figure}abcdefghwww.youtube.com/@creator//tail\\end{figure}\n");
    sections.push_str("\\end{document}\n");

    let doc = latex_document_to_typst(&sections);
    let expected_url = "https://www.youtube.com/@creator";
    let expected_plain = r"abcdefghwww.youtube.com/\@creator/\/tail";

    assert_eq!(doc.matches(expected_url).count(), 163, "{doc}");
    assert_eq!(doc.matches(expected_plain).count(), 163, "{doc}");
    assert!(!doc.contains("@creator//tail"), "{doc}");
    assert!(!doc.contains("abcdefghwww.youtube.com/@creator"), "{doc}");
}

#[test]
fn reused_converter_and_closing_quotes_keep_url_tracking_isolated() {
    let mut converter = tylax::LatexConverter::new();
    for _ in 0..80 {
        let url_doc = converter.convert_document(
            "\\begin{document}\nhttps://www.youtube.com/@creator\n\\end{document}\n",
        );
        assert!(
            url_doc.contains("https://www.youtube.com/@creator"),
            "{url_doc}"
        );

        let plain_doc = converter.convert_document(
            "\\begin{document}\nabcdefghwww.youtube.com/@creator//tail\n\\end{document}\n",
        );
        assert!(
            plain_doc.contains(r"abcdefghwww.youtube.com/\@creator/\/tail"),
            "{plain_doc}"
        );
        assert!(!plain_doc.contains("@creator//tail"), "{plain_doc}");
    }

    let quotes_and_url = format!(
        "\\begin{{document}}\n{} https://www.youtube.com/@creator and a//b\n\\end{{document}}\n",
        "a''".repeat(2000)
    );
    let converted = latex_document_to_typst(&quotes_and_url);
    assert!(
        converted.contains("https://www.youtube.com/@creator and a/\\/b"),
        "{converted}"
    );
}

#[test]
fn formatted_urls_do_not_absorb_closing_strong_or_emph_delimiters() {
    let tikz = r"\begin{tikzpicture}
  \node at (0,0) {\textbf{https://example.org/path}};
  \node at (1,0) {\emph{https://example.org/path}};
\end{tikzpicture}";
    let standalone_tikz = tylax::tikz::convert_tikz_to_cetz(tikz);
    assert!(
        standalone_tikz.contains("content((0, 0), [#strong[https://example.org/path];])")
            && standalone_tikz.contains("content((1, 0), [#emph[https://example.org/path];])"),
        "standalone TikZ formatted URL mismatch:\n{standalone_tikz}"
    );

    let doc = latex_document_to_typst(&format!(
        concat!(
            r"\begin{{document}}",
            "\n",
            r"Plain \textbf{{hello}} and \emph{{world}}.",
            "\n",
            r"A \textbf{{https://example.org/path}} B \emph{{https://example.org/path}} C \textit{{https://example.org/path}}.",
            "\n",
            r"D \textbf{{See https://example.org/path}} E \emph{{https://example.org/a\_b}} F \textbf{{https://example.org/a*b}} G \textbf{{https://www.youtube.com/@creator}}.",
            "\n",
            r"H \textbf{{https://example.org/path}}(x) I \textbf{{https://example.org/path}}[y] J \textbf{{https://example.org/path}}; next K \textbf{{https://example.org/path}}//tail.",
            "\n",
            r"L \emph{{\textbf{{https://example.org/path}}}}.",
            "\n",
            r"\subparagraph{{https://example.org/path}}",
            "\n",
            r"\subparagraph*{{https://example.org/path}}",
            "\n",
            r"\begin{{theorem}}See https://example.org/path\end{{theorem}}",
            "\n",
            r"\begin{{figure}}\caption{{\textbf{{https://example.org/path}} and \emph{{https://example.org/path}}}}\end{{figure}}",
            "\n",
            "{tikz}\n",
            r"\end{{document}}",
            "\n",
        ),
        tikz = tikz
    ));

    assert!(doc.contains("Plain *hello* and _world_."), "{doc}");
    assert!(
        doc.contains("A #strong[https://example.org/path]; B #emph[https://example.org/path]; C #emph[https://example.org/path];."),
        "{doc}"
    );
    assert!(
        doc.contains("D #strong[See https://example.org/path]; E #emph[https://example.org/a_b]; F #strong[https://example.org/a*b]; G #strong[https://www.youtube.com/@creator];."),
        "{doc}"
    );
    assert!(
        doc.contains("H #strong[https://example.org/path];(x) I #strong[https://example.org/path];[y] J #strong[https://example.org/path];; next K #strong[https://example.org/path];/\\/tail."),
        "{doc}"
    );
    assert!(
        doc.contains("L _#strong[https://example.org/path];_."),
        "{doc}"
    );
    assert_eq!(
        doc.matches("#emph[https://example.org/path];").count(),
        6,
        "{doc}"
    );
    assert!(
        doc.contains("#emph[See https://example.org/path];"),
        "{doc}"
    );
    assert!(
        doc.contains(
            "caption: [#strong[https://example.org/path]; and #emph[https://example.org/path];]"
        ),
        "{doc}"
    );
    assert!(
        doc.contains("content((0, 0), [#strong[https://example.org/path];])")
            && doc.contains("content((1, 0), [#emph[https://example.org/path];])"),
        "{doc}"
    );
    assert!(!doc.contains("*https://example.org"), "{doc}");
    assert!(!doc.contains("_https://example.org"), "{doc}");
    assert!(!doc.contains("https://example.org/path*"), "{doc}");
    assert!(!doc.contains("https://example.org/path_"), "{doc}");
}

#[test]
fn title_and_caption_handle_texttt_backticks_paths_and_accents() {
    let doc = latex_document_to_typst(concat!(
        r#"\title{Path \texttt{C:\textbackslash{}tmp} and C:\textbackslash{}bin -- Caf\'e, h\^otel, na\"{\i}ve, fa\c{c}ade}"#,
        "\n",
        r#"\begin{document}\maketitle"#,
        "\n",
        r#"\begin{figure}\caption{Run \texttt{a`b} now; \texttt{my\_script.py}; Caf\'e, \'{e}t\'{e}, ma\^{\i}tre, fa\c{c}ade, \'{ete}}\end{figure}"#,
        "\n",
        r#"\end{document}"#,
    ));
    assert!(
        doc.contains("title: \"Path C:\\\\tmp and C:\\\\bin -- Café, hôtel, naïve, façade\","),
        "unexpected PDF metadata title:\n{doc}"
    );
    assert!(doc.contains(r"`C:\tmp`"), "{doc}");
    assert!(doc.contains(r"C:\\bin"), "{doc}");
    assert!(
        doc.contains("Café, hôtel, naïve, façade"),
        "missing accents in title block:\n{doc}"
    );
    assert!(
        doc.contains(
            "caption: [Run #raw(\"a`b\"); now; `my_script.py`; Café, été, maître, façade, éte]"
        ),
        "unexpected caption conversion:\n{doc}"
    );
}
