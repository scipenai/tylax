//! Tests for integer registers, `\numexpr`, `\ifnum`/`\ifcase`, and LaTeX counters.

use tylax::core::latex2typst::engine::{
    detokenize, expand_latex, expand_latex_with_warnings, tokenize, Engine, EngineWarning, MacroDb,
};
use tylax::{
    latex_document_to_typst, latex_document_to_typst_with_options, latex_to_typst,
    latex_to_typst_with_diagnostics_options, L2TOptions, PreambleMode,
};

fn expand_trimmed(input: &str) -> String {
    expand_latex(input).trim().to_string()
}

fn compact(input: &str) -> String {
    expand_latex(input)
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect()
}

#[test]
fn newcount_assign_with_and_without_equals_and_the() {
    assert_eq!(compact(r"\newcount\n \n=42 \the\n"), "42");
    assert_eq!(compact(r"\newcount\n \n 42 \the\n"), "42");
    assert_eq!(compact(r"\newcount\n \n=-17 \the\n"), "-17");
    assert_eq!(compact(r"\newcount\n \n --9 \the\n"), "9");
    assert_eq!(compact(r"\newcount\n \n +-8 \the\n"), "-8");
}

#[test]
fn numbered_count_registers_work() {
    assert_eq!(
        compact(r"\count0=7 \count1 13 \the\count0,\the\count1"),
        "7,13"
    );
    assert_eq!(compact(r"\count0=5 \advance\count0 by 4 \the\count0"), "9");
}

#[test]
fn number_radix_and_alphabetic_constants() {
    assert_eq!(compact(r"\newcount\n \n=42 \number\n"), "42");
    assert_eq!(compact(r"\number'10"), "8");
    assert_eq!(compact(r#"\number"FF"#), "255");
    assert_eq!(compact(r#"\number-"1A"#), "-26");
    assert_eq!(compact(r"\number`A"), "65");
    assert_eq!(compact(r"\number`\a"), "97");
    assert_eq!(compact(r"\number`\%"), "37");
    assert_eq!(compact(r"\number-`A"), "-65");
}

#[test]
fn romannumeral_formatting_and_non_positive_edge_cases() {
    assert_eq!(compact(r"\romannumeral 1994"), "mcmxciv");
    assert_eq!(compact(r"\newcount\n \n=14 \romannumeral\n"), "xiv");
    assert_eq!(compact(r"X\romannumeral 0 Y"), "XY");
    assert_eq!(compact(r"X\romannumeral -5 Y"), "XY");
}

#[test]
fn advance_multiply_and_divide_with_and_without_by() {
    assert_eq!(compact(r"\newcount\n \n=10 \advance\n by 5 \the\n"), "15");
    assert_eq!(compact(r"\newcount\n \n=10 \advance\n -3 \the\n"), "7");
    assert_eq!(compact(r"\newcount\n \n=10 \advance\n BY 4 \the\n"), "14");
    assert_eq!(compact(r"\newcount\n \n=6 \multiply\n by -3 \the\n"), "-18");
    assert_eq!(compact(r"\newcount\n \n=-5 \divide\n by 2 \the\n"), "-2");
    assert_eq!(compact(r"\newcount\n \n=7 \divide\n 2 \the\n"), "3");
    // Division by zero does not panic and leaves the register unchanged.
    assert_eq!(compact(r"\newcount\n \n=7 \divide\n by 0 \the\n"), "7");
}

#[test]
fn group_and_begingroup_scoping_restores_local_changes() {
    assert_eq!(compact(r"\newcount\n \n=1 {\n=99 \the\n} \the\n"), "{99}1");
    assert_eq!(
        compact(r"\newcount\n \n=1 \begingroup \n=42 \the\n \endgroup \the\n"),
        r"\begingroup42\endgroup1"
    );
    assert_eq!(
        compact(r"\newcount\n \n=5 {\n=10 {\n=20 \the\n}\the\n}\the\n"),
        "{{20}10}5"
    );
}

#[test]
fn environment_scoping_restores_non_global_register_changes() {
    let builtin_env =
        expand_latex(r"\newcount\n \n=1 \begin{center}\n=99 A\the\n\end{center} B\the\n");
    assert!(
        builtin_env.contains("A99") && builtin_env.contains("B1"),
        "expected built-in env to restore register: {builtin_env}"
    );

    let custom_env = expand_latex(
        r"\newcount\n \n=2 \newenvironment{boxenv}{}{\relax}\begin{boxenv}\n=88 X\the\n\end{boxenv} Y\the\n",
    );
    assert!(
        custom_env.contains("X88") && custom_env.contains("Y2"),
        "expected custom env to restore register: {custom_env}"
    );
}

#[test]
fn global_prefix_persists_and_clears_inner_shadow() {
    assert_eq!(
        compact(r"\newcount\n \n=10 {\n=1 \global\n=2 \the\n}\the\n"),
        "{2}2"
    );
    assert_eq!(
        compact(r"\newcount\n \n=10 {\n=1 \global\advance\n by 5 \the\n}\the\n"),
        "{6}6"
    );
    assert_eq!(compact(r"{\newcount\n \global\n=77} \the\n"), "{}77");
}

#[test]
fn numexpr_precedence_parentheses_and_rounding() {
    assert_eq!(compact(r"\the\numexpr 1+2*3\relax"), "7");
    assert_eq!(compact(r"\the\numexpr (1+2)*3\relax"), "9");
    assert_eq!(compact(r"\the\numexpr -(2+3)\relax"), "-5");
    // e-TeX rounds ties away from zero:
    assert_eq!(compact(r"\the\numexpr 5/2\relax"), "3");
    assert_eq!(compact(r"\the\numexpr -5/2\relax"), "-3");
    assert_eq!(compact(r"\the\numexpr 7/2\relax"), "4");
    assert_eq!(compact(r"\the\numexpr 1/3\relax"), "0");
    assert_eq!(compact(r"\the\numexpr 2/3\relax"), "1");
    // Terminates cleanly without `\relax` and reads registers:
    assert_eq!(
        expand_trimmed(r"\newcount\a \a=4 \the\numexpr \a*2+1 next"),
        "9next"
    );
    // Constant eats its one optional trailing space, while parenthesized factor keeps outer ` )`:
    assert_eq!(expand_trimmed(r"\the\numexpr 1+2 ) ok"), "3) ok");
    assert_eq!(expand_trimmed(r"\the\numexpr (1+2) ) ok"), "3 ) ok");
}

#[test]
fn numexpr_division_by_zero_does_not_panic() {
    let out = expand_trimmed(r"before \the\numexpr 10/0\relax after");
    assert!(out.contains("before") && out.contains("after"), "{out}");
}

#[test]
fn ifnum_comparisons_and_terminators() {
    assert_eq!(
        compact(r"\newcount\n \n=5 \ifnum\n=5 yes\else no\fi"),
        "yes"
    );
    assert_eq!(compact(r"\newcount\n \n=5 \ifnum\n<10 lt\else ge\fi"), "lt");
    assert_eq!(compact(r"\newcount\n \n=5 \ifnum\n>10 gt\else le\fi"), "le");
    // `\else` and `\fi` end a number directly without a space:
    assert_eq!(compact(r"\newcount\n \n=2 \ifnum\n=1yes\else no\fi"), "no");
    assert_eq!(compact(r"\newcount\n \n=1 \ifnum\n=1\else no\fi"), "");
    assert_eq!(compact(r"\newcount\n \n=1 \ifnum\n=1\fi done"), "done");
    // Negatives and `\numexpr`:
    assert_eq!(compact(r"\ifnum\numexpr 1+2\relax=3ok\else bad\fi"), "ok");
    assert_eq!(compact(r"\ifnum\numexpr 2+3=5ok\else bad\fi"), "ok");
}

#[test]
fn ifnum_expands_macros_while_reading_numbers() {
    assert_eq!(
        compact(r"\def\one{1}\newcount\n \n=1 \ifnum\n=\one ok\else bad\fi"),
        "ok"
    );
    assert_eq!(compact(r"\ifnum\iftrue 2\else 3\fi=2yes\else no\fi"), "yes");
    assert_eq!(
        compact(r"\def\inner{\iftrue 4\else 9\fi}\ifnum\inner=4 match\else miss\fi"),
        "match"
    );
}

#[test]
fn ifcase_selection_or_else_and_empty_branches() {
    let tpl = |n: i32| format!(r"\ifcase {n} zero\or one\or two\else other\fi");
    assert_eq!(compact(&tpl(0)), "zero");
    assert_eq!(compact(&tpl(1)), "one");
    assert_eq!(compact(&tpl(2)), "two");
    assert_eq!(compact(&tpl(3)), "other");
    assert_eq!(compact(&tpl(-1)), "other");
    // Number ends at `\or`:
    assert_eq!(
        compact(r"\newcount\n \n=1 \ifcase\n\or hit\else miss\fi"),
        "hit"
    );
    // Empty matched case does not fall through into `\else`:
    assert_eq!(compact(r"\ifcase 1 zero\or \else fallback\fi"), "");
    // No `\else` branch:
    assert_eq!(compact(r"\ifcase 5 zero\or one\fi done"), "done");
}

#[test]
fn nested_ifnum_and_ifcase_conditionals() {
    let tex = r"\newcount\a \newcount\b \a=2 \b=0 \ifcase\a A\or B\or \ifnum\b=0 HIT\else MISS\fi\else DEF\fi";
    assert_eq!(compact(tex), "HIT");

    let skipped = r"\newcount\a \a=1 \ifnum\a=0 \ifnum\a=1 BAD\else BAD2\fi \else GOOD\fi";
    assert_eq!(compact(skipped), "GOOD");
}

#[test]
fn latex_counters_and_reset_hierarchies() {
    let tex = r"
\newcounter{sec}
\newcounter{sub}[sec]
\stepcounter{sec}\stepcounter{sub}\stepcounter{sub}
(\thesec,\thesub)
\stepcounter{sec}
(\thesec,\thesub)
";
    assert_eq!(compact(tex), "(1,2)(2,0)");

    // Transitive reset across three levels (part -> sec -> subsub):
    let transitive = r"
\newcounter{partc}
\newcounter{secc}[partc]
\newcounter{subc}[secc]
\stepcounter{partc}\stepcounter{secc}\stepcounter{subc}
\arabic{partc}.\arabic{secc}.\arabic{subc}
\stepcounter{partc}
/\arabic{partc}.\arabic{secc}.\arabic{subc}
";
    assert_eq!(compact(transitive), "1.1.1/2.0.0");
}

#[test]
fn setcounter_addtocounter_refstepcounter_and_formats() {
    let tex = r"
\newcounter{c}
\setcounter{c}{4}
\addtocounter{c}{\numexpr\value{c}+1\relax}
\arabic{c}-\roman{c}-\Roman{c}-\alph{c}-\Alph{c}
\refstepcounter{c}
-\thec
";
    assert_eq!(compact(tex), "9-ix-IX-i-I-10");
}

#[test]
fn custom_the_counter_format_and_global_counter_persistence() {
    let tex = r"
\newcounter{chap}
\newcounter{thm}[chap]
\renewcommand{\thethm}{\thechap.\arabic{thm}}
\stepcounter{chap}
{\setcounter{thm}{3} \thethm}
\stepcounter{thm}
\thethm
";
    assert_eq!(compact(tex), "{1.3}1.4");
}

#[test]
fn standard_latex_counters_and_unknown_counter_preservation() {
    assert_eq!(
        compact(r"\setcounter{section}{3}\stepcounter{section}\thesection"),
        "4"
    );
    assert_eq!(compact(r"\arabic{equation}"), "0");
    // Unregistered non-standard commands should remain untouched instead of disappearing.
    let unknown = expand_latex(r"\arabic{undeclaredxyz} \value{undeclaredxyz}");
    assert!(
        unknown.contains(r"\arabic{undeclaredxyz}") && unknown.contains(r"\value{undeclaredxyz}"),
        "expected unknown counter commands to stay untouched: {unknown}"
    );
}

#[test]
fn edef_expandafter_and_csname_interop() {
    assert_eq!(
        compact(r"\newcount\n \n=7 \edef\snap{\the\n}\n=99 \snap/\the\n"),
        "7/99"
    );
    assert_eq!(
        compact(r"\def\wrap#1{[#1]}\newcount\n \n=5 \expandafter\wrap\expandafter{\the\n}"),
        "[5]"
    );
    assert_eq!(
        compact(r"\newcounter{item}\setcounter{item}{12}\the\csname c@item\endcsname"),
        "12"
    );
}

#[test]
fn max_tokens_rollback_restores_local_and_global_registers() {
    let mut engine = Engine::new().with_max_depth(8).with_max_tokens(20);
    let tex = r"
\newcount\n
\n=5
\def\boom#1{\n=1 \global\n=99 \boom{#1#1}}
\boom{x}
 AFTER:\the\n
";
    let out = engine.process(tokenize(tex));
    let warnings = engine.take_structured_warnings();
    let text = detokenize(&out);
    assert!(
        warnings
            .iter()
            .any(|w| matches!(w, EngineWarning::TokenLimitExceeded { .. })),
        "expected token limit warning: {warnings:?}"
    );
    assert!(
        text.contains("AFTER:5"),
        "expected rollback to restore global register to 5: {text}"
    );
}

#[test]
fn runaway_recursion_inside_ifnum_and_numexpr_terminates_safely() {
    let result =
        expand_latex_with_warnings(r"\def\bad{\bad}\ifnum\bad=1 YES\else NO\fi DONE", false);
    assert!(result.output.contains("DONE"), "output: {}", result.output);

    let result2 =
        expand_latex_with_warnings(r"\def\bad{\bad}\the\numexpr 1+\bad\relax SAFE", false);
    assert!(
        result2.output.contains("SAFE"),
        "output: {}",
        result2.output
    );
}

#[test]
fn engine_and_macro_db_remain_send_and_sync() {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<Engine>();
    assert_send_sync::<MacroDb>();
}

#[test]
fn latex_document_conversion_evaluates_counters_and_registers() {
    let doc = r#"
\documentclass{article}
\newcount\total
\total=10
\advance\total by \numexpr 2*3+1\relax
\newcounter{stepno}
\stepcounter{stepno}
\begin{document}
Total is \the\total{} at step \thestepno.
\ifnum\total>15
High value (\romannumeral 4).
\else
Low value.
\fi
\end{document}
"#;
    let typst = latex_document_to_typst(doc);
    assert!(typst.contains("17"), "expected 17 in Typst output: {typst}");
    assert!(
        typst.contains("1"),
        "expected stepno 1 in Typst output: {typst}"
    );
    assert!(
        typst.contains("High value (iv)"),
        "expected conditional branch in Typst output: {typst}"
    );
    assert!(
        !typst.contains("Low value"),
        "false branch must not appear: {typst}"
    );
}

fn compile_typst_with_pdftotext(
    name: &str,
    typst_src: &str,
    extra_arg: Option<&str>,
) -> Option<String> {
    use std::fs;
    use std::process::Command;
    use std::time::{SystemTime, UNIX_EPOCH};

    if Command::new("typst").arg("--version").output().is_err()
        || Command::new("pdftotext").arg("-v").output().is_err()
    {
        return None;
    }

    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("{name}_{}_{}", std::process::id(), nanos));
    fs::create_dir_all(&dir).expect("create temp dir");
    let typ_path = dir.join("doc.typ");
    let pdf_path = dir.join("doc.pdf");
    fs::write(&typ_path, typst_src).expect("write .typ");

    let compile_out = Command::new("typst")
        .arg("compile")
        .arg(&typ_path)
        .arg(&pdf_path)
        .output()
        .expect("run typst compile");
    if !compile_out.status.success() {
        let stderr = String::from_utf8_lossy(&compile_out.stderr).into_owned();
        let _ = fs::remove_dir_all(&dir);
        panic!("typst compile failed:\n{stderr}\n--- typst source ---\n{typst_src}");
    }

    let mut cmd = Command::new("pdftotext");
    if let Some(arg) = extra_arg {
        cmd.arg(arg);
    }
    let text_out = cmd.arg(&pdf_path).arg("-").output().expect("run pdftotext");
    let _ = fs::remove_dir_all(&dir);
    assert!(text_out.status.success(), "pdftotext failed");
    Some(String::from_utf8_lossy(&text_out.stdout).into_owned())
}

fn compile_typst_to_text(name: &str, typst_src: &str) -> Option<String> {
    compile_typst_with_pdftotext(name, typst_src, None)
}

fn compile_typst_to_bbox(name: &str, typst_src: &str) -> Option<String> {
    compile_typst_with_pdftotext(name, typst_src, Some("-bbox"))
}

#[test]
fn setcounter_section_matches_heading_and_thesection_in_pdf() {
    let doc = r#"
\documentclass{article}
\begin{document}
\setcounter{section}{4}
\section{Example}
Current section is \thesection.
\end{document}
"#;
    let typst = latex_document_to_typst(doc);
    assert!(
        typst.contains("#counter(heading).update("),
        "expected Typst heading counter update: {typst}"
    );
    assert!(typst.contains("= Example"), "expected heading: {typst}");
    assert!(
        typst.contains("Current section is 5."),
        "expected \\thesection == 5: {typst}"
    );

    if let Some(pdf_text) = compile_typst_to_text("tylax_setcounter_section", &typst) {
        assert!(
            pdf_text.contains("5. Example"),
            "expected heading `5. Example` in PDF text:\n{pdf_text}\n--- typst ---\n{typst}"
        );
        assert!(
            pdf_text.contains("Current section is 5."),
            "expected `Current section is 5.` in PDF text:\n{pdf_text}"
        );
    }
}

#[test]
fn preamble_setcounter_addtocounter_stepcounter_and_starred_sections() {
    let doc = r#"
\documentclass{article}
\setcounter{section}{4}
\begin{document}
\section{One}
After One: \thesection.
\addtocounter{section}{2}
\section{Two}
After Two: \thesection.
\section*{Unnumbered}
After Star: \thesection.
\stepcounter{section}
\section{Three}
After Three: \thesection.
\end{document}
"#;
    let typst = latex_document_to_typst(doc);
    assert!(typst.contains("After One: 5."), "{typst}");
    assert!(typst.contains("After Two: 8."), "{typst}");
    assert!(typst.contains("After Star: 8."), "{typst}");
    assert!(typst.contains("After Three: 10."), "{typst}");

    if let Some(pdf_text) = compile_typst_to_text("tylax_preamble_addto_step", &typst) {
        assert!(pdf_text.contains("5. One"), "{pdf_text}");
        assert!(pdf_text.contains("After One: 5."), "{pdf_text}");
        assert!(pdf_text.contains("8. Two"), "{pdf_text}");
        assert!(pdf_text.contains("After Two: 8."), "{pdf_text}");
        assert!(pdf_text.contains("Unnumbered"), "{pdf_text}");
        assert!(pdf_text.contains("After Star: 8."), "{pdf_text}");
        assert!(pdf_text.contains("10. Three"), "{pdf_text}");
        assert!(pdf_text.contains("After Three: 10."), "{pdf_text}");
    }
}

#[test]
fn nested_subsection_report_chapter_appendix_and_part_sync() {
    let sub_doc = r#"
\documentclass{article}
\begin{document}
\setcounter{section}{2}
\section{Main}
\setcounter{subsection}{2}
\subsection{Sub}
Ref is \thesubsection.
\appendix
\section{AppendixTopic}
App is \thesection.
\setcounter{part}{2}
\part{ClosingPart}
Part is \thepart.
\end{document}
"#;
    let sub_typst = latex_document_to_typst(sub_doc);
    assert!(sub_typst.contains("Ref is 3.3."), "{sub_typst}");
    assert!(sub_typst.contains("App is A."), "{sub_typst}");
    assert!(sub_typst.contains("Part III"), "{sub_typst}");
    assert!(sub_typst.contains("Part is III."), "{sub_typst}");

    if let Some(pdf_text) = compile_typst_to_text("tylax_sub_app_part", &sub_typst) {
        assert!(pdf_text.contains("3. Main"), "{pdf_text}");
        assert!(pdf_text.contains("3.3. Sub"), "{pdf_text}");
        assert!(pdf_text.contains("Ref is 3.3."), "{pdf_text}");
        assert!(pdf_text.contains("A. AppendixTopic"), "{pdf_text}");
        assert!(pdf_text.contains("App is A."), "{pdf_text}");
        assert!(pdf_text.contains("Part III"), "{pdf_text}");
        assert!(pdf_text.contains("Part is III."), "{pdf_text}");
    }

    let report_doc = r#"
\documentclass{report}
\begin{document}
\setcounter{chapter}{2}
\chapter{ChapTitle}
\setcounter{section}{4}
\section{SecTitle}
Chap is \thechapter, Sec is \thesection.
\end{document}
"#;
    let report_typst = latex_document_to_typst(report_doc);
    assert!(
        report_typst.contains("Chap is 3, Sec is 3.5."),
        "{report_typst}"
    );
    if let Some(pdf_text) = compile_typst_to_text("tylax_report_chapter_sec", &report_typst) {
        assert!(pdf_text.contains("3 ChapTitle"), "{pdf_text}");
        assert!(pdf_text.contains("3.5 SecTitle"), "{pdf_text}");
        assert!(pdf_text.contains("Chap is 3, Sec is 3.5."), "{pdf_text}");
    }
}

#[test]
fn equation_figure_and_table_counters_sync_with_typst_pdf() {
    let doc = r#"
\documentclass{article}
\begin{document}
\setcounter{equation}{9}
\begin{equation}
x = 1
\end{equation}
Eq is \theequation.

\setcounter{figure}{3}
\begin{figure}
Plain box
\caption{Plot}
\end{figure}
Fig is \thefigure.

\setcounter{table}{2}
\begin{table}
\caption{Grid}
\begin{tabular}{c}
Cell
\end{tabular}
\end{table}
Tab is \thetable.
\end{document}
"#;
    let typst = latex_document_to_typst(doc);
    assert!(typst.contains("Eq is 10."), "{typst}");
    assert!(typst.contains("Fig is 4."), "{typst}");
    assert!(typst.contains("Tab is 3."), "{typst}");

    if let Some(pdf_text) = compile_typst_to_text("tylax_eq_fig_tab", &typst) {
        assert!(pdf_text.contains("(10)"), "{pdf_text}");
        assert!(pdf_text.contains("Eq is 10."), "{pdf_text}");
        assert!(pdf_text.contains("Figure 4"), "{pdf_text}");
        assert!(pdf_text.contains("Fig is 4."), "{pdf_text}");
        assert!(pdf_text.contains("Table 3"), "{pdf_text}");
        assert!(pdf_text.contains("Tab is 3."), "{pdf_text}");
    }
}

#[test]
fn pure_expand_latex_has_no_sync_markers_and_renewcommand_wins_and_rollback() {
    let expanded = expand_latex(r"\setcounter{section}{4}\section{Example} \thesection");
    assert!(
        !expanded.contains("tylaxsetcounter") && !expanded.contains("tylaxstepcounter"),
        "expand_latex must stay pure without converter markers: {expanded}"
    );
    assert!(
        expanded.contains(r"\section{Example} 5"),
        "expected stepped section in \\thesection: {expanded}"
    );

    let custom_the =
        expand_latex(r"\renewcommand{\thesection}{S-\arabic{section}}\section{One}\thesection");
    assert!(
        custom_the.contains("S-1"),
        "user \\renewcommand{{\\thesection}} must take precedence: {custom_the}"
    );

    let mut engine = Engine::new().with_max_depth(8).with_max_tokens(20);
    let tex = r"
\setcounter{section}{2}
\def\boom#1{\documentclass{report}\setcounter{section}{99}\section{X}\boom{#1#1}}
\boom{x}
 AFTER:\thesection
";
    let out = engine.process(tokenize(tex));
    let warnings = engine.take_structured_warnings();
    let text = detokenize(&out);
    assert!(
        warnings
            .iter()
            .any(|w| matches!(w, EngineWarning::TokenLimitExceeded { .. })),
        "expected token limit warning: {warnings:?}"
    );
    assert!(
        text.contains("AFTER:2"),
        "expected rollback to restore section counter 2: {text}"
    );
    // Confirm `has_chapters` was also rolled back (`report` was only inside the undone expansion),
    // so `\thesection` remains `2` rather than `0.2`.
    let follow = engine.process(tokenize(r"\section{Next}\thesection"));
    let follow_text = detokenize(&follow);
    assert!(
        follow_text.contains(r"\section{Next}3") || follow_text.contains(r"\section{Next} 3"),
        "expected article-style section 3 after rollback of report documentclass: {follow_text}"
    );
}

#[test]
fn local_group_count_assignment_restores_typst_heading_counter() {
    let doc = r#"
\documentclass{article}
\makeatletter
\begin{document}
\section{First}
{\c@section=7 In brace: \thesection.}
After brace: \thesection.

\begingroup
\c@section=9
In begingroup: \thesection.
\endgroup

\begin{quote}
\c@section=11
In quote: \thesection.
\end{quote}

\section{Second}
Current section is \thesection.

{\global\c@section=7 Global inside group.}
\section{Third}
After global: \thesection.
\end{document}
"#;
    let typst = latex_document_to_typst(doc);
    assert!(typst.contains("In brace: 7."), "{typst}");
    assert!(typst.contains("After brace: 1."), "{typst}");
    assert!(typst.contains("In begingroup: 9."), "{typst}");
    assert!(typst.contains("In quote: 11."), "{typst}");
    assert!(typst.contains("Current section is 2."), "{typst}");
    assert!(typst.contains("After global: 8."), "{typst}");

    if let Some(pdf_text) = compile_typst_to_text("tylax_local_group_count", &typst) {
        assert!(pdf_text.contains("1. First"), "{pdf_text}");
        assert!(pdf_text.contains("2. Second"), "{pdf_text}");
        assert!(
            !pdf_text.contains("8. Second"),
            "local group count must not leak to Second: {pdf_text}"
        );
        assert!(pdf_text.contains("Current section is 2."), "{pdf_text}");
        assert!(pdf_text.contains("8. Third"), "{pdf_text}");
        assert!(pdf_text.contains("After global: 8."), "{pdf_text}");
    }
}

#[test]
fn secnumdepth_and_negative_section_counter_sync_with_typst_pdf() {
    let secnum_doc = r#"
\documentclass{article}
\begin{document}
\setcounter{secnumdepth}{0}
\section{Unnumbered}
After unnumbered: \thesection.
\setcounter{secnumdepth}{1}
\section{Numbered}
After numbered: \thesection.
\setcounter{secnumdepth}{3}
\addtocounter{secnumdepth}{-1}
\subsection{SubNumbered}
\subsubsection{SubsubSuppressed}
Subsub counter is \thesubsubsection.
\end{document}
"#;
    let secnum_typst = latex_document_to_typst(secnum_doc);
    assert!(
        secnum_typst.contains("After unnumbered: 0."),
        "{secnum_typst}"
    );
    assert!(
        secnum_typst.contains("After numbered: 1."),
        "{secnum_typst}"
    );
    assert!(
        secnum_typst.contains("Subsub counter is 1.1.0."),
        "{secnum_typst}"
    );

    if let Some(pdf_text) = compile_typst_to_text("tylax_secnumdepth", &secnum_typst) {
        assert!(
            !pdf_text.contains("1. Unnumbered"),
            "secnumdepth=0 must suppress section number: {pdf_text}"
        );
        assert!(pdf_text.contains("Unnumbered"), "{pdf_text}");
        assert!(pdf_text.contains("After unnumbered: 0."), "{pdf_text}");
        assert!(pdf_text.contains("1. Numbered"), "{pdf_text}");
        assert!(pdf_text.contains("After numbered: 1."), "{pdf_text}");
        assert!(pdf_text.contains("1.1. SubNumbered"), "{pdf_text}");
        assert!(
            !pdf_text.contains("1.1.1. SubsubSuppressed"),
            "secnumdepth=2 must suppress subsubsection number: {pdf_text}"
        );
        assert!(pdf_text.contains("SubsubSuppressed"), "{pdf_text}");
    }

    // Verify `\addtocounter{secnumdepth}{-1}` decrements directly from article's default (3 -> 2).
    let default_dec_doc = r#"
\documentclass{article}
\begin{document}
\addtocounter{secnumdepth}{-1}
\section{Sec}
\subsection{Sub}
\subsubsection{SubsubDefaultSuppressed}
Val=\the\value{secnumdepth}.
\end{document}
"#;
    let default_dec_typst = latex_document_to_typst(default_dec_doc);
    assert!(default_dec_typst.contains("Val=2."), "{default_dec_typst}");
    if let Some(pdf_text) = compile_typst_to_text("tylax_secnumdepth_default", &default_dec_typst) {
        assert!(pdf_text.contains("1.1. Sub"), "{pdf_text}");
        assert!(
            !pdf_text.contains("1.1.1. SubsubDefaultSuppressed"),
            "decremented default secnumdepth=2 must suppress subsubsection: {pdf_text}"
        );
        assert!(pdf_text.contains("SubsubDefaultSuppressed"), "{pdf_text}");
    }

    let neg_doc = r#"
\documentclass{article}
\begin{document}
\setcounter{section}{-1}
\section{Zero}\label{sec:zero}
Current section is \thesection. Ref: \ref{sec:zero}.
\subsection{ZeroSub}
Sub is \thesubsection.
\section{One}
Current section is \thesection.

\setcounter{section}{-2}
\section{Neg}
Neg is \thesection.
\section{ZeroTwo}
ZeroTwo is \thesection.
\section{OneTwo}
OneTwo is \thesection.

\setcounter{equation}{-1}
\begin{equation}
x = 0
\end{equation}
Eq zero is \theequation.
\begin{equation}
x = 1
\end{equation}
Eq one is \theequation.
\end{document}
"#;
    let neg_typst = latex_document_to_typst(neg_doc);
    assert!(neg_typst.contains("Current section is 0."), "{neg_typst}");
    assert!(neg_typst.contains("Sub is 0.1."), "{neg_typst}");
    assert!(neg_typst.contains("Current section is 1."), "{neg_typst}");
    assert!(neg_typst.contains("Neg is -1."), "{neg_typst}");
    assert!(neg_typst.contains("ZeroTwo is 0."), "{neg_typst}");
    assert!(neg_typst.contains("OneTwo is 1."), "{neg_typst}");
    assert!(neg_typst.contains("Eq zero is 0."), "{neg_typst}");
    assert!(neg_typst.contains("Eq one is 1."), "{neg_typst}");

    if let Some(pdf_text) = compile_typst_to_text("tylax_neg_counters", &neg_typst) {
        assert!(pdf_text.contains("0. Zero"), "{pdf_text}");
        assert!(pdf_text.contains("0.1. ZeroSub"), "{pdf_text}");
        assert!(pdf_text.contains("1. One"), "{pdf_text}");
        assert!(pdf_text.contains("-1. Neg"), "{pdf_text}");
        assert!(pdf_text.contains("0. ZeroTwo"), "{pdf_text}");
        assert!(pdf_text.contains("1. OneTwo"), "{pdf_text}");
        assert!(pdf_text.contains("(0)"), "{pdf_text}");
        assert!(pdf_text.contains("Eq zero is 0."), "{pdf_text}");
        assert!(pdf_text.contains("(1)"), "{pdf_text}");
        assert!(pdf_text.contains("Eq one is 1."), "{pdf_text}");
    }
}

#[test]
fn report_cross_chapter_equation_figure_and_table_numbering_in_pdf() {
    let doc = r#"
\documentclass{report}
\begin{document}
\chapter{First}
\begin{equation}
a = 1
\end{equation}
Eq1=\theequation.

\begin{figure}
Box A
\caption{Fig A}
\end{figure}
Fig1=\thefigure.

\begin{table}
\caption{Tab A}
\begin{tabular}{c}
Cell A
\end{tabular}
\end{table}
Tab1=\thetable.

\chapter{Second}
\begin{equation}
b = 2
\end{equation}
Eq2=\theequation.

\begin{figure}
Box B
\caption{Fig B}
\end{figure}
Fig2=\thefigure.

\begin{table}
\caption{Tab B}
\begin{tabular}{c}
Cell B
\end{tabular}
\end{table}
Tab2=\thetable.

\chapter*{Unnumbered}
\begin{equation}
c = 3
\end{equation}
EqStar=\theequation.
\end{document}
"#;
    let typst = latex_document_to_typst(doc);
    assert!(typst.contains("Eq1=1.1."), "{typst}");
    assert!(typst.contains("Fig1=1.1."), "{typst}");
    assert!(typst.contains("Tab1=1.1."), "{typst}");
    assert!(typst.contains("Eq2=2.1."), "{typst}");
    assert!(typst.contains("Fig2=2.1."), "{typst}");
    assert!(typst.contains("Tab2=2.1."), "{typst}");
    assert!(typst.contains("EqStar=2.2."), "{typst}");

    if let Some(pdf_text) = compile_typst_to_text("tylax_report_cross_chapter", &typst) {
        assert!(pdf_text.contains("1 First"), "{pdf_text}");
        assert!(pdf_text.contains("(1.1)"), "{pdf_text}");
        assert!(pdf_text.contains("Figure 1.1"), "{pdf_text}");
        assert!(pdf_text.contains("Table 1.1"), "{pdf_text}");
        assert!(pdf_text.contains("2 Second"), "{pdf_text}");
        assert!(pdf_text.contains("(2.1)"), "{pdf_text}");
        assert!(pdf_text.contains("Figure 2.1"), "{pdf_text}");
        assert!(pdf_text.contains("Table 2.1"), "{pdf_text}");
        assert!(pdf_text.contains("Unnumbered"), "{pdf_text}");
        assert!(pdf_text.contains("(2.2)"), "{pdf_text}");
    }
}

#[test]
fn report_stepcounter_chapter_resets_equation_figure_and_table_in_pdf() {
    let doc = r#"
\documentclass{report}
\begin{document}
\chapter{One}
\begin{equation}
a = 1
\end{equation}
\begin{figure}
Box A
\caption{Fig A}
\end{figure}
\begin{table}
\caption{Tab A}
\begin{tabular}{c}
Cell A
\end{tabular}
\end{table}
Eq1=\theequation, Fig1=\thefigure, Tab1=\thetable.

\stepcounter{chapter}
\begin{equation}
b = 2
\end{equation}
\begin{figure}
Box B
\caption{Fig B}
\end{figure}
\begin{table}
\caption{Tab B}
\begin{tabular}{c}
Cell B
\end{tabular}
\end{table}
Eq2=\theequation, Fig2=\thefigure, Tab2=\thetable.
\end{document}
"#;
    let typst = latex_document_to_typst(doc);
    assert!(typst.contains("Eq1=1.1, Fig1=1.1, Tab1=1.1."), "{typst}");
    assert!(typst.contains("Eq2=2.1, Fig2=2.1, Tab2=2.1."), "{typst}");

    if let Some(pdf_text) = compile_typst_to_text("tylax_report_stepcounter_chapter", &typst) {
        assert!(pdf_text.contains("1 One"), "{pdf_text}");
        assert!(pdf_text.contains("(1.1)"), "{pdf_text}");
        assert!(pdf_text.contains("Figure 1.1"), "{pdf_text}");
        assert!(pdf_text.contains("Table 1.1"), "{pdf_text}");
        assert!(pdf_text.contains("(2.1)"), "{pdf_text}");
        assert!(pdf_text.contains("Figure 2.1"), "{pdf_text}");
        assert!(pdf_text.contains("Table 2.1"), "{pdf_text}");
        assert!(
            pdf_text.contains("Eq2=2.1, Fig2=2.1, Tab2=2.1."),
            "{pdf_text}"
        );
        assert!(!pdf_text.contains("(2.2)"), "{pdf_text}");
        assert!(!pdf_text.contains("Figure 2.2"), "{pdf_text}");
        assert!(!pdf_text.contains("Table 2.2"), "{pdf_text}");
    }
}

#[test]
fn report_appendix_formats_equations_figures_and_tables_with_letter_in_pdf() {
    let doc = r#"
\documentclass{report}
\begin{document}
\chapter{Main}
\begin{equation}
a = 1
\end{equation}
\begin{figure}
Main Fig
\caption{First}
\end{figure}
\begin{table}
\caption{FirstTab}
\begin{tabular}{c}
X
\end{tabular}
\end{table}
Before=\theequation/\thefigure/\thetable.

\appendix
\chapter{Extra}
\section{Details}
\begin{equation}
b = 2
\end{equation}
\begin{figure}
App Fig
\caption{Second}
\end{figure}
\begin{table}
\caption{SecondTab}
\begin{tabular}{c}
Y
\end{tabular}
\end{table}
After=\theequation/\thefigure/\thetable.
\end{document}
"#;
    let typst = latex_document_to_typst(doc);
    assert!(
        typst.contains("#set heading(numbering: \"A.1\")"),
        "{typst}"
    );
    assert!(typst.contains("Before=1.1/1.1/1.1."), "{typst}");
    assert!(typst.contains("After=A.1/A.1/A.1."), "{typst}");

    if let Some(pdf_text) = compile_typst_to_text("tylax_report_appendix_floats", &typst) {
        assert!(pdf_text.contains("1 Main"), "{pdf_text}");
        assert!(pdf_text.contains("(1.1)"), "{pdf_text}");
        assert!(pdf_text.contains("Figure 1.1"), "{pdf_text}");
        assert!(pdf_text.contains("Table 1.1"), "{pdf_text}");
        assert!(pdf_text.contains("A Extra"), "{pdf_text}");
        assert!(pdf_text.contains("A.1 Details"), "{pdf_text}");
        assert!(pdf_text.contains("(A.1)"), "{pdf_text}");
        assert!(pdf_text.contains("Figure A.1"), "{pdf_text}");
        assert!(pdf_text.contains("Table A.1"), "{pdf_text}");
        assert!(pdf_text.contains("After=A.1/A.1/A.1."), "{pdf_text}");
        assert!(!pdf_text.contains("(1.2)"), "{pdf_text}");
    }
}

#[test]
fn align_gather_multline_and_nonumber_equation_numbering_in_pdf() {
    let doc = r#"
\documentclass{article}
\usepackage{amsmath}
\begin{document}
\setcounter{equation}{4}
\begin{align}
a &= 1 \\
b &= 2
\end{align}
\begin{equation}
c = 3
\end{equation}
AfterEq=\theequation.

\begin{align}
d &= 4 \nonumber \\
e &= 5
\end{align}
AfterNonum=\theequation.

\begin{gather}
f = 6 \\
g = 7 \notag
\end{gather}
AfterGather=\theequation.

\begin{multline}
h = 8 \\
+ 9
\end{multline}
AfterMultline=\theequation.

\begin{align}
p &= 10 \\
q &= 11 \label{eq:q}
\end{align}
AfterSingleLabel=\theequation, Ref=\eqref{eq:q}.

\begin{equation}
r = 12
\end{equation}
FinalEq=\theequation.

\begin{align}
x &\in [0, 1) \\
y &\in (0, 1]
\end{align}
AfterInterval=\theequation.
\end{document}
"#;
    let expanded = expand_latex(doc);
    assert!(!expanded.contains("tylaxsetcounter"), "{expanded}");
    assert!(!expanded.contains("tylaxstepcounter"), "{expanded}");

    let typst = latex_document_to_typst(doc);
    assert!(typst.contains("AfterEq=7."), "{typst}");
    assert!(typst.contains("AfterNonum=8."), "{typst}");
    assert!(typst.contains("AfterGather=9."), "{typst}");
    assert!(typst.contains("AfterMultline=10."), "{typst}");
    assert!(typst.contains("AfterSingleLabel=12,"), "{typst}");
    assert!(typst.contains("FinalEq=13."), "{typst}");
    assert!(typst.contains("AfterInterval=15."), "{typst}");

    if let Some(pdf_text) = compile_typst_to_text("tylax_align_gather_multline", &typst) {
        for expected in [
            "(5)",
            "(6)",
            "(7)",
            "AfterEq=7.",
            "(8)",
            "AfterNonum=8.",
            "(9)",
            "AfterGather=9.",
            "(10)",
            "AfterMultline=10.",
            "(11)",
            "(12)",
            "AfterSingleLabel=12, Ref=(12).",
            "(13)",
            "FinalEq=13.",
            "(14)",
            "(15)",
            "AfterInterval=15.",
        ] {
            assert!(
                pdf_text.contains(expected),
                "missing `{expected}` in PDF text:\n{pdf_text}\n--- typst ---\n{typst}"
            );
        }
    }
}

fn find_bbox_word_bounds(bbox: &str, needle: &str) -> (f64, f64) {
    for line in bbox.lines() {
        let Some(start) = line.find("<word ") else {
            continue;
        };
        let Some(gt_rel) = line[start..].find('>') else {
            continue;
        };
        let gt = start + gt_rel;
        let Some(end) = line[gt + 1..].find("</word>") else {
            continue;
        };
        let text = &line[gt + 1..gt + 1 + end];
        if !text.contains(needle) {
            continue;
        }
        let attrs = &line[start..gt];
        let parse_attr = |attr: &str| -> Option<f64> {
            let idx = attrs.find(attr)?;
            let rest = &attrs[idx + attr.len()..];
            let q = rest.find('"')?;
            rest[..q].parse::<f64>().ok()
        };
        if let (Some(xmin), Some(xmax)) = (parse_attr("xMin=\""), parse_attr("xMax=\"")) {
            return (xmin, xmax);
        }
    }
    panic!("missing bbox word containing `{needle}` in:\n{bbox}");
}

#[test]
fn align_preserves_equals_alignment_and_every_row_number_with_or_without_labels() {
    let doc = r#"
\documentclass{article}
\usepackage{amsmath}
\begin{document}
\begin{align}
a + b + c + d &= 1 \\
x &= 2 \label{eq:second}
\end{align}
Ref=\eqref{eq:second}, Ctr=\theequation.

\begin{align}
m + n + k &= 7 \\
&= 8
\end{align}
\end{document}
"#;
    let typst = latex_document_to_typst(doc);
    assert!(typst.contains("#_tylax_align["), "{typst}");
    assert!(typst.contains("Ctr=2."), "{typst}");

    if let Some(pdf_text) = compile_typst_to_text("tylax_align_labels_rows", &typst) {
        assert!(pdf_text.contains("(1)"), "{pdf_text}");
        assert!(pdf_text.contains("(2)"), "{pdf_text}");
        assert!(pdf_text.contains("Ref=(2), Ctr=2."), "{pdf_text}");
        assert!(pdf_text.contains("(3)"), "{pdf_text}");
        assert!(pdf_text.contains("(4)"), "{pdf_text}");
    }

    if let Some(bbox) = compile_typst_to_bbox("tylax_align_bbox", &typst) {
        let (wide_xmin, wide_xmax) = find_bbox_word_bounds(&bbox, "=1");
        let (narrow_xmin, narrow_xmax) = find_bbox_word_bounds(&bbox, "=2");
        assert!(
            wide_xmin + 10.0 < narrow_xmin,
            "wider LHS must extend further left: wide={wide_xmin}, narrow={narrow_xmin}"
        );
        assert!(
            (wide_xmax - narrow_xmax).abs() < 0.2,
            "aligned `=1` and `=2` must share vertical alignment: wide={wide_xmax}, narrow={narrow_xmax}\n{bbox}"
        );

        let (lhs2_xmin, lhs2_xmax) = find_bbox_word_bounds(&bbox, "=7");
        let (cont_xmin, cont_xmax) = find_bbox_word_bounds(&bbox, "=8");
        assert!(
            lhs2_xmin + 10.0 < cont_xmin,
            "continuation LHS must be empty: lhs2={lhs2_xmin}, cont={cont_xmin}"
        );
        assert!(
            (lhs2_xmax - cont_xmax).abs() < 0.2,
            "continuation `&= 8` must align `=` with previous row: lhs2={lhs2_xmax}, cont={cont_xmax}\n{bbox}"
        );
    }
}

#[test]
fn align_and_equation_tag_and_tag_star_preserve_refs_and_counters_in_pdf() {
    let doc = r#"
\documentclass{article}
\usepackage{amsmath}
\begin{document}
\begin{align}
x &= 1 \tag{X}\label{eq:tagx} \\
y &= 2
\end{align}
RefX=\eqref{eq:tagx}, BareX=\ref{eq:tagx}, CtrA=\theequation.

\begin{align}
u &= 3 \tag*{[S]}\label{eq:tags} \\
v &= 4
\end{align}
RefS=\eqref{eq:tags}, BareS=\ref{eq:tags}, CtrB=\theequation.

\begin{equation}
z = 5 \tag{Z}\label{eq:tagz}
\end{equation}
RefZ=\eqref{eq:tagz}, CtrC=\theequation.
\end{document}
"#;
    let typst = latex_document_to_typst(doc);
    assert!(typst.contains("CtrA=1."), "{typst}");
    assert!(typst.contains("CtrB=2."), "{typst}");
    assert!(typst.contains("CtrC=2."), "{typst}");

    if let Some(pdf_text) = compile_typst_to_text("tylax_tag_and_tag_star", &typst) {
        assert!(pdf_text.contains("(X)"), "{pdf_text}");
        assert!(pdf_text.contains("(1)"), "{pdf_text}");
        assert!(
            pdf_text.contains("RefX=(X), BareX=Equation X, CtrA=1.")
                || pdf_text.contains("RefX=(X), BareX=X, CtrA=1."),
            "{pdf_text}"
        );
        assert!(pdf_text.contains("RefX=(X)"), "{pdf_text}");
        assert!(!pdf_text.contains("((X))"), "{pdf_text}");
        assert!(pdf_text.contains("[S]"), "{pdf_text}");
        assert!(pdf_text.contains("RefS=([S])"), "{pdf_text}");
        assert!(pdf_text.contains("CtrB=2."), "{pdf_text}");
        assert!(pdf_text.contains("(Z)"), "{pdf_text}");
        assert!(pdf_text.contains("RefZ=(Z), CtrC=2."), "{pdf_text}");
    }
}

#[test]
fn theequation_inside_align_gather_multline_and_equation_matches_pdflatex_in_pdf() {
    let doc = r#"
\documentclass{article}
\usepackage{amsmath}
\begin{document}
\setcounter{equation}{4}
\begin{align}
u &= \text{in1:\theequation} \\
v &= \text{in2:\theequation}
\end{align}
AfterAlign=\theequation.

\begin{gather}
g_1 = \text{g1:\theequation} \\
g_2 = \text{g2:\theequation}
\end{gather}
AfterGather=\theequation.

\begin{multline}
m_1 = \text{m1:\theequation} \\
+ \text{m2:\theequation}
\end{multline}
AfterMult=\theequation.

\begin{equation}
e_1 = \text{eq:\theequation}
\end{equation}
AfterEq=\theequation.
\end{document}
"#;
    let typst = latex_document_to_typst(doc);
    assert!(typst.contains("AfterAlign=6."), "{typst}");
    assert!(typst.contains("AfterGather=8."), "{typst}");
    assert!(typst.contains("AfterMult=9."), "{typst}");
    assert!(typst.contains("AfterEq=10."), "{typst}");

    if let Some(pdf_text) = compile_typst_to_text("tylax_theequation_in_math", &typst) {
        for expected in [
            "in1:4",
            "in2:5",
            "(5)",
            "(6)",
            "AfterAlign=6.",
            "g1:6",
            "g2:7",
            "(7)",
            "(8)",
            "AfterGather=8.",
            "m1:8",
            "m2:8",
            "(9)",
            "AfterMult=9.",
            "eq:10",
            "(10)",
            "AfterEq=10.",
        ] {
            assert!(
                pdf_text.contains(expected),
                "missing `{expected}` in PDF text:\n{pdf_text}\n--- typst ---\n{typst}"
            );
        }
    }
}

#[test]
fn gather_and_align_explicit_empty_rows_preserve_equation_numbers_in_pdf() {
    let doc = r#"
\documentclass{article}
\usepackage{amsmath}
\begin{document}
\begin{gather}
p = 1 \\
\\
q = 2
\end{gather}
CtrGather=\theequation.

\begin{align}
a &= 1 \\
\end{align}
CtrTrailA=\theequation.

\begin{gather}
b = 2 \\
\nonumber
\end{gather}
CtrTrailNonum=\theequation.
\end{document}
"#;
    let typst = latex_document_to_typst(doc);
    assert!(typst.contains("CtrGather=3."), "{typst}");
    assert!(typst.contains("CtrTrailA=5."), "{typst}");
    assert!(typst.contains("CtrTrailNonum=6."), "{typst}");

    if let Some(pdf_text) = compile_typst_to_text("tylax_empty_rows_pdf", &typst) {
        for expected in [
            "(1)",
            "(2)",
            "(3)",
            "CtrGather=3.",
            "(4)",
            "(5)",
            "CtrTrailA=5.",
            "(6)",
            "CtrTrailNonum=6.",
        ] {
            assert!(
                pdf_text.contains(expected),
                "missing `{expected}` in PDF text:\n{pdf_text}\n--- typst ---\n{typst}"
            );
        }
        assert!(!pdf_text.contains("(7)"), "{pdf_text}");
    }
}

#[test]
fn tag_star_preserves_literal_parens_and_no_preamble_compiles_align_and_tag_in_pdf() {
    // Issue 2: `\tag*{(X)}` carries author-written parentheses, so `\eqref` yields
    // `((X))`, whereas `\tag{X}` auto-parenthesizes `X`, so `\eqref` yields `(X)`.
    let tag_doc = r#"
\documentclass{article}
\usepackage{amsmath}
\begin{document}
\begin{align}
a &= 1 \tag{X}\label{eq:t1} \\
b &= 2 \tag*{(X)}\label{eq:t2} \\
c &= 3 \tag{(X)}\label{eq:t3} \\
d &= 4 \tag{*}\label{eq:t4} \\
e &= 5 \tag*{($\alpha$)}\label{eq:t5} \\
f &= 6
\end{align}
T1: \eqref{eq:t1}.
T2: \eqref{eq:t2}.
T3: \eqref{eq:t3}.
T4: \eqref{eq:t4}.
T5: \eqref{eq:t5}.
Ctr=\theequation.
\end{document}
"#;
    let tag_typst = latex_document_to_typst(tag_doc);
    assert!(tag_typst.contains("Ctr=1."), "{tag_typst}");
    if let Some(pdf_text) = compile_typst_to_text("tylax_tag_star_parens", &tag_typst) {
        for expected in [
            "(X)",
            "((X))",
            "(*)",
            "(𝛼)",
            "(1)",
            "T1: (X).",
            "T2: ((X)).",
            "T3: ((X)).",
            "T4: (*).",
            "T5: ((𝛼)).",
            "Ctr=1.",
        ] {
            assert!(
                pdf_text.contains(expected),
                "missing `{expected}` in PDF text:\n{pdf_text}\n--- typst ---\n{tag_typst}"
            );
        }
    }

    // Issue 1: `PreambleMode::None` / `--no-preamble` omits `#set` rules while still
    // emitting helpers required by `#_tylax_align[...]` and `\tag` references.
    let no_preamble = L2TOptions {
        preamble: PreambleMode::None,
        ..Default::default()
    };

    let align_doc = r#"
\documentclass{article}
\usepackage{amsmath}
\begin{document}
\begin{align}
a + b + c + d &= 1 \\
x &= 2
\end{align}
\end{document}
"#;
    let align_no_pre = latex_document_to_typst_with_options(align_doc, &no_preamble);
    assert!(!align_no_pre.contains("#set page("), "{align_no_pre}");
    assert!(
        !align_no_pre.contains("#set math.equation("),
        "{align_no_pre}"
    );
    assert!(
        align_no_pre.contains("#let _tylax_align("),
        "{align_no_pre}"
    );
    let with_eq_num = format!("#set math.equation(numbering: \"(1)\")\n\n{align_no_pre}");
    if let Some(pdf_text) = compile_typst_to_text("tylax_no_pre_align_plain", &align_no_pre) {
        assert!(
            pdf_text.contains("= 1") || pdf_text.contains("=1"),
            "{pdf_text}"
        );
    }
    if let Some(pdf_text) = compile_typst_to_text("tylax_no_pre_align_num", &with_eq_num) {
        assert!(
            pdf_text.contains("(1)") && pdf_text.contains("(2)"),
            "{pdf_text}"
        );
    }
    if let Some(bbox) = compile_typst_to_bbox("tylax_no_pre_align_bbox", &with_eq_num) {
        let (wide_xmin, wide_xmax) = find_bbox_word_bounds(&bbox, "=1");
        let (narrow_xmin, narrow_xmax) = find_bbox_word_bounds(&bbox, "=2");
        assert!(wide_xmin + 10.0 < narrow_xmin, "{bbox}");
        assert!((wide_xmax - narrow_xmax).abs() < 0.2, "{bbox}");
    }

    let eq_tag_doc = r#"
\documentclass{article}
\usepackage{amsmath}
\begin{document}
\begin{equation}
z = 1 \tag{X}\label{eq:np}
\end{equation}
Ref=\eqref{eq:np}.
\end{document}
"#;
    let eq_tag_no_pre = latex_document_to_typst_with_options(eq_tag_doc, &no_preamble);
    assert!(!eq_tag_no_pre.contains("#set page("), "{eq_tag_no_pre}");
    assert!(
        !eq_tag_no_pre.contains("#set math.equation("),
        "{eq_tag_no_pre}"
    );
    if let Some(pdf_text) = compile_typst_to_text("tylax_no_pre_tag", &eq_tag_no_pre) {
        assert!(pdf_text.contains("(X)"), "{pdf_text}");
        assert!(pdf_text.contains("Ref=(X)."), "{pdf_text}");
        assert!(!pdf_text.contains("((X))"), "{pdf_text}");
    }
}

#[test]
fn refstepcounter_labels_and_stepcounter_preserve_refs_in_pdf() {
    let doc = r#"
\documentclass{article}
\usepackage{amsmath}
\newcounter{myitem}
\renewcommand{\themyitem}{M-\arabic{myitem}}
\begin{document}
ForwardSec=\ref{s}; ForwardSecWithWord=Section~\ref{s}; ForwardEq=\eqref{e}.
\section{Intro}
\stepcounter{section}\label{afterstep}
\setcounter{section}{4}\label{afterset}
\refstepcounter{section}\label{s}
{\refstepcounter{section}\label{scopedinner}}
\label{scopedouter}
\refstepcounter{myitem}\label{m}
\refstepcounter{equation}\label{e}
BackwardSec=\ref{s}; BackwardSecWord=Section~\ref{s}; AfterStep=\ref{afterstep}; AfterSet=\ref{afterset}; ScopedIn=\ref{scopedinner}; ScopedOut=\ref{scopedouter}; Custom=\ref{m}; Eq=\eqref{e}.
\newpage
\refstepcounter{page}\label{p2}
PageRef=\ref{p2}.
\end{document}
"#;
    let typst = latex_document_to_typst(doc);
    if let Some(pdf_text) = compile_typst_to_text("tylax_refstepcounter", &typst) {
        for expected in [
            "ForwardSec=5;",
            "ForwardSecWithWord=Section 5;",
            "ForwardEq=(1).",
            "BackwardSec=5;",
            "BackwardSecWord=Section 5;",
            "AfterStep=1;",
            "AfterSet=1;",
            "ScopedIn=6;",
            "ScopedOut=5;",
            "Custom=M-1;",
            "Eq=(1).",
            "PageRef=3.",
        ] {
            assert!(
                pdf_text.contains(expected),
                "missing `{expected}` in PDF text:\n{pdf_text}\n--- typst ---\n{typst}"
            );
        }
    }

    let no_pre = latex_document_to_typst_with_options(
        doc,
        &L2TOptions {
            preamble: PreambleMode::None,
            ..Default::default()
        },
    );
    assert!(!no_pre.contains("#set page("), "{no_pre}");
    if let Some(pdf_text) = compile_typst_to_text("tylax_refstepcounter_nopre", &no_pre) {
        assert!(pdf_text.contains("ForwardSec=5;"), "{pdf_text}");
        assert!(
            pdf_text.contains("BackwardSecWord=Section 5;"),
            "{pdf_text}"
        );
        assert!(pdf_text.contains("Custom=M-1;"), "{pdf_text}");
    }
}

#[test]
fn page_counter_tracks_breaks_overflow_arithmetic_and_numbering_styles() {
    // Pure macro engine stays free of internal Typst markers while defaulting page to 1.
    assert_eq!(compact(r"\thepage"), "1");
    let pure = expand_latex(
        r"\documentclass{article}\begin{document}A\thepage\newpage B\thepage\end{document}",
    );
    assert!(!pure.contains("tylax"), "{pure}");
    assert!(pure.contains("A1") && pure.contains("B2"), "{pure}");

    let mut overflow_body = String::new();
    for i in 1..=65 {
        overflow_body.push_str(&format!("Overflow paragraph {i}.\n\n"));
    }

    let doc = format!(
        r#"
\documentclass{{article}}
\begin{{document}}
InitPage=\thepage.
{overflow_body}
AfterOverflow=\thepage.
\pagebreak
AfterHardBreak=\thepage.
\addtocounter{{page}}{{2}}
AfterAdd=\thepage.
\setcounter{{page}}{{10}}
AfterSet=\thepage.
\newpage
AfterNewpage=\thepage.
\end{{document}}
"#
    );
    let typst = latex_document_to_typst(&doc);
    assert!(!typst.contains("InitPage=0"), "{typst}");
    if let Some(pdf_text) = compile_typst_to_text("tylax_page_counter", &typst) {
        for expected in [
            "InitPage=1.",
            "AfterOverflow=2.",
            "AfterHardBreak=3.",
            "AfterAdd=5.",
            "AfterSet=10.",
            "AfterNewpage=11.",
        ] {
            assert!(
                pdf_text.contains(expected),
                "missing `{expected}` in PDF text:\n{pdf_text}\n--- typst ---\n{typst}"
            );
        }
    }

    let roman_doc = r#"
\documentclass{article}
\begin{document}
\pagenumbering{roman}
RomOne=\thepage.
\newpage
RomTwo=\thepage.
\pagenumbering{arabic}
ArabOne=\thepage.
\end{document}
"#;
    let roman_typst = latex_document_to_typst(roman_doc);
    if let Some(pdf_text) = compile_typst_to_text("tylax_page_roman", &roman_typst) {
        for expected in ["RomOne=i.", "RomTwo=ii.", "ArabOne=1."] {
            assert!(
                pdf_text.contains(expected),
                "missing `{expected}` in PDF text:\n{pdf_text}\n--- typst ---\n{roman_typst}"
            );
        }
    }

    let custom_thepage = r#"
\documentclass{article}
\renewcommand{\thepage}{P-\arabic{page}}
\begin{document}
Pref1=\thepage.
\newpage
Pref2=\thepage.
\end{document}
"#;
    let custom_typst = latex_document_to_typst(custom_thepage);
    if let Some(pdf_text) = compile_typst_to_text("tylax_page_custom", &custom_typst) {
        assert!(pdf_text.contains("Pref1=P-1."), "{pdf_text}");
        assert!(pdf_text.contains("Pref2=P-2."), "{pdf_text}");
    }
}

#[test]
fn footnote_counter_syncs_prose_marks_optional_num_refs_and_chapter_reset() {
    // Untracked `mpfootnote` should not silently expand to `0`.
    let mp = expand_latex(r"\arabic{mpfootnote} \value{mpfootnote}");
    assert!(
        mp.contains(r"\arabic{mpfootnote}") && mp.contains(r"\value{mpfootnote}"),
        "expected untracked mpfootnote to remain untouched: {mp}"
    );

    let doc = r#"
\documentclass{report}
\begin{document}
\chapter{One}
First\footnote{NoteOne (\thefootnote)\label{fn1}} AfterFirst=\thefootnote.
Opt\footnote[9]{NoteNine (\thefootnote)} AfterOpt=\thefootnote.
Second\footnote{NoteTwo (\thefootnote)\label{fn2}} AfterSecond=\thefootnote.
\setcounter{footnote}{4}
Fifth\footnote{NoteFive (\thefootnote)} AfterFifth=\thefootnote.
Refs=\ref{fn1},\ref{fn2}.
\chapter{Two}
Reset\footnote{ResetOne (\thefootnote)\label{fnr}} AfterReset=\thefootnote.
RefReset=\ref{fnr}.
\end{document}
"#;
    let typst = latex_document_to_typst(doc);
    if let Some(pdf_text) = compile_typst_to_text("tylax_footnote_sync", &typst) {
        for expected in [
            "First1 AfterFirst=1.",
            "1NoteOne (1)",
            "Opt9 AfterOpt=1.",
            "9NoteNine (1)",
            "Second2 AfterSecond=2.",
            "2NoteTwo (2)",
            "Fifth5 AfterFifth=5.",
            "5NoteFive (5)",
            "Refs=1,2.",
            "Reset1 AfterReset=1.",
            "1ResetOne (1)",
            "RefReset=1.",
        ] {
            assert!(
                pdf_text.contains(expected),
                "missing `{expected}` in PDF text:\n{pdf_text}\n--- typst ---\n{typst}"
            );
        }
    }
}

#[test]
fn enumerate_counters_sync_visible_numbers_nesting_and_refs_in_pdf() {
    let doc = r#"
\documentclass{article}
\begin{document}
\begin{enumerate}
  \item First (\theenumi)\label{it1}
  \setcounter{enumi}{3}
  \item Fourth (\theenumi)\label{it4}
  \item Fifth (\theenumi)\label{it5}
  \begin{itemize}
    \item Bullet (\theenumi)
  \end{itemize}
  \begin{enumerate}
    \item SubA (\theenumii)\label{sub1}
    \setcounter{enumii}{3}
    \item SubD (\theenumii)\label{sub4}
    \begin{enumerate}
      \item TriI (\theenumiii)\label{tri1}
      \begin{enumerate}
        \item QuadA (\theenumiv)\label{quad1}
      \end{enumerate}
    \end{enumerate}
  \end{enumerate}
  {\makeatletter\c@enumi=9\makeatother Local=(\theenumi)}
  \addtocounter{enumi}{1}
  \item Seventh (\theenumi)\label{it7}
  \setcounter{enumi}{9}
  \item[X] Custom (\theenumi)
  \item Tenth (\theenumi)\label{it10}
\end{enumerate}
Refs=\ref{it1},\ref{it4},\ref{sub1},\ref{sub4},\ref{it7},\ref{it10}.
\end{document}
"#;
    let typst = latex_document_to_typst(doc);
    if let Some(pdf_text) = compile_typst_to_text("tylax_enum_sync", &typst) {
        for expected in [
            "1. First (1)",
            "4. Fourth (4)",
            "5. Fifth (5)",
            "• Bullet (5)",
            "(a) SubA (a)",
            "(d) SubD (d)",
            "i. TriI (i)",
            "A. QuadA (A)",
            "Local=(9)",
            "7. Seventh (7)",
            "10. Tenth (10)",
            "Refs=1,4,5a,5d,7,10.",
        ] {
            assert!(
                pdf_text.contains(expected),
                "missing `{expected}` in PDF text:\n{pdf_text}\n--- typst ---\n{typst}"
            );
        }
    }

    let nested_nopre_doc = r#"
\documentclass{article}
\begin{document}
\begin{enumerate}
  \item Outer1
  \begin{enumerate}
    \item SubA
    \begin{enumerate}
      \item TriI
      \begin{enumerate}
        \item QuadA
      \end{enumerate}
    \end{enumerate}
  \end{enumerate}
\end{enumerate}
\end{document}
"#;
    let nested_nopre = latex_document_to_typst_with_options(
        nested_nopre_doc,
        &L2TOptions {
            preamble: PreambleMode::None,
            ..L2TOptions::default()
        },
    );
    if let Some(pdf_text) = compile_typst_to_text("tylax_enum_nested_nopre", &nested_nopre) {
        for expected in ["1. Outer1", "(a) SubA", "i. TriI", "A. QuadA"] {
            assert!(
                pdf_text.contains(expected),
                "missing `{expected}` in --no-preamble PDF text:\n{pdf_text}\n--- typst ---\n{nested_nopre}"
            );
        }
    }
}

#[test]
fn let_register_aliases_and_countdef_work_with_scoping_and_typst_sync() {
    // 1. \let\alias=\num and \let\alias\num, chained \let, arithmetic, \numexpr, \ifnum, \ifx
    assert_eq!(
        compact(r"\newcount\num \num=7 \let\alias=\num \advance\alias by 3 \the\num/\the\alias"),
        "10/10"
    );
    assert_eq!(
        compact(
            r"\newcount\n \n=4 \let\a\n \let\b=\a \multiply\b by 3 \divide\a by 2 \the\n/\the\a/\the\b"
        ),
        "6/6/6"
    );
    assert_eq!(
        compact(
            r"\newcount\n \n=5 \let\a=\n \ifx\a\n EQ\else NE\fi:\the\numexpr\a*2+1\relax:\ifnum\a=5 Y\else N\fi"
        ),
        "EQ:11:Y"
    );

    // 2. Local scoping & \global\let & redefining original register as a macro
    assert_eq!(
        compact(r"\newcount\n \n=7 \let\a=\n {\a=42 \the\n/\the\a} \the\n/\the\a"),
        "{42/42}7/7"
    );
    assert_eq!(
        compact(r"\newcount\n \n=7 {\global\let\ga=\n \advance\ga by 5} \the\n/\the\ga"),
        "{}7/7"
    );
    assert_eq!(
        compact(r"\newcount\n \n=7 {\global\let\ga=\n \global\advance\ga by 5} \the\n/\the\ga"),
        "{}12/12"
    );
    assert_eq!(
        compact(r"\newcount\n \n=7 {\global\let\ga=\n} \advance\ga by 5 \the\n/\the\ga"),
        "{}12/12"
    );
    assert_eq!(
        compact(
            r"\newcount\n \n=7 \let\a=\n \advance\a by 3 \def\n{MACRO} \n/\the\a|{\def\a{LOC}\a}|\the\a"
        ),
        "MACRO/10|{LOC}|10"
    );

    // 3. \countdef and aliasing \countdef
    assert_eq!(
        compact(
            r"\count0=8 \countdef\myreg=0 \let\ra=\myreg \advance\ra by 4 \the\count0/\the\myreg/\the\ra"
        ),
        "12/12/12"
    );

    // 4. Token-limit rollback restores aliased mutations
    let mut engine = Engine::new().with_max_tokens(14);
    let rollback_tex = r"\newcount\n \n=5 \let\a=\n \def\big{aaaaaaaaaaaaaaa}\def\boom{\global\advance\a by 10 \big}\boom \boom TAIL:\the\n/\the\a";
    let out = detokenize(&engine.process(tokenize(rollback_tex)));
    assert!(out.ends_with("TAIL:5/5"), "unexpected rollback: {out}");

    // 5. Undefined \let target still emits LetTargetNotFound
    let res = expand_latex_with_warnings(r"\let\missing\undefinedtarget", false);
    assert!(
        res.warnings.iter().any(|w| matches!(
            w,
            EngineWarning::LetTargetNotFound { name, target }
            if name == "missing" && target == "undefinedtarget"
        )),
        "expected LetTargetNotFound: {:?}",
        res.warnings
    );

    // 6. Aliasing \c@section via \let syncs visible Typst headings and prose \thesection
    let sec_doc = r#"
\documentclass{article}
\begin{document}
\makeatletter
\let\secptr=\c@section
\advance\secptr by 5
\makeatother
\section{Sixth}
AfterSec=\thesection.
\end{document}
"#;
    let sec_typst = latex_document_to_typst(sec_doc);
    if let Some(pdf_text) = compile_typst_to_text("tylax_let_section_ptr", &sec_typst) {
        assert!(pdf_text.contains("6. Sixth"), "{pdf_text}");
        assert!(pdf_text.contains("AfterSec=6."), "{pdf_text}");
    }
}

#[test]
fn page_conditionals_evaluate_at_typst_layout_time_and_preserve_pure_engine() {
    // Pure engine APIs must stay free of internal `\tylaxpageif` / `\tylaxpagedisplay` markers.
    let pure = expand_latex(
        r"\documentclass{article}\begin{document}\ifnum\value{page}>1 L\else F\fi|\ifcase\value{page} Z\or O\else M\fi\end{document}",
    );
    assert!(!pure.contains("tylax"), "{pure}");
    assert!(pure.contains("F|O"), "{pure}");

    let pure_edef = expand_latex(
        r"\documentclass{article}\begin{document}\edef\x{\ifnum\value{page}>1 L\else F\fi}\x\end{document}",
    );
    assert!(!pure_edef.contains("tylax"), "{pure_edef}");
    assert!(pure_edef.contains('F'), "{pure_edef}");

    // Unsafe branches (`secnumdepth`, unbalanced braces) must fall back cleanly.
    let fallback_doc = r#"
\documentclass{article}
\begin{document}
\section{First}
\ifnum\value{page}>1 \setcounter{secnumdepth}{0}\else SafeVal\fi
\section{Second}
\ifnum\value{page}>1 {\else OpenClose\fi
\end{document}
"#;
    let fallback_typst = latex_document_to_typst(fallback_doc);
    assert!(!fallback_typst.contains("tylax"), "{fallback_typst}");
    if let Some(pdf_text) = compile_typst_to_text("tylax_pageif_fallback", &fallback_typst) {
        assert!(pdf_text.contains("1. First"), "{pdf_text}");
        assert!(pdf_text.contains("SafeVal"), "{pdf_text}");
        assert!(pdf_text.contains("2. Second"), "{pdf_text}");
        assert!(pdf_text.contains("OpenClose"), "{pdf_text}");
    }

    let mut overflow_body = String::new();
    for i in 1..=65 {
        overflow_body.push_str(&format!("Overflow paragraph {i}.\n\n"));
    }

    let doc = format!(
        r#"
\documentclass{{article}}
\begin{{document}}
P1=\ifnum\value{{page}}>1 P1LATER(\thepage)\else P1FIRST(\thepage)\fi.
M1=$\ifnum\value{{page}}>1 x\else y\fi$.
C1=\ifcase\value{{page}} Zero\or One\or Two\else Many\fi.
{overflow_body}
OV=\ifnum\value{{page}}>1 OVERLATER(\thepage)\else OVERFIRST(\thepage)\fi.
TP=\ifnum\thepage>1 TPLATER\else TPFIRST\fi.
AR=\ifnum\arabic{{page}}>1 ARLATER\else ARFIRST\fi.
NE=\ifnum\numexpr\value{{page}}+1\relax>2 NELATER\else NEFIRST\fi.
DV=\ifnum\numexpr\value{{page}}/2\relax>1 DVLATER\else DVFIRST\fi.
DVR=\ifnum\numexpr(\value{{page}}+1)/2\relax>1 DVRLATER\else DVRFIRST\fi.
M2=$\ifnum\value{{page}}>1 x\else y\fi$.
C2=\ifcase\value{{page}} Zero\or One\or Two\else Many\fi.
\setcounter{{page}}{{3}}
C3=\ifcase\value{{page}} Zero\or One\or Two\else Many\fi.
\end{{document}}
"#
    );
    let typst = latex_document_to_typst(&doc);
    assert!(!typst.contains("tylaxpage"), "{typst}");
    if let Some(pdf_text) = compile_typst_to_text("tylax_page_conditionals", &typst) {
        for expected in [
            "P1=P1FIRST(1).",
            "M1=𝑦.",
            "C1=One.",
            "OV=OVERLATER(2).",
            "TP=TPLATER.",
            "AR=ARLATER.",
            "NE=NELATER.",
            "DV=DVFIRST.",
            "DVR=DVRLATER.",
            "M2=𝑥.",
            "C2=Two.",
            "C3=Many.",
        ] {
            assert!(
                pdf_text.contains(expected),
                "missing `{expected}` in PDF text:\n{pdf_text}\n--- typst ---\n{typst}"
            );
        }
    }

    let nopre_doc = r#"
\documentclass{article}
\begin{document}
D1=\ifnum\numexpr\value{page}/2\relax>1 YES\else NO\fi.
R1=\ifnum\numexpr(\value{page}+1)/2\relax>1 YES\else NO\fi.
\newpage
D2=\ifnum\numexpr(\value{page}+1)/2\relax>1 YES\else NO\fi.
\newpage
D3=\ifnum\numexpr\value{page}/2\relax>1 YES\else NO\fi.
\end{document}
"#;
    let nopre_typst = latex_document_to_typst_with_options(
        nopre_doc,
        &L2TOptions {
            preamble: PreambleMode::None,
            ..L2TOptions::default()
        },
    );
    if let Some(pdf_text) = compile_typst_to_text("tylax_pageif_nopre", &nopre_typst) {
        assert!(pdf_text.contains("D1=NO."), "{pdf_text}");
        assert!(pdf_text.contains("R1=NO."), "{pdf_text}");
        assert!(pdf_text.contains("D2=YES."), "{pdf_text}");
        assert!(pdf_text.contains("D3=YES."), "{pdf_text}");
    }
}

#[test]
fn cleardoublepage_respects_twoside_and_oneside_document_classes() {
    let book_doc = r#"
\documentclass{book}
\begin{document}
Start=\thepage.
\cleardoublepage
Odd=\thepage|Cond=\ifnum\value{page}>2 P3\else P2\fi.
\newpage
Even=\thepage.
\cleardoublepage
NextOdd=\thepage.
\end{document}
"#;
    let book_pure = expand_latex(book_doc);
    assert!(!book_pure.contains("tylax"), "{book_pure}");
    assert!(
        book_pure.contains("Start=1.")
            && book_pure.contains("Odd=3|Cond=P3.")
            && book_pure.contains("Even=4.")
            && book_pure.contains("NextOdd=5."),
        "{book_pure}"
    );
    let book_typst = latex_document_to_typst(book_doc);
    if let Some(pdf_text) = compile_typst_to_text("tylax_cleardoublepage_book", &book_typst) {
        for expected in ["Start=1.", "Odd=3|Cond=P3.", "Even=4.", "NextOdd=5."] {
            assert!(
                pdf_text.contains(expected),
                "missing `{expected}` in book PDF:\n{pdf_text}\n--- typst ---\n{book_typst}"
            );
        }
    }

    let book_oneside = r#"
\documentclass[oneside]{book}
\begin{document}
Start=\thepage.
\cleardoublepage
After=\thepage.
\end{document}
"#;
    let oneside_typst = latex_document_to_typst(book_oneside);
    if let Some(pdf_text) = compile_typst_to_text("tylax_cleardoublepage_oneside", &oneside_typst) {
        assert!(pdf_text.contains("Start=1."), "{pdf_text}");
        assert!(pdf_text.contains("After=2."), "{pdf_text}");
    }

    let art_twoside = r#"
\documentclass[12pt, % note
  twoside]{article}
\begin{document}
Start=\thepage.
\cleardoublepage
After=\thepage.
\end{document}
"#;
    let art_twoside_pure = expand_latex(art_twoside);
    assert!(art_twoside_pure.contains("After=3."), "{art_twoside_pure}");
    let art_twoside_typst = latex_document_to_typst(art_twoside);
    if let Some(pdf_text) =
        compile_typst_to_text("tylax_cleardoublepage_art_twoside", &art_twoside_typst)
    {
        assert!(pdf_text.contains("Start=1."), "{pdf_text}");
        assert!(pdf_text.contains("After=3."), "{pdf_text}");
    }

    let art_default = r#"
\documentclass{article}
\begin{document}
Start=\thepage.
\cleardoublepage
After=\thepage.
\end{document}
"#;
    let art_typst = latex_document_to_typst(art_default);
    if let Some(pdf_text) = compile_typst_to_text("tylax_cleardoublepage_art", &art_typst) {
        assert!(pdf_text.contains("Start=1."), "{pdf_text}");
        assert!(pdf_text.contains("After=2."), "{pdf_text}");
    }
}

#[test]
fn negative_footnote_counter_syncs_body_marks_footer_and_refs_in_pdf() {
    let doc = r#"
\documentclass{report}
\begin{document}
\chapter{One}
\setcounter{footnote}{-2}
A\footnote{FA\label{fnm1}} P1=\thefootnote.
O\footnote[9]{FOpt} PO=\thefootnote.
B\footnote{FB\label{fn0}} P2=\thefootnote.
C\footnote{FC\label{fn1}} P3=\thefootnote.
D\footnote{FD} P4=\thefootnote.
Refs=\ref{fnm1},\ref{fn0},\ref{fn1}.
\chapter{Two}
\setcounter{footnote}{-2}
\chapter{Three}
R\footnote{AfterChap} PR=\thefootnote.
\end{document}
"#;
    let typst = latex_document_to_typst(doc);
    if let Some(pdf_text) = compile_typst_to_text("tylax_negative_footnotes", &typst) {
        for expected in [
            "A-1 P1=-1.",
            "O9 PO=-1.",
            "B0 P2=0.",
            "C1 P3=1.",
            "D2 P4=2.",
            "-1FA",
            "9FOpt",
            "0FB",
            "1FC",
            "2FD",
            "R1 PR=1.",
            "1AfterChap",
        ] {
            assert!(
                pdf_text.contains(expected),
                "missing `{expected}` in PDF text:\n{pdf_text}\n--- typst ---\n{typst}"
            );
        }
        assert!(
            pdf_text.contains("Refs=−1,0,1.") || pdf_text.contains("Refs=-1,0,1."),
            "missing `Refs=-1,0,1.` in PDF text:\n{pdf_text}\n--- typst ---\n{typst}"
        );
    }
}

#[test]
fn page_markers_never_leak_into_raw_text_commands_or_metadata() {
    let doc = r#"
\documentclass{report}
\title{Draft \thepage}
\begin{document}
\chapter{On page \thepage}
Code=\texttt{Page \thepage}
Cond=\texttt{\ifnum\value{page}>1 later\else first\fi}
Plain=\text{Text \thepage}
Link=\href{https://example.org}{Link \thepage}
\newpage
\texttt{Page \thepage}|\texttt{\ifnum\value{page}>1 later\else first\fi}
\begin{figure}
\caption{Fig on \thepage}
\end{figure}
\end{document}
"#;
    let typst = latex_document_to_typst(doc);
    assert!(
        !typst.contains("\\tylax"),
        "internal marker leaked into Typst output:\n{typst}"
    );
    if let Some(pdf_text) = compile_typst_to_text("tylax_page_no_leaks", &typst) {
        for expected in [
            "1 On page 1",
            "Code=Page 1",
            "Cond=first",
            "Plain=Text 1",
            "Link=Link 1",
            "Page 2|later",
            "Figure 1.1: Fig on 2",
        ] {
            assert!(
                pdf_text.contains(expected),
                "missing `{expected}` in PDF text:\n{pdf_text}\n--- typst ---\n{typst}"
            );
        }
    }
}

#[test]
fn separated_native_heading_labels_attach_to_heading_number_not_following_content() {
    let doc = r#"
\documentclass{article}
\begin{document}
\section{Intro}\label{sec:intro}
\section{Two} Text\footnote{FnOne\label{infn}}\label{afterfn}
AfterFn=\ref{afterfn}|InFn=\ref{infn}.
\section{Three}\begin{enumerate}\item First\end{enumerate}\label{afterenum}
AfterEnum=\ref{afterenum}.
\section{Four}\label{first}\label{second}
Double: Section~\ref{first}|\ref{second}.
Intro: Section~\ref{sec:intro}.
\end{document}
"#;
    let typst = latex_document_to_typst(doc);
    // Immediate `\section{Intro}\label{sec:intro}` stays a native Typst heading label.
    assert!(
        typst.contains("= Intro\n<sec-intro>") || typst.contains("= Intro <sec-intro>"),
        "expected native heading label for immediate \\label:\n{typst}"
    );
    if let Some(pdf_text) = compile_typst_to_text("tylax_separated_heading_labels", &typst) {
        for expected in [
            "AfterFn=2|InFn=1.",
            "AfterEnum=3.",
            "Double: Section 4|4.",
            "Intro: Section 1.",
        ] {
            assert!(
                pdf_text.contains(expected),
                "missing `{expected}` in PDF text:\n{pdf_text}\n--- typst ---\n{typst}"
            );
        }
    }
}

#[test]
fn untaken_page_conditional_macros_do_not_pollute_counters() {
    let doc = r#"
\documentclass{article}
\newcommand{\bump}{\setcounter{section}{10}}
\newcommand{\bumpwrap}{\bump}
\begin{document}
\ifnum\value{page}>1 \bumpwrap\else \fi
\section{First}
Sec=\thesection.
\ifnum\value{page}>1 \def\act{\setcounter{section}{10}}\else \def\act{}\fi
\act
\ifnum\value{page}>1 \renewcommand{\textbf}[1]{[#1]}\fi
\textbf{KeepBold}.
\section{Second}
Sec2=\thesection.
\end{document}
"#;
    let pure = expand_latex(doc);
    assert!(!pure.contains("tylax"), "{pure}");
    assert!(
        pure.contains("Sec=1.")
            && pure.contains("Sec2=2.")
            && pure.contains("KeepBold")
            && !pure.contains("11"),
        "{pure}"
    );

    let typst = latex_document_to_typst(doc);
    assert!(
        !typst.contains("\\bump") && !typst.contains("\\tylax"),
        "counter mutation leaked into Typst:\n{typst}"
    );
    if let Some(pdf_text) = compile_typst_to_text("tylax_untaken_branch_isolation", &typst) {
        assert!(
            !pdf_text.contains("11"),
            "counter pollution leaked into PDF:\n{pdf_text}\n--- typst ---\n{typst}"
        );
        for expected in ["1. First", "Sec=1.", "KeepBold.", "2. Second", "Sec2=2."] {
            assert!(
                pdf_text.contains(expected),
                "missing `{expected}` in PDF text:\n{pdf_text}\n--- typst ---\n{typst}"
            );
        }
    }
}

#[test]
fn cleardoublepage_after_manual_setcounter_page_lands_on_odd_page_in_pdf() {
    let book_doc = r#"
\documentclass{book}
\begin{document}
\setcounter{page}{2}
Before=\thepage.
\cleardoublepage
After=\thepage.
\setcounter{page}{9}
\cleardoublepage
StillOdd=\thepage.
\end{document}
"#;
    let book_pure = expand_latex(book_doc);
    assert!(!book_pure.contains("tylax"), "{book_pure}");
    assert!(
        book_pure.contains("After=3.") && book_pure.contains("StillOdd=11."),
        "{book_pure}"
    );
    let book_typst = latex_document_to_typst(book_doc);
    if let Some(pdf_text) = compile_typst_to_text("tylax_cdp_setcounter_book", &book_typst) {
        for expected in ["Before=2.", "After=3.", "StillOdd=11."] {
            assert!(
                pdf_text.contains(expected),
                "missing `{expected}` in book PDF:\n{pdf_text}\n--- typst ---\n{book_typst}"
            );
        }
    }

    let twoside_doc = r#"
\documentclass[twoside]{article}
\begin{document}
\setcounter{page}{2}
Before=\thepage.
\cleardoublepage
After=\thepage.
\end{document}
"#;
    let twoside_typst = latex_document_to_typst(twoside_doc);
    if let Some(pdf_text) = compile_typst_to_text("tylax_cdp_setcounter_twoside", &twoside_typst) {
        assert!(pdf_text.contains("Before=2."), "{pdf_text}");
        assert!(pdf_text.contains("After=3."), "{pdf_text}");
    }
}

#[test]
fn natural_pagination_preserves_macro_definitions_in_page_conditionals() {
    let mut overflow_body = String::new();
    for i in 1..=65 {
        overflow_body.push_str(&format!("Overflow macro paragraph {i}.\n\n"));
    }

    let doc = format!(
        r#"
\documentclass{{article}}
\begin{{document}}
\ifnum\value{{page}}>1 \def\ponemsg{{Later}}\else \def\ponemsg{{First}}\fi
P1=\ponemsg.
{overflow_body}
StillP1=\ponemsg.
\ifnum\value{{page}}>1 \def\ptwomsg{{Later(\thepage)}}\else \def\ptwomsg{{First(\thepage)}}\fi
P2=\ptwomsg|Code=\texttt{{\ptwomsg}}.
\ifnum\value{{page}}>1 \newcommand{{\badge}}[1]{{\textbf{{L:#1}}}}\else \newcommand{{\badge}}[1]{{\emph{{F:#1}}}}\fi
Badge=\badge{{ok}}.
\ifcase\value{{page}} \def\clbl{{Zero}}\or \def\clbl{{One}}\or \def\clbl{{Two}}\else \def\clbl{{Many}}\fi
Case=\clbl.
Mono=\texttt{{\ifnum\value{{page}}>1 \def\inm{{In2}}\else \def\inm{{In1}}\fi \inm}}.
\ifnum\value{{page}}>1 \def\makemsg{{\def\innermsg{{Nested2}}}}\else \def\makemsg{{\def\innermsg{{Nested1}}}}\fi
\makemsg
Nested=\innermsg.
\end{{document}}
"#
    );
    let pure = expand_latex(&doc);
    assert!(!pure.contains("tylax"), "{pure}");

    let typst = latex_document_to_typst(&doc);
    assert!(!typst.contains("\\tylax"), "{typst}");
    if let Some(pdf_text) = compile_typst_to_text("tylax_overflow_macro_pageif", &typst) {
        for expected in [
            "P1=First.",
            "StillP1=First.",
            "P2=Later(2)|Code=Later(2).",
            "Badge=L:ok.",
            "Case=Two.",
            "Mono=In2.",
            "Nested=Nested2.",
        ] {
            assert!(
                pdf_text.contains(expected),
                "missing `{expected}` in PDF text:\n{pdf_text}\n--- typst ---\n{typst}"
            );
        }
    }
}

#[test]
fn pageref_compiles_and_resolves_real_page_numbers_across_targets_in_pdf() {
    let mut overflow_body = String::new();
    for i in 1..=42 {
        overflow_body.push_str(&format!("Pageref overflow paragraph {i}.\n\n"));
    }

    let doc = format!(
        r#"
\documentclass{{article}}
\begin{{document}}
\section{{First}}\label{{s1}}
\section{{SepFn}} Text\footnote{{FnNote}}\label{{afterfn}}
ForwardS2=\pageref{{s2}}|S1=\pageref{{s1}}|SepFn=\pageref{{afterfn}}|Eq=\pageref{{eq:one}}|Fig=\pageref{{fig:one}}|Missing=\pageref{{missing}}.
{overflow_body}
\section{{Second}}\label{{s2}}
\begin{{equation}}a=b\label{{eq:one}}\end{{equation}}
\begin{{figure}}\caption{{F}}\label{{fig:one}}\end{{figure}}
BackS2=\pageref{{s2}}.
\newpage
\pagenumbering{{roman}}
\setcounter{{page}}{{3}}
\section{{Roman}}\label{{s3}}
BackRoman=\pageref{{s3}}.
\newpage
\pagenumbering{{arabic}}
\section{{Arabic}}\label{{s4}}
BackArab=\pageref{{s4}}|StillRom=\pageref{{s3}}.
\end{{document}}
"#
    );
    let typst = latex_document_to_typst(&doc);
    assert!(
        !typst.contains("#locate"),
        "obsolete #locate leaked into Typst output:\n{typst}"
    );
    if let Some(pdf_text) = compile_typst_to_text("tylax_pageref_pdf", &typst) {
        for expected in [
            "ForwardS2=2|S1=1|SepFn=1|Eq=2|Fig=2|Missing=??.",
            "BackS2=2.",
            "BackRoman=iii.",
            "BackArab=1|StillRom=iii.",
        ] {
            assert!(
                pdf_text.contains(expected),
                "missing `{expected}` in PDF text:\n{pdf_text}\n--- typst ---\n{typst}"
            );
        }
    }

    let nopre_typst = latex_document_to_typst_with_options(
        &doc,
        &L2TOptions {
            preamble: PreambleMode::None,
            ..L2TOptions::default()
        },
    );
    if let Some(pdf_text) = compile_typst_to_text("tylax_pageref_nopre", &nopre_typst) {
        for expected in [
            "ForwardS2=2|S1=1|SepFn=1|Eq=2|Fig=2|Missing=??.",
            "BackS2=2.",
            "BackRoman=iii.",
            "BackArab=1|StillRom=iii.",
        ] {
            assert!(
                pdf_text.contains(expected),
                "missing `{expected}` in nopre PDF text:\n{pdf_text}\n--- typst ---\n{nopre_typst}"
            );
        }
    }
}

#[test]
fn ifx_on_page_conditional_let_macros_matches_on_page_one_and_after_overflow() {
    let mut overflow_body = String::new();
    for i in 1..=65 {
        overflow_body.push_str(&format!("Ifx overflow paragraph {i}.\n\n"));
    }

    let doc = format!(
        r#"
\documentclass{{article}}
\begin{{document}}
\def\a{{ONE}}
\def\b{{TWO}}
\ifnum\value{{page}}>1 \let\cur=\b\else \let\cur=\a\fi
\let\curb=\cur
\def\other{{ONE}}
P1Cur=\cur|SameOne=\ifx\cur\a Yes\else No\fi|Alias=\ifx\curb\cur Same\else Diff\fi|Other=\ifx\cur\other Yes\else No\fi.
{overflow_body}
\ifnum\value{{page}}>1 \let\curp=\b\else \let\curp=\a\fi
P2Cur=\curp|MatchA=\ifx\curp\a Yes\else No\fi|MatchB=\ifx\curp\b Yes\else No\fi.
\end{{document}}
"#
    );
    let pure = expand_latex(&doc);
    assert!(!pure.contains("tylax"), "{pure}");

    let typst = latex_document_to_typst(&doc);
    assert!(!typst.contains("\\tylax"), "{typst}");
    if let Some(pdf_text) = compile_typst_to_text("tylax_ifx_page_let", &typst) {
        for expected in [
            "P1Cur=ONE|SameOne=Yes|Alias=Same|Other=Yes.",
            "P2Cur=TWO|MatchA=No|MatchB=Yes.",
        ] {
            assert!(
                pdf_text.contains(expected),
                "missing `{expected}` in PDF text:\n{pdf_text}\n--- typst ---\n{typst}"
            );
        }
    }

    let nopre_typst = latex_document_to_typst_with_options(
        &doc,
        &L2TOptions {
            preamble: PreambleMode::None,
            ..L2TOptions::default()
        },
    );
    if let Some(pdf_text) = compile_typst_to_text("tylax_ifx_page_let_nopre", &nopre_typst) {
        assert!(
            pdf_text.contains("P1Cur=ONE|SameOne=Yes|Alias=Same|Other=Yes."),
            "{pdf_text}"
        );
        assert!(
            pdf_text.contains("P2Cur=TWO|MatchA=No|MatchB=Yes."),
            "{pdf_text}"
        );
    }
}

#[test]
fn natural_pagination_page_branches_combine_macros_and_counters_in_pdf() {
    let mut overflow_body = String::new();
    for i in 1..=65 {
        overflow_body.push_str(&format!("Combined branch paragraph {i}.\n\n"));
    }

    let doc = format!(
        r#"
\documentclass{{article}}
\newcounter{{itemcnt}}
\newcount\regcnt
\begin{{document}}
\regcnt=4
{overflow_body}
\ifnum\value{{page}}>1
  \def\lbl{{Later}}
  \let\alias=\lbl
  \setcounter{{itemcnt}}{{7}}
  \advance\regcnt by 9
  \setcounter{{section}}{{5}}
  \setcounter{{equation}}{{9}}
\else
  \def\lbl{{First}}
  \let\alias=\lbl
  \setcounter{{itemcnt}}{{2}}
  \advance\regcnt by 1
  \setcounter{{section}}{{1}}
  \setcounter{{equation}}{{2}}
\fi
\section{{After}}\label{{sec:after}}
\begin{{equation}}x=1\label{{eq:after}}\end{{equation}}
Mix=\lbl-\alias-\theitemcnt-\the\regcnt-\thesection-\theequation|Code=\texttt{{\theitemcnt:\lbl}}|AfterRef=\ref{{sec:after}},\eqref{{eq:after}}|DynCond=\ifnum\value{{itemcnt}}>5 Hi\else Lo\fi.
\end{{document}}
"#
    );
    let pure = expand_latex(&doc);
    assert!(!pure.contains("tylax"), "{pure}");

    let typst = latex_document_to_typst(&doc);
    assert!(!typst.contains("\\tylax"), "{typst}");
    if let Some(pdf_text) = compile_typst_to_text("tylax_combined_macro_counter", &typst) {
        for expected in [
            "6. After",
            "(10)",
            "Mix=Later-Later-7-13-6-10|Code=7:Later|AfterRef=Section 6,(10)|DynCond=Hi.",
        ] {
            assert!(
                pdf_text.contains(expected),
                "missing `{expected}` in PDF text:\n{pdf_text}\n--- typst ---\n{typst}"
            );
        }
    }

    let nopre_doc = doc.replace(r"|AfterRef=\ref{sec:after},\eqref{eq:after}", "");
    let nopre_typst = latex_document_to_typst_with_options(
        &nopre_doc,
        &L2TOptions {
            preamble: PreambleMode::None,
            ..L2TOptions::default()
        },
    );
    if let Some(pdf_text) =
        compile_typst_to_text("tylax_combined_macro_counter_nopre", &nopre_typst)
    {
        assert!(
            pdf_text.contains("Mix=Later-Later-7-13-6-10|Code=7:Later|DynCond=Hi."),
            "{pdf_text}\n--- typst ---\n{nopre_typst}"
        );
    }
}

#[test]
fn cleardoublepage_at_blank_page_top_adds_no_extra_blank_pages_in_pdf() {
    let book_doc = r#"
\documentclass{book}
\begin{document}
\cleardoublepage
Start=\thepage.
\cleardoublepage
\cleardoublepage
Mid=\thepage.
\newpage
\cleardoublepage
End=\thepage.
\end{document}
"#;
    let book_typst = latex_document_to_typst(book_doc);
    if let Some(pdf_text) = compile_typst_to_text("tylax_cdp_blank_book", &book_typst) {
        for expected in ["Start=1.", "Mid=3.", "End=5."] {
            assert!(
                pdf_text.contains(expected),
                "missing `{expected}` in PDF:\n{pdf_text}\n--- typst ---\n{book_typst}"
            );
        }
        assert_eq!(
            pdf_text.matches('\u{0c}').count(),
            5,
            "expected 5 pages in PDF:\n{pdf_text}\n--- typst ---\n{book_typst}"
        );
    }

    let blank_even_doc = r#"
\documentclass{book}
\begin{document}
\setcounter{page}{2}
\cleardoublepage
AfterTwo=\thepage.
\end{document}
"#;
    let blank_even_typst = latex_document_to_typst(blank_even_doc);
    if let Some(pdf_text) = compile_typst_to_text("tylax_cdp_blank_even_book", &blank_even_typst) {
        assert!(pdf_text.contains("AfterTwo=3."), "{pdf_text}");
        assert_eq!(
            pdf_text.matches('\u{0c}').count(),
            2,
            "expected 2 pages in PDF:\n{pdf_text}\n--- typst ---\n{blank_even_typst}"
        );
    }

    let oneside_doc = r#"
\documentclass{article}
\begin{document}
\cleardoublepage
One=\thepage.
\end{document}
"#;
    let oneside_typst = latex_document_to_typst(oneside_doc);
    if let Some(pdf_text) = compile_typst_to_text("tylax_cdp_blank_oneside", &oneside_typst) {
        assert!(pdf_text.contains("One=1."), "{pdf_text}");
        assert_eq!(
            pdf_text.matches('\u{0c}').count(),
            1,
            "expected 1 page in PDF:\n{pdf_text}\n--- typst ---\n{oneside_typst}"
        );
    }
}

#[test]
fn custom_thepage_format_propagates_to_pageref_in_pdf() {
    let doc = r#"
\documentclass{article}
\renewcommand{\thepage}{Page-\arabic{page}}
\begin{document}
\setcounter{page}{7}
\section{Seven}\label{s7}
Here=\thepage|Ref=\pageref{s7}.
\newpage
\renewcommand{\thepage}{B-\roman{page}}
\setcounter{page}{4}
\section{BodyRoman}\label{sb}
HereBody=\thepage|RefBody=\pageref{sb}|KeepOld=\pageref{s7}.
\newpage
{\renewcommand{\thepage}{Tmp-\arabic{page}}\setcounter{page}{2} InGroup=\thepage\label{sg}|RefG=\pageref{sg}}
AfterGroup=\thepage|StillG=\pageref{sg}.
\newpage
\pagenumbering{roman}
\setcounter{page}{5}
\section{RealRoman}\label{sr}
Last=\pageref{sr}|OldSeven=\pageref{s7}.
\end{document}
"#;
    let pure = expand_latex(doc);
    assert!(!pure.contains("tylax"), "{pure}");

    let typst = latex_document_to_typst(doc);
    assert!(!typst.contains("#locate"), "{typst}");
    if let Some(pdf_text) = compile_typst_to_text("tylax_custom_thepage_pageref", &typst) {
        for expected in [
            "Here=Page-7|Ref=Page-7.",
            "HereBody=B-iv|RefBody=B-iv|KeepOld=Page-7.",
            "InGroup=Tmp-2|RefG=B-ii",
            "AfterGroup=B-ii|StillG=B-ii.",
            "Last=v|OldSeven=Page-7.",
        ] {
            assert!(
                pdf_text.contains(expected),
                "missing `{expected}` in PDF text:\n{pdf_text}\n--- typst ---\n{typst}"
            );
        }
    }

    let nopre_typst = latex_document_to_typst_with_options(
        doc,
        &L2TOptions {
            preamble: PreambleMode::None,
            ..L2TOptions::default()
        },
    );
    if let Some(pdf_text) =
        compile_typst_to_text("tylax_custom_thepage_pageref_nopre", &nopre_typst)
    {
        for expected in [
            "Here=Page-7|Ref=Page-7.",
            "HereBody=B-iv|RefBody=B-iv|KeepOld=Page-7.",
            "InGroup=Tmp-2|RefG=B-ii",
            "AfterGroup=B-ii|StillG=B-ii.",
            "Last=v|OldSeven=Page-7.",
        ] {
            assert!(
                pdf_text.contains(expected),
                "missing `{expected}` in nopre PDF text:\n{pdf_text}\n--- typst ---\n{nopre_typst}"
            );
        }
    }
}

#[test]
fn one_sided_counter_and_macro_page_branches_match_pdf() {
    let mut overflow_body = String::new();
    for i in 1..=65 {
        overflow_body.push_str(&format!("One-sided branch paragraph {i}.\n\n"));
    }

    let doc = format!(
        r#"
\documentclass{{article}}
\begin{{document}}
{overflow_body}
\ifnum\value{{page}}>1 \def\lbl{{Later}}\setcounter{{section}}{{10}}\else \def\lbl{{First}}\fi
\section{{After}}\label{{sec:after}}
Lbl=\lbl|Sec=\thesection|Ref=\ref{{sec:after}}.
\end{{document}}
"#
    );
    let pure = expand_latex(&doc);
    assert!(!pure.contains("tylax"), "{pure}");

    let typst = latex_document_to_typst(&doc);
    assert!(!typst.contains("\\tylax"), "{typst}");
    if let Some(pdf_text) = compile_typst_to_text("tylax_one_sided_page_sec_p2", &typst) {
        for expected in ["11. After", "Lbl=Later|Sec=11|Ref=Section 11."] {
            assert!(
                pdf_text.contains(expected),
                "missing `{expected}` in PDF text:\n{pdf_text}\n--- typst ---\n{typst}"
            );
        }
    }

    let nopre_doc = doc.replace(r"|Ref=\ref{sec:after}", "");
    let nopre_typst = latex_document_to_typst_with_options(
        &nopre_doc,
        &L2TOptions {
            preamble: PreambleMode::None,
            ..L2TOptions::default()
        },
    );
    if let Some(pdf_text) = compile_typst_to_text("tylax_one_sided_page_sec_p2_nopre", &nopre_typst)
    {
        assert!(
            pdf_text.contains("Lbl=Later|Sec=11."),
            "{pdf_text}\n--- typst ---\n{nopre_typst}"
        );
    }

    // Page 1 control with the exact same one-sided conditional must stay on the else arm.
    let page1_doc = r#"
\documentclass{article}
\begin{document}
\ifnum\value{page}>1 \def\lbl{Later}\setcounter{section}{10}\else \def\lbl{First}\fi
\section{Before}\label{sec:before}
Lbl=\lbl|Sec=\thesection|Ref=\ref{sec:before}.
\end{document}
"#;
    let page1_typst = latex_document_to_typst(page1_doc);
    if let Some(pdf_text) = compile_typst_to_text("tylax_one_sided_page_sec_p1", &page1_typst) {
        for expected in ["1. Before", "Lbl=First|Sec=1|Ref=Section 1."] {
            assert!(
                pdf_text.contains(expected),
                "missing `{expected}` in page 1 PDF text:\n{pdf_text}\n--- typst ---\n{page1_typst}"
            );
        }
    }
    let page1_nopre_doc = page1_doc.replace(r"|Ref=\ref{sec:before}", "");
    let page1_nopre_typst = latex_document_to_typst_with_options(
        &page1_nopre_doc,
        &L2TOptions {
            preamble: PreambleMode::None,
            ..L2TOptions::default()
        },
    );
    if let Some(pdf_text) =
        compile_typst_to_text("tylax_one_sided_page_sec_p1_nopre", &page1_nopre_typst)
    {
        assert!(
            pdf_text.contains("Lbl=First|Sec=1."),
            "{pdf_text}\n--- typst ---\n{page1_nopre_typst}"
        );
    }
}

#[test]
fn one_sided_hierarchical_counter_and_local_redef_in_page_branches_pdf() {
    let mut overflow_body = String::new();
    for i in 1..=65 {
        overflow_body.push_str(&format!("Hierarchical overflow paragraph {i}.\n\n"));
    }

    // Cascading parent lazy init (`thesubsection` -> `thesection`) + local one-sided `\renewcommand{\thesection}`.
    let article_doc = format!(
        r#"
\documentclass{{article}}
\begin{{document}}
{overflow_body}
\ifnum\value{{page}}>1 \setcounter{{subsection}}{{4}}\else \fi
\subsection{{Sub}}
Sub=\thesubsection.
{{\ifnum\value{{page}}>1 \setcounter{{section}}{{10}}\renewcommand{{\thesection}}{{S-\arabic{{section}}}}\else \fi InGrp=\thesection}}
OutGrp=\thesection.
\section{{After}}
AfterSec=\thesection.
\end{{document}}
"#
    );
    let pure = expand_latex(&article_doc);
    assert!(!pure.contains("tylax"), "{pure}");

    let article_typst = latex_document_to_typst(&article_doc);
    assert!(!article_typst.contains("\\tylax"), "{article_typst}");
    if let Some(pdf_text) = compile_typst_to_text("tylax_one_sided_hier_article", &article_typst) {
        for expected in [
            "0.5. Sub",
            "Sub=0.5.",
            "InGrp=S-10",
            "OutGrp=10.",
            "11. After",
            "AfterSec=11.",
        ] {
            assert!(
                pdf_text.contains(expected),
                "missing `{expected}` in article PDF:\n{pdf_text}\n--- typst ---\n{article_typst}"
            );
        }
    }

    let article_nopre = latex_document_to_typst_with_options(
        &article_doc,
        &L2TOptions {
            preamble: PreambleMode::None,
            ..L2TOptions::default()
        },
    );
    if let Some(pdf_text) =
        compile_typst_to_text("tylax_one_sided_hier_article_nopre", &article_nopre)
    {
        for expected in ["Sub=0.5.", "InGrp=S-10", "OutGrp=10.", "AfterSec=11."] {
            assert!(
                pdf_text.contains(expected),
                "missing `{expected}` in article nopre PDF:\n{pdf_text}\n--- typst ---\n{article_nopre}"
            );
        }
    }

    // Chapter-conditional cascading lazy init (`theequation` -> `thechapter`) in `report`.
    let report_doc = format!(
        r#"
\documentclass{{report}}
\begin{{document}}
{overflow_body}
\ifnum\value{{page}}>1 \setcounter{{chapter}}{{2}}\setcounter{{equation}}{{5}}\else \fi
\begin{{equation}}x=1\end{{equation}}
Eq=\theequation.
\end{{document}}
"#
    );
    let report_pure = expand_latex(&report_doc);
    assert!(!report_pure.contains("tylax"), "{report_pure}");

    let report_typst = latex_document_to_typst(&report_doc);
    assert!(!report_typst.contains("\\tylax"), "{report_typst}");
    if let Some(pdf_text) = compile_typst_to_text("tylax_one_sided_report_eq", &report_typst) {
        for expected in ["(2.6)", "Eq=2.6."] {
            assert!(
                pdf_text.contains(expected),
                "missing `{expected}` in report PDF:\n{pdf_text}\n--- typst ---\n{report_typst}"
            );
        }
    }

    let report_nopre = latex_document_to_typst_with_options(
        &report_doc,
        &L2TOptions {
            preamble: PreambleMode::None,
            ..L2TOptions::default()
        },
    );
    if let Some(pdf_text) = compile_typst_to_text("tylax_one_sided_report_eq_nopre", &report_nopre)
    {
        assert!(
            pdf_text.contains("Eq=2.6."),
            "missing `Eq=2.6.` in report nopre PDF:\n{pdf_text}\n--- typst ---\n{report_nopre}"
        );
    }
}

#[test]
fn math_fragment_unlabeled_align_preserves_alignment_in_pdf() {
    let input = r#"\begin{align}
a + b + c &= 1 \\
x &= 2
\end{align}"#;
    let frag = latex_to_typst(input);
    assert!(
        !frag.contains("#_tylax_align") && frag.matches('$').count() == 2 && frag.contains('&'),
        "unlabeled align fragment must stay one Typst aligned equation: {frag}"
    );
    let typst_doc = format!("#set page(paper: \"a4\")\n{frag}\n");
    if let Some(pdf_text) = compile_typst_to_text("tylax_math_frag_align", &typst_doc) {
        assert!(pdf_text.contains("=1"), "{pdf_text}");
        assert!(pdf_text.contains("=2"), "{pdf_text}");
    }
    if let Some(bbox) = compile_typst_to_bbox("tylax_math_frag_align_bbox", &typst_doc) {
        let (lhs_xmin, _) = find_bbox_word_bounds(&bbox, "𝑎+𝑏+𝑐");
        let (_, wide_xmax) = find_bbox_word_bounds(&bbox, "=1");
        let (narrow_xmin, narrow_xmax) = find_bbox_word_bounds(&bbox, "=2");
        assert!(
            lhs_xmin + 10.0 < narrow_xmin,
            "wider LHS must extend further left: lhs={lhs_xmin}, narrow={narrow_xmin}\n{bbox}"
        );
        assert!(
            (wide_xmax - narrow_xmax).abs() < 0.2,
            "unlabeled align rows in --math fragment must align `=`: wide={wide_xmax}, narrow={narrow_xmax}\n{bbox}"
        );
    }

    let starred = r#"\begin{align*}
a + b &= 1 \\
x &= 2
\end{align*}"#;
    let starred_frag = latex_to_typst(starred);
    assert!(
        starred_frag.contains("numbering: none") && starred_frag.contains('\\'),
        "{starred_frag}"
    );
}

#[test]
fn deep_nested_page_conditionals_part_counter_and_strict_fallback_diagnostics() {
    let mut overflow_body = String::new();
    for i in 1..=65 {
        overflow_body.push_str(&format!("Deep page branch paragraph {i}.\n\n"));
    }

    // 6-level nested page conditional + one-sided `\setcounter{part}{2}` after natural pagination.
    let deep_and_part_doc = format!(
        r#"
\documentclass{{article}}
\begin{{document}}
{overflow_body}
Deep6=\ifnum\value{{page}}>1 \ifnum\value{{page}}>1 \ifnum\value{{page}}>1 \ifnum\value{{page}}>1 \ifnum\value{{page}}>1 \ifnum\value{{page}}>1 L6\else R6\fi\else R5\fi\else R4\fi\else R3\fi\else R2\fi\else R1\fi.
PartBranch=\ifnum\value{{page}}>1 \setcounter{{part}}{{2}}Later\else First\fi.
\part{{Closing}}
PartVal=\thepart.
\end{{document}}
"#
    );
    let pure = expand_latex(&deep_and_part_doc);
    assert!(!pure.contains("tylax"), "{pure}");

    let res = latex_to_typst_with_diagnostics_options(&deep_and_part_doc, L2TOptions::default());
    assert!(
        res.warnings.is_empty(),
        "6-level page conditional and part branch must not fall back: {:?}",
        res.warnings
    );
    if let Some(pdf_text) = compile_typst_to_text("tylax_deep6_part_p2", &res.output) {
        for expected in ["Deep6=L6.", "PartBranch=Later.", "Part III", "PartVal=III."] {
            assert!(
                pdf_text.contains(expected),
                "missing `{expected}` in Page 2 PDF:\n{pdf_text}\n--- typst ---\n{}",
                res.output
            );
        }
    }

    let nopre_res = latex_to_typst_with_diagnostics_options(
        &deep_and_part_doc,
        L2TOptions {
            preamble: PreambleMode::None,
            ..L2TOptions::default()
        },
    );
    assert!(nopre_res.warnings.is_empty(), "{:?}", nopre_res.warnings);
    if let Some(pdf_text) = compile_typst_to_text("tylax_deep6_part_p2_nopre", &nopre_res.output) {
        for expected in ["Deep6=L6.", "PartBranch=Later.", "Part III", "PartVal=III."] {
            assert!(
                pdf_text.contains(expected),
                "missing `{expected}` in Page 2 nopre PDF:\n{pdf_text}\n--- typst ---\n{}",
                nopre_res.output
            );
        }
    }

    // Page 1 control for the dynamic part branch stays on Part I.
    let part_p1_doc = r#"
\documentclass{article}
\begin{document}
PartBranch=\ifnum\value{page}>1 \setcounter{part}{2}Later\else First\fi.
\part{Opening}
PartVal=\thepart.
\end{document}
"#;
    let p1_res = latex_to_typst_with_diagnostics_options(part_p1_doc, L2TOptions::default());
    assert!(p1_res.warnings.is_empty(), "{:?}", p1_res.warnings);
    if let Some(pdf_text) = compile_typst_to_text("tylax_deep_part_p1", &p1_res.output) {
        for expected in ["PartBranch=First.", "Part I", "PartVal=I."] {
            assert!(
                pdf_text.contains(expected),
                "missing `{expected}` in Page 1 PDF:\n{pdf_text}\n--- typst ---\n{}",
                p1_res.output
            );
        }
    }

    // Unsupported static fallback (`secnumdepth` or 18-level nesting > limit 16) must warn loudly.
    let mut nest18_open = String::new();
    let mut nest18_close = String::new();
    for _ in 0..18 {
        nest18_open.push_str(r"\ifnum\value{page}>1 ");
        nest18_close.push_str(r"\else F\fi");
    }
    let nest18_doc =
        format!("\\documentclass{{article}}\n\\begin{{document}}\n{nest18_open}L{nest18_close}\n\\end{{document}}\n");
    let nest18_res = latex_to_typst_with_diagnostics_options(&nest18_doc, L2TOptions::default());
    assert!(
        nest18_res
            .warnings
            .iter()
            .any(|w| w.message.contains("page-dependent conditional")),
        "18-level fallback must emit diagnostic warning: {:?}",
        nest18_res.warnings
    );

    let secnum_fallback_doc = r#"
\documentclass{article}
\begin{document}
\ifnum\value{page}>1 \setcounter{secnumdepth}{0}\else Safe\fi
\end{document}
"#;
    let secnum_res =
        latex_to_typst_with_diagnostics_options(secnum_fallback_doc, L2TOptions::default());
    assert!(
        secnum_res
            .warnings
            .iter()
            .any(|w| w.message.contains("page-dependent conditional")),
        "unsafe fallback must emit diagnostic warning: {:?}",
        secnum_res.warnings
    );

    #[cfg(feature = "cli")]
    {
        let mut dir = std::env::temp_dir();
        let unique = format!(
            "tylax_strict_fallback_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        );
        dir.push(unique);
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let in_path = dir.join("fallback.tex");
        std::fs::write(&in_path, secnum_fallback_doc).expect("write tex");
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_t2l"))
            .arg(&in_path)
            .arg("--strict")
            .output()
            .expect("run t2l --strict");
        let _ = std::fs::remove_dir_all(&dir);
        assert!(
            !out.status.success(),
            "t2l --strict must fail when page conditional falls back statically"
        );
    }
}

#[test]
fn theorem_labels_and_newtheorem_sync_counters_and_refs_in_pdf() {
    // 1. Consecutive built-in theorems inside a section get distinct theorem numbers (`1`, `2`).
    let builtin_doc = r#"
\documentclass{article}
\begin{document}
\section{Intro}\label{sec:intro}
\begin{theorem}\label{t1}First result.\end{theorem}
\begin{theorem}\label{t_2}Second result.\end{theorem}
Refs=Theorem~\ref{t1}, \ref{t_2}|Sec=\ref{sec:intro}.
\end{document}
"#;
    let pure_builtin = expand_latex(builtin_doc);
    assert!(!pure_builtin.contains("tylax"), "{pure_builtin}");

    let builtin_typst = latex_document_to_typst(builtin_doc);
    assert!(!builtin_typst.contains("\\tylax"), "{builtin_typst}");
    if let Some(pdf_text) = compile_typst_to_text("tylax_thm_builtin", &builtin_typst) {
        for expected in [
            "Theorem 1.",
            "Theorem 2.",
            "Refs=Theorem 1, 2|Sec=Section 1.",
        ] {
            assert!(
                pdf_text.contains(expected),
                "missing `{expected}` in builtin theorem PDF:\n{pdf_text}\n--- typst ---\n{builtin_typst}"
            );
        }
    }

    let builtin_nopre_doc = builtin_doc.replace(r"|Sec=\ref{sec:intro}", "");
    let builtin_nopre = latex_document_to_typst_with_options(
        &builtin_nopre_doc,
        &L2TOptions {
            preamble: PreambleMode::None,
            ..L2TOptions::default()
        },
    );
    if let Some(pdf_text) = compile_typst_to_text("tylax_thm_builtin_nopre", &builtin_nopre) {
        for expected in ["Theorem 1.", "Theorem 2.", "Refs=Theorem 1, 2."] {
            assert!(
                pdf_text.contains(expected),
                "missing `{expected}` in builtin theorem nopre PDF:\n{pdf_text}\n--- typst ---\n{builtin_nopre}"
            );
        }
    }

    // 2. `\newtheorem` with `[within]` reset, `[shared]` counter, and `*` unnumbered form.
    let custom_doc = r#"
\documentclass{article}
\newtheorem{mythm}{My Theorem}[section]
\newtheorem{mylem}[mythm]{My Lemma}
\newtheorem*{mynote}{Note}
\begin{document}
\section{First}\label{s1}
\begin{mythm}\label{mt1}Alpha.\end{mythm}
\begin{mylem}\label{ml_2}Beta.\end{mylem}
\begin{mynote}Unnumbered note.\end{mynote}
\section{Second}
\begin{mythm}\label{mt2}Gamma.\end{mythm}
Refs=\ref{mt1},\ref{ml_2},\ref{mt2}|The=\themythm|Lem=\themylem.
\end{document}
"#;
    let pure_custom = expand_latex(custom_doc);
    assert!(!pure_custom.contains("tylax"), "{pure_custom}");
    assert!(pure_custom.contains("The=2.1|Lem=2.1."), "{pure_custom}");

    let custom_typst = latex_document_to_typst(custom_doc);
    assert!(!custom_typst.contains("\\tylax"), "{custom_typst}");
    if let Some(pdf_text) = compile_typst_to_text("tylax_thm_newtheorem", &custom_typst) {
        for expected in [
            "My Theorem 1.1.",
            "My Lemma 1.2.",
            "Note.",
            "Unnumbered note.",
            "My Theorem 2.1.",
            "Refs=1.1,1.2,2.1|The=2.1|Lem=2.1.",
        ] {
            assert!(
                pdf_text.contains(expected),
                "missing `{expected}` in custom theorem PDF:\n{pdf_text}\n--- typst ---\n{custom_typst}"
            );
        }
        assert!(
            !pdf_text.contains("Note 1."),
            "starred theorem must stay unnumbered:\n{pdf_text}"
        );
    }

    let custom_nopre = latex_document_to_typst_with_options(
        custom_doc,
        &L2TOptions {
            preamble: PreambleMode::None,
            ..L2TOptions::default()
        },
    );
    if let Some(pdf_text) = compile_typst_to_text("tylax_thm_newtheorem_nopre", &custom_nopre) {
        for expected in [
            "My Theorem 1.1.",
            "My Lemma 1.2.",
            "Note.",
            "My Theorem 2.1.",
            "Refs=1.1,1.2,2.1|The=2.1|Lem=2.1.",
        ] {
            assert!(
                pdf_text.contains(expected),
                "missing `{expected}` in custom theorem nopre PDF:\n{pdf_text}\n--- typst ---\n{custom_nopre}"
            );
        }
    }
}

#[test]
fn same_page_pageref_reads_shipout_page_number_and_format_in_pdf() {
    let doc = r#"
\documentclass{article}
\begin{document}
\section{First}\label{s1}
Page=\pageref{s1}.
\setcounter{page}{7}
\newpage
\section{Second}\label{s2}
\renewcommand{\thepage}{P-\arabic{page}}
\setcounter{page}{20}
Check=\pageref{s1}|Second=\pageref{s2}.
\end{document}
"#;
    let pure = expand_latex(doc);
    assert!(!pure.contains("tylax"), "{pure}");

    let typst = latex_document_to_typst(doc);
    assert!(!typst.contains("\\tylax"), "{typst}");
    if let Some(pdf_text) = compile_typst_to_text("tylax_same_page_pageref", &typst) {
        for expected in ["Page=7.", "Check=7|Second=P-20."] {
            assert!(
                pdf_text.contains(expected),
                "missing `{expected}` in PDF:\n{pdf_text}\n--- typst ---\n{typst}"
            );
        }
    }

    let nopre = latex_document_to_typst_with_options(
        doc,
        &L2TOptions {
            preamble: PreambleMode::None,
            ..L2TOptions::default()
        },
    );
    if let Some(pdf_text) = compile_typst_to_text("tylax_same_page_pageref_nopre", &nopre) {
        for expected in ["Page=7.", "Check=7|Second=P-20."] {
            assert!(
                pdf_text.contains(expected),
                "missing `{expected}` in nopre PDF:\n{pdf_text}\n--- typst ---\n{nopre}"
            );
        }
    }
}

#[test]
fn shared_theorem_counters_sync_equation_and_section_in_pdf() {
    let article_eq_doc = r#"
\documentclass{article}
\newtheorem{claim}[equation]{Claim}
\begin{document}
\begin{claim}\label{c1}First claim.\end{claim}
\begin{equation}\label{e1}x = y\end{equation}
Claim=\ref{c1}|Eq=\eqref{e1}|TheEq=\theequation.
\end{document}
"#;
    let pure_eq = expand_latex(article_eq_doc);
    assert!(!pure_eq.contains("tylax"), "{pure_eq}");
    assert!(pure_eq.contains("TheEq=2."), "{pure_eq}");

    let article_eq_typst = latex_document_to_typst(article_eq_doc);
    assert!(!article_eq_typst.contains("\\tylax"), "{article_eq_typst}");
    if let Some(pdf_text) = compile_typst_to_text("tylax_thm_shared_eq_art", &article_eq_typst) {
        for expected in ["Claim 1.", "(2)", "Claim=1|Eq=(2)|TheEq=2."] {
            assert!(
                pdf_text.contains(expected),
                "missing `{expected}` in article shared-eq PDF:\n{pdf_text}\n--- typst ---\n{article_eq_typst}"
            );
        }
    }
    let article_eq_nopre = latex_document_to_typst_with_options(
        article_eq_doc,
        &L2TOptions {
            preamble: PreambleMode::None,
            ..L2TOptions::default()
        },
    );
    let article_eq_nopre_compiled =
        format!("#set math.equation(numbering: \"(1)\")\n\n{article_eq_nopre}");
    if let Some(pdf_text) =
        compile_typst_to_text("tylax_thm_shared_eq_art_nopre", &article_eq_nopre_compiled)
    {
        for expected in ["Claim 1.", "(2)", "Claim=1|Eq=(2)|TheEq=2."] {
            assert!(
                pdf_text.contains(expected),
                "missing `{expected}` in article shared-eq nopre PDF:\n{pdf_text}\n--- typst ---\n{article_eq_nopre_compiled}"
            );
        }
    }

    let report_eq_doc = r#"
\documentclass{report}
\newtheorem{claim}[equation]{Claim}
\begin{document}
\chapter{One}
\begin{claim}\label{rc1}Report claim one.\end{claim}
\begin{equation}\label{re1}a = b\end{equation}
R1=\ref{rc1}|RE1=\eqref{re1}|TE1=\theequation.
\chapter{Two}
\begin{claim}\label{rc2}Report claim two.\end{claim}
\begin{equation}\label{re2}c = d\end{equation}
R2=\ref{rc2}|RE2=\eqref{re2}|TE2=\theequation.
\end{document}
"#;
    let pure_rep = expand_latex(report_eq_doc);
    assert!(!pure_rep.contains("tylax"), "{pure_rep}");
    assert!(
        pure_rep.contains("TE1=1.2.") && pure_rep.contains("TE2=2.2."),
        "{pure_rep}"
    );
    let report_eq_typst = latex_document_to_typst(report_eq_doc);
    assert!(!report_eq_typst.contains("\\tylax"), "{report_eq_typst}");
    if let Some(pdf_text) = compile_typst_to_text("tylax_thm_shared_eq_rep", &report_eq_typst) {
        for expected in [
            "Claim 1.1.",
            "(1.2)",
            "R1=1.1|RE1=(1.2)|TE1=1.2.",
            "Claim 2.1.",
            "(2.2)",
            "R2=2.1|RE2=(2.2)|TE2=2.2.",
        ] {
            assert!(
                pdf_text.contains(expected),
                "missing `{expected}` in report shared-eq PDF:\n{pdf_text}\n--- typst ---\n{report_eq_typst}"
            );
        }
    }

    let shared_sec_doc = r#"
\documentclass{article}
\newtheorem{lem}[section]{Lemma}
\begin{document}
\section{A}\label{sa}
\begin{lem}\label{l1}Body.\end{lem}
\section{B}\label{sb}
Refs=\ref{sa},\ref{l1},\ref{sb}|TheSec=\thesection.
\end{document}
"#;
    let pure_sec = expand_latex(shared_sec_doc);
    assert!(!pure_sec.contains("tylax"), "{pure_sec}");
    assert!(pure_sec.contains("TheSec=3."), "{pure_sec}");

    let shared_sec_typst = latex_document_to_typst(shared_sec_doc);
    assert!(!shared_sec_typst.contains("\\tylax"), "{shared_sec_typst}");
    if let Some(pdf_text) = compile_typst_to_text("tylax_thm_shared_sec", &shared_sec_typst) {
        for expected in [
            "1. A",
            "Lemma 2.",
            "3. B",
            "Refs=Section 1,2,Section 3|TheSec=3.",
        ] {
            assert!(
                pdf_text.contains(expected),
                "missing `{expected}` in shared-section PDF:\n{pdf_text}\n--- typst ---\n{shared_sec_typst}"
            );
        }
    }
    let shared_sec_nopre = latex_document_to_typst_with_options(
        shared_sec_doc,
        &L2TOptions {
            preamble: PreambleMode::None,
            ..L2TOptions::default()
        },
    );
    let shared_sec_nopre_compiled =
        format!("#set heading(numbering: \"1.\")\n\n{shared_sec_nopre}");
    if let Some(pdf_text) =
        compile_typst_to_text("tylax_thm_shared_sec_nopre", &shared_sec_nopre_compiled)
    {
        for expected in [
            "1. A",
            "Lemma 2.",
            "3. B",
            "Refs=Section 1,2,Section 3|TheSec=3.",
        ] {
            assert!(
                pdf_text.contains(expected),
                "missing `{expected}` in shared-section nopre PDF:\n{pdf_text}\n--- typst ---\n{shared_sec_nopre_compiled}"
            );
        }
    }
}

#[test]
fn negative_page_numbers_conditionals_pageref_and_cleardoublepage_in_pdf() {
    let basic_doc = r#"
\documentclass{article}
\begin{document}
\setcounter{page}{-2}
First=\thepage|Cond=\ifnum\value{page}<0 NEG\else POS\fi|Ref=\pageref{p1}.\label{p1}
\newpage
Second=\thepage|Ref2=\pageref{p2}.\label{p2}
\setcounter{page}{3}\addtocounter{page}{-5}
Adjusted=\thepage|Cond2=\ifnum\value{page}<0 NEG\else POS\fi|RefAdj=\pageref{p2}.
\end{document}
"#;
    let pure_basic = expand_latex(basic_doc);
    assert!(!pure_basic.contains("tylax"), "{pure_basic}");

    let basic_typst = latex_document_to_typst(basic_doc);
    assert!(!basic_typst.contains("\\tylax"), "{basic_typst}");
    if let Some(pdf_text) = compile_typst_to_text("tylax_neg_page_basic", &basic_typst) {
        for expected in [
            "First=-2|Cond=NEG|Ref=-2.",
            "Second=-1|Ref2=-2.",
            "Adjusted=-2|Cond2=NEG|RefAdj=-2.",
        ] {
            assert!(
                pdf_text.contains(expected),
                "missing `{expected}` in negative page PDF:\n{pdf_text}\n--- typst ---\n{basic_typst}"
            );
        }
    }

    let basic_nopre = latex_document_to_typst_with_options(
        basic_doc,
        &L2TOptions {
            preamble: PreambleMode::None,
            ..L2TOptions::default()
        },
    );
    if let Some(pdf_text) = compile_typst_to_text("tylax_neg_page_basic_nopre", &basic_nopre) {
        for expected in [
            "First=-2|Cond=NEG|Ref=-2.",
            "Second=-1|Ref2=-2.",
            "Adjusted=-2|Cond2=NEG|RefAdj=-2.",
        ] {
            assert!(
                pdf_text.contains(expected),
                "missing `{expected}` in negative page nopre PDF:\n{pdf_text}\n--- typst ---\n{basic_nopre}"
            );
        }
    }

    let custom_fmt_doc = r#"
\documentclass{article}
\renewcommand{\thepage}{Page-\arabic{page}}
\begin{document}
\setcounter{page}{-2}
Custom=\thepage|Cond=\ifnum\value{page}<0 NEG\else POS\fi|Ref=\pageref{cp1}.\label{cp1}
\end{document}
"#;
    let custom_typst = latex_document_to_typst(custom_fmt_doc);
    assert!(!custom_typst.contains("\\tylax"), "{custom_typst}");
    if let Some(pdf_text) = compile_typst_to_text("tylax_neg_page_custom", &custom_typst) {
        let expected = "Custom=Page--2|Cond=NEG|Ref=Page--2.";
        assert!(
            pdf_text.contains(expected),
            "missing `{expected}` in custom negative page PDF:\n{pdf_text}\n--- typst ---\n{custom_typst}"
        );
    }
    let custom_nopre = latex_document_to_typst_with_options(
        custom_fmt_doc,
        &L2TOptions {
            preamble: PreambleMode::None,
            ..L2TOptions::default()
        },
    );
    if let Some(pdf_text) = compile_typst_to_text("tylax_neg_page_custom_nopre", &custom_nopre) {
        let expected = "Custom=Page--2|Cond=NEG|Ref=Page--2.";
        assert!(
            pdf_text.contains(expected),
            "missing `{expected}` in custom negative page nopre PDF:\n{pdf_text}\n--- typst ---\n{custom_nopre}"
        );
    }

    // In twoside book: -2 -> \newpage (-1) -> \cleardoublepage (blank 0, land 1) -> \newpage (2) -> \cleardoublepage (3).
    let book_doc = r#"
\documentclass{book}
\begin{document}
\setcounter{page}{-2}
A=\thepage.
\newpage
B=\thepage.
\cleardoublepage
C=\thepage.
\newpage
D=\thepage.
\cleardoublepage
E=\thepage.
\end{document}
"#;
    let book_typst = latex_document_to_typst(book_doc);
    assert!(!book_typst.contains("\\tylax"), "{book_typst}");
    if let Some(pdf_text) = compile_typst_to_text("tylax_neg_page_book_cdp", &book_typst) {
        let pages: Vec<&str> = pdf_text.split('\x0c').collect();
        // pdftotext appends a trailing form feed on the final page.
        let non_empty_pages: Vec<&&str> = pages.iter().filter(|p| !p.trim().is_empty()).collect();
        for expected in ["A=-2.", "B=-1.", "C=1.", "D=2.", "E=3."] {
            assert!(
                pdf_text.contains(expected),
                "missing `{expected}` in book negative cleardoublepage PDF:\n{pdf_text}\n--- typst ---\n{book_typst}"
            );
        }
        assert_eq!(
            non_empty_pages.len(),
            5,
            "expected 5 content pages (-2, -1, 1, 2, 3), pages:\n{pdf_text}"
        );
        // 6 total page slots including blank page 0 -> at least 6 form feeds.
        assert!(
            pages.len() >= 7,
            "expected blank page 0 between -1 and 1, got {} slots:\n{pdf_text}",
            pages.len()
        );
    }
}

#[test]
fn dynamic_page_conditionals_negative_synced_counters_and_arity_macros_in_pdf() {
    let mut overflow_body = String::new();
    for i in 1..=65 {
        overflow_body.push_str(&format!("Dynamic branch overflow paragraph {i}.\n\n"));
    }

    // 1. Dynamic page conditional setting synced `section` and `equation` negative.
    let make_sec_doc = |prefix: &str| {
        format!(
            r#"
\documentclass{{article}}
\begin{{document}}
{prefix}
Fwd=\ref{{s1}},\ref{{s2}},\ref{{s3}}.
\ifnum\value{{page}}>1 \setcounter{{section}}{{-2}}\else \setcounter{{section}}{{5}}\fi
\section{{Neg}}\label{{s1}}
\section{{Zero}}\label{{s2}}
\section{{One}}\label{{s3}}
The=\thesection|Refs=\ref{{s1}},\ref{{s2}},\ref{{s3}}.
\end{{document}}
"#
        )
    };
    let sec_p2_doc = make_sec_doc(&overflow_body);
    let sec_p1_doc = make_sec_doc("Page one only.");
    let pure_sec = expand_latex(&sec_p2_doc);
    assert!(!pure_sec.contains("tylax"), "{pure_sec}");

    let sec_p2_res = latex_to_typst_with_diagnostics_options(&sec_p2_doc, L2TOptions::default());
    assert!(
        sec_p2_res.warnings.is_empty(),
        "dynamic negative section conditional must not fall back statically: {:?}",
        sec_p2_res.warnings
    );
    assert!(
        !sec_p2_res.output.contains("\\tylax"),
        "{}",
        sec_p2_res.output
    );
    if let Some(pdf_text) = compile_typst_to_text("tylax_dyn_neg_sec_p2", &sec_p2_res.output) {
        for expected in [
            "Fwd=-1,0,Section 1.",
            "-1. Neg",
            "0. Zero",
            "1. One",
            "The=1|Refs=-1,0,Section 1.",
        ] {
            assert!(
                pdf_text.contains(expected),
                "missing `{expected}` in dynamic negative section P2 PDF:\n{pdf_text}\n--- typst ---\n{}",
                sec_p2_res.output
            );
        }
    }
    let sec_p2_nopre = latex_document_to_typst_with_options(
        &sec_p2_doc,
        &L2TOptions {
            preamble: PreambleMode::None,
            ..L2TOptions::default()
        },
    );
    let sec_p2_nopre_compiled = format!("#set heading(numbering: \"1.\")\n\n{sec_p2_nopre}");
    if let Some(pdf_text) =
        compile_typst_to_text("tylax_dyn_neg_sec_p2_nopre", &sec_p2_nopre_compiled)
    {
        for expected in [
            "Fwd=-1,0,Section 1.",
            "-1. Neg",
            "0. Zero",
            "1. One",
            "The=1|Refs=-1,0,Section 1.",
        ] {
            assert!(
                pdf_text.contains(expected),
                "missing `{expected}` in dynamic negative section P2 nopre PDF:\n{pdf_text}\n--- typst ---\n{sec_p2_nopre_compiled}"
            );
        }
    }
    let sec_p1_typst = latex_document_to_typst(&sec_p1_doc);
    if let Some(pdf_text) = compile_typst_to_text("tylax_dyn_neg_sec_p1", &sec_p1_typst) {
        for expected in [
            "Fwd=6,7,Section 8.",
            "6. Neg",
            "7. Zero",
            "8. One",
            "The=8|Refs=6,7,Section 8.",
        ] {
            assert!(
                pdf_text.contains(expected),
                "missing `{expected}` in dynamic negative section P1 PDF:\n{pdf_text}\n--- typst ---\n{sec_p1_typst}"
            );
        }
    }

    let make_eq_doc = |prefix: &str| {
        format!(
            r#"
\documentclass{{article}}
\begin{{document}}
{prefix}
\ifnum\value{{page}}>1 \setcounter{{equation}}{{-2}}\else \setcounter{{equation}}{{5}}\fi
\begin{{equation}}\label{{e1}}a = 1\end{{equation}}
\begin{{equation}}\label{{e2}}b = 2\end{{equation}}
\begin{{equation}}\label{{e3}}c = 3\end{{equation}}
TheEq=\theequation|EqRefs=\eqref{{e1}},\eqref{{e2}},\eqref{{e3}}.
\end{{document}}
"#
        )
    };
    let eq_p2_doc = make_eq_doc(&overflow_body);
    let eq_p1_doc = make_eq_doc("Page one equation only.");
    let eq_p2_res = latex_to_typst_with_diagnostics_options(&eq_p2_doc, L2TOptions::default());
    assert!(
        eq_p2_res.warnings.is_empty(),
        "dynamic negative equation conditional must not fall back statically: {:?}",
        eq_p2_res.warnings
    );
    if let Some(pdf_text) = compile_typst_to_text("tylax_dyn_neg_eq_p2", &eq_p2_res.output) {
        for expected in ["(-1)", "(0)", "(1)", "TheEq=1|EqRefs=(-1),(0),(1)."] {
            assert!(
                pdf_text.contains(expected),
                "missing `{expected}` in dynamic negative eq P2 PDF:\n{pdf_text}\n--- typst ---\n{}",
                eq_p2_res.output
            );
        }
    }
    let eq_p1_typst = latex_document_to_typst(&eq_p1_doc);
    if let Some(pdf_text) = compile_typst_to_text("tylax_dyn_neg_eq_p1", &eq_p1_typst) {
        for expected in ["(6)", "(7)", "(8)", "TheEq=8|EqRefs=(6),(7),(8)."] {
            assert!(
                pdf_text.contains(expected),
                "missing `{expected}` in dynamic negative eq P1 PDF:\n{pdf_text}\n--- typst ---\n{eq_p1_typst}"
            );
        }
    }

    // 2. Dynamic page conditional defining the same macro with different arities.
    let make_arity_doc = |prefix: &str| {
        format!(
            r#"
\documentclass{{article}}
\def\other#1{{ONE:#1}}
\begin{{document}}
{prefix}
\ifnum\value{{page}}>1 \def\f#1{{ONE:#1}}\else \def\f#1#2{{TWO:#1:#2}}\fi
\let\g=\f
Result=\f{{A}}{{B}}.
Guarded=\ifnum\value{{page}}>1 \f{{A}}\else \f{{A}}{{B}}\fi.
LetEq=\ifx\f\g EqTrue\else EqFalse\fi|CmpOther=\ifx\f\other OtherTrue\else OtherFalse\fi.
\end{{document}}
"#
        )
    };
    let arity_p2_doc = make_arity_doc(&overflow_body);
    let arity_p1_doc = make_arity_doc("Page one arity only.");
    let pure_arity = expand_latex(&arity_p2_doc);
    assert!(!pure_arity.contains("tylax"), "{pure_arity}");
    assert!(pure_arity.contains("Result=TWO:A:B."), "{pure_arity}");

    let arity_p2_res =
        latex_to_typst_with_diagnostics_options(&arity_p2_doc, L2TOptions::default());
    assert!(
        arity_p2_res.warnings.is_empty(),
        "different-arity page conditional must not fall back statically: {:?}",
        arity_p2_res.warnings
    );
    assert!(
        !arity_p2_res.output.contains("\\tylax"),
        "{}",
        arity_p2_res.output
    );
    if let Some(pdf_text) = compile_typst_to_text("tylax_dyn_arity_p2", &arity_p2_res.output) {
        for expected in [
            "Result=ONE:AB.",
            "Guarded=ONE:A.",
            "LetEq=EqTrue|CmpOther=OtherTrue.",
        ] {
            assert!(
                pdf_text.contains(expected),
                "missing `{expected}` in dynamic arity P2 PDF:\n{pdf_text}\n--- typst ---\n{}",
                arity_p2_res.output
            );
        }
    }

    let arity_p1_res =
        latex_to_typst_with_diagnostics_options(&arity_p1_doc, L2TOptions::default());
    assert!(
        arity_p1_res.warnings.is_empty(),
        "{:?}",
        arity_p1_res.warnings
    );
    if let Some(pdf_text) = compile_typst_to_text("tylax_dyn_arity_p1", &arity_p1_res.output) {
        for expected in [
            "Result=TWO:A:B.",
            "Guarded=TWO:A:B.",
            "LetEq=EqTrue|CmpOther=OtherFalse.",
        ] {
            assert!(
                pdf_text.contains(expected),
                "missing `{expected}` in dynamic arity P1 PDF:\n{pdf_text}\n--- typst ---\n{}",
                arity_p1_res.output
            );
        }
    }

    #[cfg(feature = "cli")]
    {
        let mut dir = std::env::temp_dir();
        let unique = format!(
            "tylax_strict_dyn_pass_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        );
        dir.push(unique);
        std::fs::create_dir_all(&dir).expect("create temp dir");
        for (fname, content) in [("sec.tex", &sec_p2_doc), ("arity.tex", &arity_p2_doc)] {
            let in_path = dir.join(fname);
            std::fs::write(&in_path, content).expect("write tex");
            let out = std::process::Command::new(env!("CARGO_BIN_EXE_t2l"))
                .arg(&in_path)
                .arg("--strict")
                .output()
                .expect("run t2l --strict");
            assert!(
                out.status.success(),
                "t2l --strict failed for {fname}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[test]
fn explicit_number_footnote_refs_and_custom_format_in_pdf() {
    let doc = r#"
\documentclass{article}
\begin{document}
\section{S1}
Text\footnote[9]{NoteNine\label{fn9}} ref=\ref{fn9}.
Next\footnote{NormalOne} AfterNorm=\thefootnote.
\renewcommand{\thefootnote}{\roman{footnote}}
Text2\footnote[4]{NoteRoman\label{fn4}} ref2=\ref{fn4}|AfterOpt=\thefootnote.
\renewcommand{\thefootnote}{\arabic{footnote}}
Text3\footnote[\value{page}]{NoteDyn\label{fndyn}} ref3=\ref{fndyn}.
Next2\footnote{NormalTwo} TheFn=\thefootnote.
\end{document}
"#;
    let pure = expand_latex(doc);
    assert!(!pure.contains("tylax"), "{pure}");

    let typst = latex_document_to_typst(doc);
    assert!(!typst.contains("\\tylax"), "{typst}");
    if let Some(pdf_text) = compile_typst_to_text("tylax_footnote_explicit_ref", &typst) {
        for expected in [
            "1. S1",
            "ref=9.",
            "9NoteNine",
            "1NormalOne",
            "AfterNorm=1.",
            "ref2=iv|AfterOpt=i.",
            "ivNoteRoman",
            "ref3=1.",
            "1NoteDyn",
            "TheFn=2.",
        ] {
            assert!(
                pdf_text.contains(expected),
                "missing `{expected}` in explicit footnote PDF:\n{pdf_text}\n--- typst ---\n{typst}"
            );
        }
    }

    let nopre = latex_document_to_typst_with_options(
        doc,
        &L2TOptions {
            preamble: PreambleMode::None,
            ..L2TOptions::default()
        },
    );
    if let Some(pdf_text) = compile_typst_to_text("tylax_footnote_explicit_ref_nopre", &nopre) {
        for expected in [
            "ref=9.",
            "9NoteNine",
            "1NormalOne",
            "AfterNorm=1.",
            "ref2=iv|AfterOpt=i.",
            "ivNoteRoman",
            "ref3=1.",
            "1NoteDyn",
            "TheFn=2.",
        ] {
            assert!(
                pdf_text.contains(expected),
                "missing `{expected}` in explicit footnote nopre PDF:\n{pdf_text}\n--- typst ---\n{nopre}"
            );
        }
    }
}

#[test]
fn enumerate_optional_custom_label_and_negative_counters_in_pdf() {
    let doc = r#"
\documentclass{article}
\begin{document}
\section{Basic}
\begin{enumerate}
\item First
\item[X] Custom
\item Second
\end{enumerate}

\section{Negative}
\begin{enumerate}
\setcounter{enumi}{-2}
\item\label{en1} NegOne (\theenumi|\ref{en1})
\item\label{en2} Zero (\theenumi|\ref{en2})
\item\label{en3} One (\theenumi|\ref{en3})
\end{enumerate}

\section{Nested}
\begin{enumerate}
\item Outer
\begin{enumerate}
\setcounter{enumii}{-2}
\item\label{sub1} NegA ([\theenumii]|\ref{sub1})
\item\label{sub2} ZeroA ([\theenumii]|\ref{sub2})
\item[Y] OptY (\theenumii)
\item\label{sub3} OneA ([\theenumii]|\ref{sub3})
\begin{enumerate}
\setcounter{enumiii}{-1}
\item ZeroTri ([\theenumiii])
\item[Z] OptZ (\theenumiii)
\item OneTri ([\theenumiii])
\end{enumerate}
\end{enumerate}
\end{enumerate}
\end{document}
"#;
    let pure = expand_latex(doc);
    assert!(!pure.contains("tylax"), "{pure}");

    let typst = latex_document_to_typst(doc);
    assert!(!typst.contains("\\tylax"), "{typst}");
    if let Some(pdf_text) = compile_typst_to_text("tylax_enum_opt_and_neg", &typst) {
        assert!(
            pdf_text.contains("-1. NegOne (-1|-1)")
                || pdf_text.contains("-1. NegOne (-1|\u{2212}1)")
                || pdf_text.contains("-1. NegOne (\u{2212}1|\u{2212}1)"),
            "missing `-1. NegOne` in enumerate PDF:\n{pdf_text}\n--- typst ---\n{typst}"
        );
        for expected in [
            "1. First",
            "X Custom",
            "2. Second",
            "0. Zero (0|0)",
            "1. One (1|1)",
            "1. Outer",
            "() NegA ([]|1)",
            "() ZeroA ([]|1)",
            "Y OptY ()",
            "(a) OneA ([a]|1a)",
            ". ZeroTri ([])",
            "Z OptZ ()",
            "i. OneTri ([i])",
        ] {
            assert!(
                pdf_text.contains(expected),
                "missing `{expected}` in enumerate PDF:\n{pdf_text}\n--- typst ---\n{typst}"
            );
        }
        assert!(
            !pdf_text.contains("2. X") && !pdf_text.contains("3. Second"),
            "custom label \\item[X] must not consume a numeric slot:\n{pdf_text}"
        );
    }

    let nopre = latex_document_to_typst_with_options(
        doc,
        &L2TOptions {
            preamble: PreambleMode::None,
            ..L2TOptions::default()
        },
    );
    if let Some(pdf_text) = compile_typst_to_text("tylax_enum_opt_and_neg_nopre", &nopre) {
        assert!(
            pdf_text.contains("-1. NegOne (-1|-1)")
                || pdf_text.contains("-1. NegOne (-1|\u{2212}1)")
                || pdf_text.contains("-1. NegOne (\u{2212}1|\u{2212}1)"),
            "missing `-1. NegOne` in enumerate nopre PDF:\n{pdf_text}\n--- typst ---\n{nopre}"
        );
        for expected in [
            "1. First",
            "X Custom",
            "2. Second",
            "0. Zero (0|0)",
            "1. One (1|1)",
            "1. Outer",
            "() NegA ([]|1)",
            "() ZeroA ([]|1)",
            "Y OptY ()",
            "(a) OneA ([a]|1a)",
            ". ZeroTri ([])",
            "Z OptZ ()",
            "i. OneTri ([i])",
        ] {
            assert!(
                pdf_text.contains(expected),
                "missing `{expected}` in enumerate nopre PDF:\n{pdf_text}\n--- typst ---\n{nopre}"
            );
        }
        assert!(
            !pdf_text.contains("2. X") && !pdf_text.contains("3. Second"),
            "custom label \\item[X] must not consume a numeric slot in nopre:\n{pdf_text}"
        );
    }
}

#[test]
fn alignat_and_alignedat_omit_column_pair_arg_and_preserve_alignment_in_pdf() {
    let doc = r#"
\documentclass{article}
\usepackage{amsmath}
\begin{document}
\begin{alignat}{2}
a &= b &\quad c &= d \\
e &= f &\quad g &= h
\end{alignat}
\begin{alignat*}{2}
u &= v &\quad w &= z \\
x &= y &\quad j &= l
\end{alignat*}
\begin{equation}
\begin{alignedat}{2}
p &= q &\quad r &= s \\
t &= m &\quad n &= k
\end{alignedat}
\end{equation}
\end{document}
"#;
    let pure = expand_latex(doc);
    assert!(!pure.contains("tylax"), "{pure}");

    let typst = latex_document_to_typst(doc);
    assert!(!typst.contains("\\tylax"), "{typst}");
    if let Some(pdf_text) = compile_typst_to_text("tylax_alignat_arg", &typst) {
        let compact_pdf: String = pdf_text.chars().filter(|c| !c.is_whitespace()).collect();
        for expected in [
            "(1)",
            "(2)",
            "(3)",
            "\u{1d44e}=\u{1d44f}\u{1d450}=\u{1d451}",
            "\u{1d452}=\u{1d453}\u{1d454}=\u{210e}",
            "\u{1d462}=\u{1d463}\u{1d465}=\u{1d466}\u{1d464}=\u{1d467}\u{1d457}=\u{1d459}",
            "\u{1d45d}=\u{1d45e}\u{1d45f}=\u{1d460}",
            "\u{1d461}=\u{1d45a}\u{1d45b}=\u{1d458}",
        ] {
            assert!(
                compact_pdf.contains(expected),
                "missing `{expected}` in alignat compact PDF `{compact_pdf}`\n--- raw ---\n{pdf_text}\n--- typst ---\n{typst}"
            );
        }
        for bad in [
            "2a=b",
            "2\u{1d44e}=\u{1d44f}",
            "2u=v",
            "2\u{1d462}=\u{1d463}",
            "2p=q",
            "2\u{1d45d}=\u{1d45e}",
        ] {
            assert!(
                !compact_pdf.contains(bad),
                "column-pair arg `2` leaked (`{bad}`) into alignat PDF:\n{pdf_text}\n--- typst ---\n{typst}"
            );
        }
    }
}

#[test]
fn consecutive_enumerates_separated_by_paragraph_restart_at_one_in_pdf() {
    let doc = r#"
\documentclass{article}
\begin{document}
\begin{enumerate}
\item First
\item Second
\end{enumerate}

Some text between lists.

\begin{enumerate}
\item\label{r1} ShouldBeOne (\theenumi)
\end{enumerate}
Ref=\ref{r1}.

\begin{enumerate}
\item AdjA
\item AdjB
\end{enumerate}

\begin{enumerate}
\item\label{r2} AdjRestart (\theenumi)
\end{enumerate}
RefAdj=\ref{r2}.
\end{document}
"#;
    let pure = expand_latex(doc);
    assert!(!pure.contains("tylax"), "{pure}");

    let typst = latex_document_to_typst(doc);
    assert!(!typst.contains("\\tylax"), "{typst}");
    if let Some(pdf_text) = compile_typst_to_text("tylax_consec_enum", &typst) {
        for expected in [
            "1. First",
            "2. Second",
            "Some text between lists.",
            "1. ShouldBeOne (1)",
            "Ref=1.",
            "1. AdjA",
            "2. AdjB",
            "1. AdjRestart (1)",
            "RefAdj=1.",
        ] {
            assert!(
                pdf_text.contains(expected),
                "missing `{expected}` in consecutive enumerate PDF:\n{pdf_text}\n--- typst ---\n{typst}"
            );
        }
        assert!(
            !pdf_text.contains("3. ShouldBeOne") && !pdf_text.contains("3. AdjRestart"),
            "enumerate must restart at 1. after paragraph break or separate list:\n{pdf_text}\n--- typst ---\n{typst}"
        );
    }

    let nopre = latex_document_to_typst_with_options(
        doc,
        &L2TOptions {
            preamble: PreambleMode::None,
            ..L2TOptions::default()
        },
    );
    if let Some(pdf_text) = compile_typst_to_text("tylax_consec_enum_nopre", &nopre) {
        for expected in [
            "1. First",
            "2. Second",
            "1. ShouldBeOne (1)",
            "Ref=1.",
            "1. AdjRestart (1)",
            "RefAdj=1.",
        ] {
            assert!(
                pdf_text.contains(expected),
                "missing `{expected}` in consecutive enumerate nopre PDF:\n{pdf_text}\n--- typst ---\n{nopre}"
            );
        }
        assert!(
            !pdf_text.contains("3. ShouldBeOne") && !pdf_text.contains("3. AdjRestart"),
            "enumerate must restart at 1. in nopre PDF:\n{pdf_text}\n--- typst ---\n{nopre}"
        );
    }
}

#[test]
fn nested_enumerate_inside_custom_and_negative_items_keeps_depth_style_in_pdf() {
    let doc = r#"
\documentclass{article}
\begin{document}
\begin{enumerate}
\item[X] Custom outer
  \begin{enumerate}
  \item InnerA
  \item InnerB
  \end{enumerate}
\item NormalNext
\end{enumerate}

Separate paragraph.

\begin{enumerate}
\setcounter{enumi}{-2}
\item NegOuter
  \begin{enumerate}
  \item SubA
  \item SubB
  \end{enumerate}
\item ZeroOuter
\end{enumerate}
\end{document}
"#;
    let pure = expand_latex(doc);
    assert!(!pure.contains("tylax"), "{pure}");

    let typst = latex_document_to_typst(doc);
    assert!(!typst.contains("\\tylax"), "{typst}");
    if let Some(pdf_text) = compile_typst_to_text("tylax_nested_custom_item", &typst) {
        for expected in [
            "X Custom outer",
            "(a) InnerA",
            "(b) InnerB",
            "1. NormalNext",
            "-1. NegOuter",
            "(a) SubA",
            "(b) SubB",
            "0. ZeroOuter",
        ] {
            assert!(
                pdf_text.contains(expected),
                "missing `{expected}` in nested custom item PDF:\n{pdf_text}\n--- typst ---\n{typst}"
            );
        }
        assert!(
            !pdf_text.contains("1. InnerA") && !pdf_text.contains("1. SubA"),
            "nested enumerate inside custom/negative item lost depth style:\n{pdf_text}\n--- typst ---\n{typst}"
        );
    }

    let nopre = latex_document_to_typst_with_options(
        doc,
        &L2TOptions {
            preamble: PreambleMode::None,
            ..L2TOptions::default()
        },
    );
    if let Some(pdf_text) = compile_typst_to_text("tylax_nested_custom_item_nopre", &nopre) {
        for expected in [
            "X Custom outer",
            "(a) InnerA",
            "(b) InnerB",
            "1. NormalNext",
            "-1. NegOuter",
            "(a) SubA",
            "(b) SubB",
            "0. ZeroOuter",
        ] {
            assert!(
                pdf_text.contains(expected),
                "missing `{expected}` in nested custom item nopre PDF:\n{pdf_text}\n--- typst ---\n{nopre}"
            );
        }
        assert!(
            !pdf_text.contains("1. InnerA") && !pdf_text.contains("1. SubA"),
            "nested enumerate inside custom/negative item lost depth style in nopre:\n{pdf_text}\n--- typst ---\n{nopre}"
        );
    }
}

#[test]
fn custom_thefootnote_syncs_normal_footnote_marks_and_footer_in_pdf() {
    let doc = r#"
\documentclass{article}
\begin{document}
\renewcommand{\thefootnote}{\roman{footnote}}
First\footnote{NoteOne\label{f1}} Second\footnote{NoteTwo\label{f2}}
Refs=\ref{f1},\ref{f2}|The=\thefootnote.
\renewcommand{\thefootnote}{\arabic{footnote}}
Third\footnote{NoteThree\label{f3}} Ref3=\ref{f3}.
{\renewcommand{\thefootnote}{\alph{footnote}} Grouped\footnote{NoteG}} AfterG\footnote{NoteAfter}.
\end{document}
"#;
    let pure = expand_latex(doc);
    assert!(!pure.contains("tylax"), "{pure}");

    let typst = latex_document_to_typst(doc);
    assert!(!typst.contains("\\tylax"), "{typst}");
    if let Some(pdf_text) = compile_typst_to_text("tylax_custom_thefootnote", &typst) {
        for expected in [
            "Firsti",
            "Secondii",
            "iNoteOne",
            "iiNoteTwo",
            "Refs=i,ii|The=ii.",
            "Third3",
            "3NoteThree",
            "Ref3=3.",
            "Groupedd",
            "dNoteG",
            "AfterG5",
            "5NoteAfter",
        ] {
            assert!(
                pdf_text.contains(expected),
                "missing `{expected}` in custom thefootnote PDF:\n{pdf_text}\n--- typst ---\n{typst}"
            );
        }
    }

    let nopre = latex_document_to_typst_with_options(
        doc,
        &L2TOptions {
            preamble: PreambleMode::None,
            ..L2TOptions::default()
        },
    );
    if let Some(pdf_text) = compile_typst_to_text("tylax_custom_thefootnote_nopre", &nopre) {
        for expected in [
            "Firsti",
            "Secondii",
            "iNoteOne",
            "iiNoteTwo",
            "Refs=i,ii|The=ii.",
            "Third3",
            "3NoteThree",
            "Ref3=3.",
            "Groupedd",
            "dNoteG",
            "AfterG5",
            "5NoteAfter",
        ] {
            assert!(
                pdf_text.contains(expected),
                "missing `{expected}` in custom thefootnote nopre PDF:\n{pdf_text}\n--- typst ---\n{nopre}"
            );
        }
    }
}

#[test]
fn explicit_zero_and_negative_footnote_roman_stay_empty_and_do_not_step_counter_in_pdf() {
    let doc = r#"
\documentclass{article}
\begin{document}
\renewcommand{\thefootnote}{\roman{footnote}}
Zero\footnote[0]{ZeroNote\label{fz}} Neg\footnote[-2]{NegNote\label{fn}} Normal\footnote{RealOne\label{fr}}
Refs=[\ref{fz}]|[\ref{fn}]|[\ref{fr}]|The=\thefootnote.
\end{document}
"#;
    let pure = expand_latex(doc);
    assert!(!pure.contains("tylax"), "{pure}");

    let typst = latex_document_to_typst(doc);
    assert!(!typst.contains("\\tylax"), "{typst}");
    if let Some(pdf_text) = compile_typst_to_text("tylax_fn_zero_neg_roman", &typst) {
        for expected in ["Refs=[]|[]|[i]|The=i.", "Normali", "iRealOne"] {
            assert!(
                pdf_text.contains(expected),
                "missing `{expected}` in empty roman footnote PDF:\n{pdf_text}\n--- typst ---\n{typst}"
            );
        }
        for bad in ["0ZeroNote", "-2NegNote", "[0]", "[-2]", "[\u{2212}2]"] {
            assert!(
                !pdf_text.contains(bad),
                "unexpected fallback `{bad}` in empty roman footnote PDF:\n{pdf_text}\n--- typst ---\n{typst}"
            );
        }
    }

    let nopre = latex_document_to_typst_with_options(
        doc,
        &L2TOptions {
            preamble: PreambleMode::None,
            ..L2TOptions::default()
        },
    );
    if let Some(pdf_text) = compile_typst_to_text("tylax_fn_zero_neg_roman_nopre", &nopre) {
        for expected in ["Refs=[]|[]|[i]|The=i.", "Normali", "iRealOne"] {
            assert!(
                pdf_text.contains(expected),
                "missing `{expected}` in empty roman footnote nopre PDF:\n{pdf_text}\n--- typst ---\n{nopre}"
            );
        }
        for bad in ["0ZeroNote", "-2NegNote", "[0]", "[-2]", "[\u{2212}2]"] {
            assert!(
                !pdf_text.contains(bad),
                "unexpected fallback `{bad}` in empty roman footnote nopre PDF:\n{pdf_text}\n--- typst ---\n{nopre}"
            );
        }
    }
}

#[test]
fn user_register_page_dependency_propagates_across_natural_overflow_in_pdf() {
    let mut overflow_body = String::new();
    for i in 1..=45 {
        overflow_body.push_str(&format!("User register overflow paragraph {i}.\n\n"));
    }

    let doc = format!(
        r#"
\documentclass{{article}}
\begin{{document}}
\newcount\myreg
\count10=\value{{page}}
\myreg=\value{{page}}
\advance\myreg by 10
P1=\ifnum\myreg>11 LATER\else FIRST\fi|\ifnum\count10>1 C10-LATER\else C10-FIRST\fi|M=\the\myreg|C=\the\count10.

{overflow_body}
\count10=\value{{page}}
\myreg=\value{{page}}
\advance\myreg by 10
P2=\ifnum\myreg>11 LATER\else FIRST\fi|\ifnum\count10>1 C10-LATER\else C10-FIRST\fi|M=\the\myreg|C=\the\count10.
\end{{document}}
"#
    );
    let pure = expand_latex(&doc);
    assert!(!pure.contains("tylax"), "{pure}");

    let typst = latex_document_to_typst(&doc);
    assert!(!typst.contains("\\tylax"), "{typst}");
    if let Some(pdf_text) = compile_typst_to_text("tylax_user_reg_page_dep", &typst) {
        for expected in [
            "P1=FIRST|C10-FIRST|M=11|C=1.",
            "P2=LATER|C10-LATER|M=12|C=2.",
        ] {
            assert!(
                pdf_text.contains(expected),
                "missing `{expected}` in user register page dependency PDF:\n{pdf_text}\n--- typst ---\n{typst}"
            );
        }
    }

    let nopre = latex_document_to_typst_with_options(
        &doc,
        &L2TOptions {
            preamble: PreambleMode::None,
            ..L2TOptions::default()
        },
    );
    if let Some(pdf_text) = compile_typst_to_text("tylax_user_reg_page_dep_nopre", &nopre) {
        for expected in [
            "P1=FIRST|C10-FIRST|M=11|C=1.",
            "P2=LATER|C10-LATER|M=12|C=2.",
        ] {
            assert!(
                pdf_text.contains(expected),
                "missing `{expected}` in user register page dependency nopre PDF:\n{pdf_text}\n--- typst ---\n{nopre}"
            );
        }
    }
}

#[test]
fn indirect_thefootnote_macro_redefinition_syncs_footnotes_in_pdf() {
    let doc = r#"
\documentclass{article}
\newcommand{\stylefn}{\roman{footnote}}
\renewcommand{\thefootnote}{\stylefn}
\begin{document}
A\footnote{First\label{f1}}
\renewcommand{\stylefn}{\arabic{footnote}}
B\footnote{Second\label{f2}}
{\renewcommand{\stylefn}{\alph{footnote}} C\footnote{Third\label{f3}}}
D\footnote{Fourth\label{f4}}
Refs=\ref{f1},\ref{f2},\ref{f3},\ref{f4}|The=\thefootnote.
\end{document}
"#;
    let pure = expand_latex(doc);
    assert!(!pure.contains("tylax"), "{pure}");

    let typst = latex_document_to_typst(doc);
    assert!(!typst.contains("\\tylax"), "{typst}");
    if let Some(pdf_text) = compile_typst_to_text("tylax_indirect_thefootnote", &typst) {
        for expected in [
            "Ai",
            "iFirst",
            "B2",
            "2Second",
            "Cc",
            "cThird",
            "D4",
            "4Fourth",
            "Refs=i,2,c,4|The=4.",
        ] {
            assert!(
                pdf_text.contains(expected),
                "missing `{expected}` in indirect thefootnote PDF:\n{pdf_text}\n--- typst ---\n{typst}"
            );
        }
    }

    let nopre = latex_document_to_typst_with_options(
        doc,
        &L2TOptions {
            preamble: PreambleMode::None,
            ..L2TOptions::default()
        },
    );
    if let Some(pdf_text) = compile_typst_to_text("tylax_indirect_thefootnote_nopre", &nopre) {
        for expected in [
            "Ai",
            "iFirst",
            "B2",
            "2Second",
            "Cc",
            "cThird",
            "D4",
            "4Fourth",
            "Refs=i,2,c,4|The=4.",
        ] {
            assert!(
                pdf_text.contains(expected),
                "missing `{expected}` in indirect thefootnote nopre PDF:\n{pdf_text}\n--- typst ---\n{nopre}"
            );
        }
    }
}

#[test]
fn nested_explicit_footnotes_preserve_outer_mark_and_counter_in_pdf() {
    let doc = r#"
\documentclass{article}
\begin{document}
A\footnote[2]{Outer\label{fo} \footnote[4]{Inner}}
B\footnote{Next\label{fn}}
C\footnote{Third\label{ft}}
Refs=\ref{fo},\ref{fn},\ref{ft}.
\end{document}
"#;
    let pure = expand_latex(doc);
    assert!(!pure.contains("tylax"), "{pure}");

    let typst = latex_document_to_typst(doc);
    assert!(!typst.contains("\\tylax"), "{typst}");
    if let Some(pdf_text) = compile_typst_to_text("tylax_nested_explicit_fn", &typst) {
        for expected in [
            "A2",
            "B1",
            "C2",
            "2Outer 4",
            "1Next",
            "2Third",
            "Refs=2,1,2.",
        ] {
            assert!(
                pdf_text.contains(expected),
                "missing `{expected}` in nested explicit footnote PDF:\n{pdf_text}\n--- typst ---\n{typst}"
            );
        }
        for bad in ["A1", "B2", "Inner"] {
            assert!(
                !pdf_text.contains(bad),
                "unexpected `{bad}` in nested explicit footnote PDF:\n{pdf_text}\n--- typst ---\n{typst}"
            );
        }
    }

    let nopre = latex_document_to_typst_with_options(
        doc,
        &L2TOptions {
            preamble: PreambleMode::None,
            ..L2TOptions::default()
        },
    );
    if let Some(pdf_text) = compile_typst_to_text("tylax_nested_explicit_fn_nopre", &nopre) {
        for expected in [
            "A2",
            "B1",
            "C2",
            "2Outer 4",
            "1Next",
            "2Third",
            "Refs=2,1,2.",
        ] {
            assert!(
                pdf_text.contains(expected),
                "missing `{expected}` in nested explicit footnote nopre PDF:\n{pdf_text}\n--- typst ---\n{nopre}"
            );
        }
        for bad in ["A1", "B2", "Inner"] {
            assert!(
                !pdf_text.contains(bad),
                "unexpected `{bad}` in nested explicit footnote nopre PDF:\n{pdf_text}\n--- typst ---\n{nopre}"
            );
        }
    }
}

#[test]
fn deep_nested_custom_list_items_and_direct_sublists_keep_depth_in_pdf() {
    let doc = r#"
\documentclass{article}
\begin{document}
\begin{enumerate}
\item[X]
  \begin{enumerate}
  \item SubOne
  \item SubTwo
  \end{enumerate}
\end{enumerate}

\begin{enumerate}
\item OuterOne
  \begin{enumerate}
  \item[X] MidCustom
    \begin{enumerate}
    \item DeepOne
    \item DeepTwo
    \end{enumerate}
  \end{enumerate}
\end{enumerate}

\begin{enumerate}
\item[X]
  \begin{enumerate}
  \item[Y]
    \begin{enumerate}
    \item DoubleCustomA
    \item DoubleCustomB
    \end{enumerate}
  \end{enumerate}
\end{enumerate}
\end{document}
"#;
    let pure = expand_latex(doc);
    assert!(!pure.contains("tylax"), "{pure}");

    let typst = latex_document_to_typst(doc);
    assert!(!typst.contains("\\tylax"), "{typst}");
    if let Some(pdf_text) = compile_typst_to_text("tylax_deep_custom_lists", &typst) {
        for expected in [
            "(a) SubOne",
            "(b) SubTwo",
            "1. OuterOne",
            "MidCustom",
            "i. DeepOne",
            "ii. DeepTwo",
            "i. DoubleCustomA",
            "ii. DoubleCustomB",
        ] {
            assert!(
                pdf_text.contains(expected),
                "missing `{expected}` in deep custom list PDF:\n{pdf_text}\n--- typst ---\n{typst}"
            );
        }
        for bad in ["i. SubTwo", "1. SubOne", "A. DeepOne", "A. DoubleCustomA"] {
            assert!(
                !pdf_text.contains(bad),
                "unexpected wrong list marker `{bad}` in deep custom list PDF:\n{pdf_text}\n--- typst ---\n{typst}"
            );
        }
    }

    let nopre = latex_document_to_typst_with_options(
        doc,
        &L2TOptions {
            preamble: PreambleMode::None,
            ..L2TOptions::default()
        },
    );
    if let Some(pdf_text) = compile_typst_to_text("tylax_deep_custom_lists_nopre", &nopre) {
        for expected in [
            "(a) SubOne",
            "(b) SubTwo",
            "1. OuterOne",
            "MidCustom",
            "i. DeepOne",
            "ii. DeepTwo",
            "i. DoubleCustomA",
            "ii. DoubleCustomB",
        ] {
            assert!(
                pdf_text.contains(expected),
                "missing `{expected}` in deep custom list nopre PDF:\n{pdf_text}\n--- typst ---\n{nopre}"
            );
        }
        for bad in ["i. SubTwo", "1. SubOne", "A. DeepOne", "A. DoubleCustomA"] {
            assert!(
                !pdf_text.contains(bad),
                "unexpected wrong list marker `{bad}` in deep custom list nopre PDF:\n{pdf_text}\n--- typst ---\n{nopre}"
            );
        }
    }
}

#[test]
fn register_page_snapshot_persists_across_pagebreak_and_natural_overflow_in_pdf() {
    let mut overflow_body = String::new();
    for i in 1..=45 {
        overflow_body.push_str(&format!("Page snapshot overflow paragraph {i}.\n\n"));
    }

    let doc = format!(
        r#"
\documentclass{{article}}
\begin{{document}}
\newcount\saved
\saved=\value{{page}}
PageOneBody.
\newpage
PageTwoCheck: Saved=\the\saved|\ifnum\saved>1 LATER\else FIRST\fi.
\advance\saved by 10
Plus=\the\saved.
{{\saved=\value{{page}} InGroup=\the\saved}}
OutGroup=\the\saved.
\setcounter{{section}}{{\value{{page}}}}
\newpage
SecAfterBreak=\thesection.
\saved=\value{{page}}

{overflow_body}
AfterOverflow: StillThree=\the\saved|\ifnum\saved>3 ERR\else OK\fi.
\end{{document}}
"#
    );
    let pure = expand_latex(&doc);
    assert!(!pure.contains("tylax"), "{pure}");

    let typst = latex_document_to_typst(&doc);
    assert!(!typst.contains("\\tylax"), "{typst}");
    if let Some(pdf_text) = compile_typst_to_text("tylax_reg_page_snapshot", &typst) {
        for expected in [
            "PageOneBody.",
            "PageTwoCheck: Saved=1|FIRST.",
            "Plus=11.",
            "InGroup=2",
            "OutGroup=11.",
            "SecAfterBreak=2.",
            "AfterOverflow: StillThree=3|OK.",
        ] {
            assert!(
                pdf_text.contains(expected),
                "missing `{expected}` in register page snapshot PDF:\n{pdf_text}\n--- typst ---\n{typst}"
            );
        }
    }

    let nopre = latex_document_to_typst_with_options(
        &doc,
        &L2TOptions {
            preamble: PreambleMode::None,
            ..L2TOptions::default()
        },
    );
    if let Some(pdf_text) = compile_typst_to_text("tylax_reg_page_snapshot_nopre", &nopre) {
        for expected in [
            "PageOneBody.",
            "PageTwoCheck: Saved=1|FIRST.",
            "Plus=11.",
            "InGroup=2",
            "OutGroup=11.",
            "SecAfterBreak=2.",
            "AfterOverflow: StillThree=3|OK.",
        ] {
            assert!(
                pdf_text.contains(expected),
                "missing `{expected}` in register page snapshot nopre PDF:\n{pdf_text}\n--- typst ---\n{nopre}"
            );
        }
    }
}

#[test]
fn title_and_author_footnotes_compile_without_op_leak_in_pdf() {
    let doc = r#"
\documentclass{article}
\title{Title\footnote{Note}}
\author{AuthorName\footnote{AuthNote}}
\begin{document}
\maketitle
Body\footnote{BodyNote}\label{fb}
The=\thefootnote|Ref=\ref{fb}.
\end{document}
"#;
    let pure = expand_latex(doc);
    assert!(!pure.contains("tylax"), "{pure}");

    let typst = latex_document_to_typst(doc);
    assert!(
        !typst.contains("\\tylax") && !typst.contains("k0_"),
        "{typst}"
    );
    assert!(typst.contains("title: \"Title\""), "{typst}");
    assert!(typst.contains("author: \"AuthorName\""), "{typst}");
    assert!(!typst.contains("title: \"Title#footnote"), "{typst}");
    if let Some(pdf_text) = compile_typst_to_text("tylax_title_author_fn", &typst) {
        for expected in [
            "Title*",
            "AuthorName\u{2020}",
            "Note",
            "AuthNote",
            "Body1",
            "1BodyNote",
            "The=1|Ref=1.",
        ] {
            assert!(
                pdf_text.contains(expected),
                "missing `{expected}` in title/author footnote PDF:\n{pdf_text}\n--- typst ---\n{typst}"
            );
        }
        for bad in ["k0_", "Title{Note}", "AuthorName{AuthNote}"] {
            assert!(
                !pdf_text.contains(bad),
                "unexpected `{bad}` in title/author footnote PDF:\n{pdf_text}\n--- typst ---\n{typst}"
            );
        }
    }

    let nopre = latex_document_to_typst_with_options(
        doc,
        &L2TOptions {
            preamble: PreambleMode::None,
            ..L2TOptions::default()
        },
    );
    assert!(
        !nopre.contains("\\tylax") && !nopre.contains("k0_"),
        "{nopre}"
    );
    assert!(nopre.contains("title: \"Title\""), "{nopre}");
    assert!(nopre.contains("author: \"AuthorName\""), "{nopre}");
    assert!(!nopre.contains("title: \"Title#footnote"), "{nopre}");
    if let Some(pdf_text) = compile_typst_to_text("tylax_title_author_fn_nopre", &nopre) {
        for expected in [
            "Title*",
            "AuthorName\u{2020}",
            "Note",
            "AuthNote",
            "Body1",
            "1BodyNote",
            "The=1|Ref=1.",
        ] {
            assert!(
                pdf_text.contains(expected),
                "missing `{expected}` in title/author footnote nopre PDF:\n{pdf_text}\n--- typst ---\n{nopre}"
            );
        }
        for bad in ["k0_", "Title{Note}", "AuthorName{AuthNote}"] {
            assert!(
                !pdf_text.contains(bad),
                "unexpected `{bad}` in title/author footnote nopre PDF:\n{pdf_text}\n--- typst ---\n{nopre}"
            );
        }
    }

    // Also cover \thanks and explicit \footnote[...] in preamble metadata.
    let thanks_meta = r#"
\documentclass{article}
\title{ThanksTitle\thanks{TitleThanks}}
\author{ThanksAuthor\thanks{AuthThanks}}
\begin{document}
\maketitle
After\footnote{AfterNote}.
\end{document}
"#;
    let thanks_typst = latex_document_to_typst(thanks_meta);
    assert!(
        !thanks_typst.contains("\\tylax") && !thanks_typst.contains("k0_"),
        "{thanks_typst}"
    );
    assert!(
        thanks_typst.contains("title: \"ThanksTitle\""),
        "{thanks_typst}"
    );
    assert!(
        thanks_typst.contains("author: \"ThanksAuthor\""),
        "{thanks_typst}"
    );
    if let Some(pdf_text) = compile_typst_to_text("tylax_thanks_title_fn", &thanks_typst) {
        for expected in [
            "ThanksTitle*",
            "TitleThanks",
            "ThanksAuthor\u{2020}",
            "AuthThanks",
            "After1.",
            "1AfterNote",
        ] {
            assert!(
                pdf_text.contains(expected),
                "missing `{expected}` in thanks title/author footnote PDF:\n{pdf_text}\n--- typst ---\n{thanks_typst}"
            );
        }
        for bad in ["ThanksTitle{TitleThanks}", "ThanksAuthor{AuthThanks}"] {
            assert!(
                !pdf_text.contains(bad),
                "unexpected `{bad}` in thanks title/author footnote PDF:\n{pdf_text}\n--- typst ---\n{thanks_typst}"
            );
        }
    }

    // Post-\begin{document} metadata and snippet mode also must not leak op handles.
    let in_body_meta = r#"
\documentclass{article}
\begin{document}
\title{BodyTitle\footnote{BodyMetaNote}}
\author{BodyAuthor}
\maketitle
After\footnote{AfterNote}.
\end{document}
"#;
    let in_body_typst = latex_document_to_typst(in_body_meta);
    assert!(
        !in_body_typst.contains("\\tylax") && !in_body_typst.contains("k0_"),
        "{in_body_typst}"
    );
    if let Some(pdf_text) = compile_typst_to_text("tylax_in_body_title_fn", &in_body_typst) {
        for expected in ["BodyTitle", "BodyAuthor", "After", "AfterNote"] {
            assert!(
                pdf_text.contains(expected),
                "missing `{expected}` in post-document title footnote PDF:\n{pdf_text}\n--- typst ---\n{in_body_typst}"
            );
        }
    }

    let snippet = latex_to_typst(r"\title{Title\footnote{Note}}\author{A}");
    assert!(
        !snippet.contains("k0_") && !snippet.contains("tylax"),
        "{snippet}"
    );
}

#[test]
fn texttt_page_snapshot_and_footnote_do_not_leak_ops_in_pdf() {
    let doc = r#"
\documentclass{article}
\newcounter{foo}
\begin{document}
A \texttt{ID\setcounter{foo}{\value{page}}}. Saved=\thefoo.
B \texttt{Foo\footnote{Bar}}.
C \texttt{Sec\setcounter{section}{4}}
\section{After}
SecAfter=\thesection.
\end{document}
"#;
    let pure = expand_latex(doc);
    assert!(!pure.contains("tylax"), "{pure}");

    let typst = latex_document_to_typst(doc);
    assert!(
        !typst.contains("\\tylax") && !typst.contains("k0_"),
        "{typst}"
    );
    if let Some(pdf_text) = compile_typst_to_text("tylax_texttt_ops_no_leak", &typst) {
        for expected in [
            "ID.",
            "Saved=1.",
            "B Foo1.",
            "1Bar",
            "5. After",
            "SecAfter=5.",
        ] {
            assert!(
                pdf_text.contains(expected),
                "missing `{expected}` in texttt ops PDF:\n{pdf_text}\n--- typst ---\n{typst}"
            );
        }
        for bad in ["tylaxop", "k0_", "Saved=0", "\\footnoteBar"] {
            assert!(
                !pdf_text.contains(bad),
                "unexpected `{bad}` in texttt ops PDF:\n{pdf_text}\n--- typst ---\n{typst}"
            );
        }
    }

    let nopre = latex_document_to_typst_with_options(
        doc,
        &L2TOptions {
            preamble: PreambleMode::None,
            ..L2TOptions::default()
        },
    );
    assert!(
        !nopre.contains("\\tylax") && !nopre.contains("k0_"),
        "{nopre}"
    );
    if let Some(pdf_text) = compile_typst_to_text("tylax_texttt_ops_no_leak_nopre", &nopre) {
        for expected in ["ID.", "Saved=1.", "B Foo1.", "1Bar", "After", "SecAfter=5."] {
            assert!(
                pdf_text.contains(expected),
                "missing `{expected}` in texttt ops nopre PDF:\n{pdf_text}\n--- typst ---\n{nopre}"
            );
        }
        for bad in ["tylaxop", "k0_", "Saved=0", "\\footnoteBar"] {
            assert!(
                !pdf_text.contains(bad),
                "unexpected `{bad}` in texttt ops nopre PDF:\n{pdf_text}\n--- typst ---\n{nopre}"
            );
        }
    }
}

#[test]
fn texttt_preserves_counter_order_snapshots_and_footnotes_in_pdf() {
    let doc = r#"
\documentclass{article}
\newcount\a
\newcount\b
\begin{document}
Order: \texttt{A=\thepage\setcounter{page}{7},B=\thepage}.
\setcounter{page}{1}
Snap: \texttt{\a=\value{page}A=\the\a\setcounter{page}{5}\b=\value{page},B=\the\b}.
\setcounter{page}{1}
Fn: \texttt{A\footnote{First\label{tf1}}X} B\footnote{Second\label{tf2}} Refs=\ref{tf1},\ref{tf2}|The=\thefootnote.
OptFn: \texttt{E\footnote[9]{Nine}} C\footnote{Third}.
\renewcommand{\thepage}{Page-\arabic{page}}
\setcounter{page}{8}
Fmt: \texttt{P=\thepage}.
\end{document}
"#;
    let pure = expand_latex(doc);
    assert!(!pure.contains("tylax"), "{pure}");

    let typst = latex_document_to_typst(doc);
    assert!(
        !typst.contains("\\tylax") && !typst.contains("k0_"),
        "{typst}"
    );
    if let Some(pdf_text) = compile_typst_to_text("tylax_texttt_order_fn", &typst) {
        for expected in [
            "Order: A=1,B=7.",
            "Snap: A=1,B=5.",
            "Fn: A1X B2 Refs=1,2|The=2.",
            "1First",
            "2Second",
            "OptFn: E9 C3.",
            "9Nine",
            "3Third",
            "Fmt: P=Page-8.",
        ] {
            assert!(
                pdf_text.contains(expected),
                "missing `{expected}` in texttt ordered PDF:\n{pdf_text}\n--- typst ---\n{typst}"
            );
        }
        for bad in ["A=7,B=7", "A=5,B=5", "\\footnoteFirst", "tylaxop"] {
            assert!(
                !pdf_text.contains(bad),
                "unexpected `{bad}` in texttt ordered PDF:\n{pdf_text}\n--- typst ---\n{typst}"
            );
        }
    }

    let nopre = latex_document_to_typst_with_options(
        doc,
        &L2TOptions {
            preamble: PreambleMode::None,
            ..L2TOptions::default()
        },
    );
    assert!(
        !nopre.contains("\\tylax") && !nopre.contains("k0_"),
        "{nopre}"
    );
    if let Some(pdf_text) = compile_typst_to_text("tylax_texttt_order_fn_nopre", &nopre) {
        for expected in [
            "Order: A=1,B=7.",
            "Snap: A=1,B=5.",
            "Fn: A1X B2 Refs=1,2|The=2.",
            "1First",
            "2Second",
            "OptFn: E9 C3.",
            "9Nine",
            "3Third",
            "Fmt: P=Page-8.",
        ] {
            assert!(
                pdf_text.contains(expected),
                "missing `{expected}` in texttt ordered nopre PDF:\n{pdf_text}\n--- typst ---\n{nopre}"
            );
        }
        for bad in ["A=7,B=7", "A=5,B=5", "\\footnoteFirst", "tylaxop"] {
            assert!(
                !pdf_text.contains(bad),
                "unexpected `{bad}` in texttt ordered nopre PDF:\n{pdf_text}\n--- typst ---\n{nopre}"
            );
        }
    }
}

#[test]
fn indirect_footnote_style_inside_textbf_and_emph_keeps_outer_style_in_pdf() {
    let doc = r#"
\documentclass{article}
\newcommand{\stylefn}{\roman{footnote}}
\renewcommand{\thefootnote}{\stylefn}
\begin{document}
Z\footnote{Zero\label{f0}}
\renewcommand{\stylefn}{\arabic{footnote}}
\textbf{A\footnote{First\label{f1}}}
B\footnote{Second\label{f2}}
\emph{C\footnote{Third\label{f3}}}
\renewcommand{\stylefn}{\roman{footnote}}
\emph{D\footnote{Fourth\label{f4}}}
E\footnote{Fifth\label{f5}}
{\renewcommand{\stylefn}{\alph{footnote}} \textbf{F\footnote{Sixth\label{f6}}}}
G\footnote{Seventh\label{f7}}
Refs=\ref{f0},\ref{f1},\ref{f2},\ref{f3},\ref{f4},\ref{f5},\ref{f6},\ref{f7}|The=\thefootnote.
\end{document}
"#;
    let pure = expand_latex(doc);
    assert!(!pure.contains("tylax"), "{pure}");

    let typst = latex_document_to_typst(doc);
    assert!(!typst.contains("\\tylax"), "{typst}");
    if let Some(pdf_text) = compile_typst_to_text("tylax_fn_inline_scope", &typst) {
        for expected in [
            "Zi",
            "A2",
            "B3",
            "C4",
            "Dv",
            "Evi",
            "Fg",
            "Gviii",
            "2First",
            "3Second",
            "4Third",
            "vFourth",
            "viFifth",
            "gSixth",
            "viiiSeventh",
            "Refs=i,2,3,4,v,vi,g,viii|The=viii.",
        ] {
            assert!(
                pdf_text.contains(expected),
                "missing `{expected}` in inline-scoped footnote style PDF:\n{pdf_text}\n--- typst ---\n{typst}"
            );
        }
        assert!(
            !pdf_text.contains("Bii") && !pdf_text.contains("iiiSecond"),
            "stale roman style leaked to outer footnote in PDF:\n{pdf_text}\n--- typst ---\n{typst}"
        );
    }

    let nopre = latex_document_to_typst_with_options(
        doc,
        &L2TOptions {
            preamble: PreambleMode::None,
            ..L2TOptions::default()
        },
    );
    if let Some(pdf_text) = compile_typst_to_text("tylax_fn_inline_scope_nopre", &nopre) {
        for expected in [
            "Zi",
            "A2",
            "B3",
            "C4",
            "Dv",
            "Evi",
            "Fg",
            "Gviii",
            "2First",
            "3Second",
            "4Third",
            "vFourth",
            "viFifth",
            "gSixth",
            "viiiSeventh",
            "Refs=i,2,3,4,v,vi,g,viii|The=viii.",
        ] {
            assert!(
                pdf_text.contains(expected),
                "missing `{expected}` in inline-scoped footnote style nopre PDF:\n{pdf_text}\n--- typst ---\n{nopre}"
            );
        }
    }
}

#[test]
fn mixed_explicit_outer_and_normal_inner_footnote_numbering_in_pdf() {
    let doc = r#"
\documentclass{article}
\begin{document}
A\footnote[9]{Outer\footnote{Inner}}
B\footnote{Next\label{fn}}
Refs=\ref{fn}|The=\thefootnote.
\newpage
Z\footnote{FirstNormal\label{fz}}
X\footnote[9]{OuterTwo\footnote{InnerTwo}}
Y\footnote{AfterTwo\label{fy}}
RefsTwo=\ref{fz},\ref{fy}|TheTwo=\thefootnote.
\end{document}
"#;
    let pure = expand_latex(doc);
    assert!(!pure.contains("tylax"), "{pure}");

    let typst = latex_document_to_typst(doc);
    assert!(!typst.contains("\\tylax"), "{typst}");
    if let Some(pdf_text) = compile_typst_to_text("tylax_mixed_nested_fn", &typst) {
        for expected in [
            "A9",
            "B2",
            "9Outer1",
            "2Next",
            "Refs=2|The=2.",
            "Z3",
            "X9",
            "Y5",
            "3FirstNormal",
            "9OuterTwo4",
            "5AfterTwo",
            "RefsTwo=3,5|TheTwo=5.",
        ] {
            assert!(
                pdf_text.contains(expected),
                "missing `{expected}` in mixed nested footnote PDF:\n{pdf_text}\n--- typst ---\n{typst}"
            );
        }
        for bad in ["9Outer2", "Inner", "InnerTwo"] {
            assert!(
                !pdf_text.contains(bad),
                "unexpected `{bad}` in mixed nested footnote PDF:\n{pdf_text}\n--- typst ---\n{typst}"
            );
        }
    }

    let nopre = latex_document_to_typst_with_options(
        doc,
        &L2TOptions {
            preamble: PreambleMode::None,
            ..L2TOptions::default()
        },
    );
    if let Some(pdf_text) = compile_typst_to_text("tylax_mixed_nested_fn_nopre", &nopre) {
        for expected in [
            "A9",
            "B2",
            "9Outer1",
            "2Next",
            "Refs=2|The=2.",
            "Z3",
            "X9",
            "Y5",
            "3FirstNormal",
            "9OuterTwo4",
            "5AfterTwo",
            "RefsTwo=3,5|TheTwo=5.",
        ] {
            assert!(
                pdf_text.contains(expected),
                "missing `{expected}` in mixed nested footnote nopre PDF:\n{pdf_text}\n--- typst ---\n{nopre}"
            );
        }
        for bad in ["9Outer2", "Inner", "InnerTwo"] {
            assert!(
                !pdf_text.contains(bad),
                "unexpected `{bad}` in mixed nested footnote nopre PDF:\n{pdf_text}\n--- typst ---\n{nopre}"
            );
        }
    }

    // Cover normal+normal, roman explicit+normal, and negative signed+normal nested footnotes.
    let styles_doc = r#"
\documentclass{article}
\begin{document}
N: A\footnote{OuterN\footnote{InnerN}} B\footnote{AfterN}.
\renewcommand{\thefootnote}{\roman{footnote}}
R: C\footnote[9]{OuterR\footnote{InnerR}} D\footnote{AfterR}.
\renewcommand{\thefootnote}{\arabic{footnote}}
\setcounter{footnote}{-1}
Neg: E\footnote[9]{OuterNeg\footnote{InnerNeg}} F\footnote{AfterNeg}.
\end{document}
"#;
    let pure_styles = expand_latex(styles_doc);
    assert!(!pure_styles.contains("tylax"), "{pure_styles}");

    for (tag, use_nopre) in [("def", false), ("nopre", true)] {
        let converted = if use_nopre {
            latex_document_to_typst_with_options(
                styles_doc,
                &L2TOptions {
                    preamble: PreambleMode::None,
                    ..L2TOptions::default()
                },
            )
        } else {
            latex_document_to_typst(styles_doc)
        };
        assert!(!converted.contains("\\tylax"), "{converted}");
        if let Some(pdf_text) =
            compile_typst_to_text(&format!("tylax_nested_styles_{tag}"), &converted)
        {
            for expected in [
                "N: A1 B3.",
                "R: Cix Dv.",
                "Neg: E9 F1.",
                "1OuterN2",
                "3AfterN",
                "ixOuterRiv",
                "vAfterR",
                "9OuterNeg0",
                "1AfterNeg",
            ] {
                assert!(
                    pdf_text.contains(expected),
                    "missing `{expected}` in nested styles ({tag}) PDF:\n{pdf_text}\n--- typst ---\n{converted}"
                );
            }
            for bad in ["InnerN", "InnerR", "InnerNeg"] {
                assert!(
                    !pdf_text.contains(bad),
                    "unexpected inner body `{bad}` in nested styles ({tag}) PDF:\n{pdf_text}\n--- typst ---\n{converted}"
                );
            }
        }
    }
}

#[test]
fn nested_footnotes_three_levels_and_discarded_side_effects_in_pdf() {
    let doc = r#"
\documentclass{article}
\begin{document}
Outer\footnote{Level1\footnote{Level2\footnote{Level3}}} After\footnote{Next}.
SecBefore=\thesection|A\footnote{OuterA\footnote{InnerA\setcounter{section}{5}}} SecAfter=\thesection.
\section{AfterSec}
\end{document}
"#;
    let pure = expand_latex(doc);
    assert!(!pure.contains("tylax"), "{pure}");

    for (tag, use_nopre) in [("def", false), ("nopre", true)] {
        let converted = if use_nopre {
            latex_document_to_typst_with_options(
                doc,
                &L2TOptions {
                    preamble: PreambleMode::None,
                    ..L2TOptions::default()
                },
            )
        } else {
            latex_document_to_typst(doc)
        };
        assert!(!converted.contains("\\tylax"), "{converted}");
        if let Some(pdf_text) =
            compile_typst_to_text(&format!("tylax_nested_3lvl_{tag}"), &converted)
        {
            for expected in [
                "Outer1 After4.",
                "SecBefore=0|A5 SecAfter=5.",
                "1Level12",
                "4Next",
                "5OuterA6",
            ] {
                assert!(
                    pdf_text.contains(expected),
                    "missing `{expected}` in 3-level nested footnote ({tag}) PDF:\n{pdf_text}\n--- typst ---\n{converted}"
                );
            }
            if !use_nopre {
                assert!(
                    pdf_text.contains("6. AfterSec"),
                    "missing `6. AfterSec` in default PDF:\n{pdf_text}\n--- typst ---\n{converted}"
                );
            } else {
                assert!(
                    pdf_text.contains("AfterSec"),
                    "missing `AfterSec` in nopre PDF:\n{pdf_text}\n--- typst ---\n{converted}"
                );
            }
            for bad in ["Level2", "Level3", "InnerA"] {
                assert!(
                    !pdf_text.contains(bad),
                    "unexpected discarded body `{bad}` in 3-level nested footnote ({tag}) PDF:\n{pdf_text}\n--- typst ---\n{converted}"
                );
            }
        }
    }
}

#[test]
fn metadata_order_override_body_and_escapes_in_pdf() {
    let preamble_doc = r#"
\documentclass{article}
\author{Auth\_One\&Co\thanks{Grant \#1}}
\title{Initial Title}
\title{Final\_Title\&\textbf{Note}\thanks{Star \$2}}
\begin{document}
BodyText.
\end{document}
"#;
    let typst = latex_document_to_typst(preamble_doc);
    assert!(!typst.contains("\\tylax"), "{typst}");
    assert!(
        typst.contains("title: \"Final_Title&Note\""),
        "unexpected PDF metadata title:\n{typst}"
    );
    assert!(
        typst.contains("author: \"Auth_One&Co\""),
        "unexpected PDF metadata author:\n{typst}"
    );
    if let Some(pdf_text) = compile_typst_to_text("tylax_metadata_preamble", &typst) {
        let title_pos = pdf_text.find("Final_Title&Note");
        let auth_pos = pdf_text.find("Auth_One&Co");
        assert!(
            matches!((title_pos, auth_pos), (Some(t), Some(a)) if t < a),
            "expected Final_Title before Auth_One in PDF:\n{pdf_text}\n--- typst ---\n{typst}"
        );
        for expected in ["Star $2", "Grant #1", "BodyText."] {
            assert!(
                pdf_text.contains(expected),
                "missing `{expected}` in metadata preamble PDF:\n{pdf_text}\n--- typst ---\n{typst}"
            );
        }
        assert!(
            !pdf_text.contains("Initial Title"),
            "overwritten title should not render in PDF:\n{pdf_text}"
        );
    }

    let body_doc = r#"
\documentclass{article}
\begin{document}
\author{Body\_Auth\thanks{Thanks Note}}
\title{Body\_Title\&More}
\date{2026-01-01}
AfterMeta.
\end{document}
"#;
    let pure_body = expand_latex(body_doc);
    assert!(!pure_body.contains("tylax"), "{pure_body}");

    for (tag, use_nopre) in [("def", false), ("nopre", true)] {
        let converted = if use_nopre {
            latex_document_to_typst_with_options(
                body_doc,
                &L2TOptions {
                    preamble: PreambleMode::None,
                    ..L2TOptions::default()
                },
            )
        } else {
            latex_document_to_typst(body_doc)
        };
        assert!(!converted.contains("\\tylax"), "{converted}");
        assert!(
            converted.contains("title: \"Body_Title&More\""),
            "missing body PDF metadata title ({tag}):\n{converted}"
        );
        assert!(
            converted.contains("author: \"Body_Auth\""),
            "missing body PDF metadata author ({tag}):\n{converted}"
        );
        if let Some(pdf_text) =
            compile_typst_to_text(&format!("tylax_metadata_body_{tag}"), &converted)
        {
            for expected in [
                "Body_Title&More",
                "Body_Auth*",
                "2026-01-01",
                "Thanks Note",
                "AfterMeta.",
            ] {
                assert!(
                    pdf_text.contains(expected),
                    "missing `{expected}` in body metadata ({tag}) PDF:\n{pdf_text}\n--- typst ---\n{converted}"
                );
            }
        }
    }
}

#[test]
fn texttt_backticks_nested_formatting_and_custom_thepage_in_pdf() {
    let doc = r#"
\documentclass{article}
\renewcommand{\thepage}{P-\arabic{page}}
\begin{document}
T1: \texttt{a`b} |
T2: \texttt{a \texttt{b\thepage}} |
T3: \texttt{a \textbf{b}\thepage} |
T4: \texttt{Page=\thepage}.
\end{document}
"#;
    let pure = expand_latex(doc);
    assert!(!pure.contains("tylax"), "{pure}");

    for (tag, use_nopre) in [("def", false), ("nopre", true)] {
        let converted = if use_nopre {
            latex_document_to_typst_with_options(
                doc,
                &L2TOptions {
                    preamble: PreambleMode::None,
                    ..L2TOptions::default()
                },
            )
        } else {
            latex_document_to_typst(doc)
        };
        assert!(!converted.contains("\\tylax"), "{converted}");
        assert!(converted.contains("#raw(\"a`b\");"), "{converted}");
        assert!(converted.contains("#strong[#raw(\"b\");];"), "{converted}");
        assert!(converted.contains("raw(_tylax_fmt_v("), "{converted}");
        if let Some(pdf_text) =
            compile_typst_to_text(&format!("tylax_texttt_nested_{tag}"), &converted)
        {
            for expected in ["T1: a`b |", "T2: a bP-1 |", "T3: a bP-1 |", "T4: Page=P-1."] {
                assert!(
                    pdf_text.contains(expected),
                    "missing `{expected}` in nested texttt ({tag}) PDF:\n{pdf_text}\n--- typst ---\n{converted}"
                );
            }
        }
    }
}

#[test]
fn dynamic_page_set_and_arith_after_natural_overflow_in_pdf() {
    let mut overflow_a = String::new();
    for i in 1..=45 {
        overflow_a.push_str(&format!("Dynamic page overflow A {i}.\n\n"));
    }
    let mut overflow_b = String::new();
    for i in 1..=45 {
        overflow_b.push_str(&format!("Dynamic page overflow B {i}.\n\n"));
    }

    let doc = format!(
        r#"
\documentclass{{article}}
\begin{{document}}
\newcount\saved
\saved=\value{{page}}
StartPage=\the\saved.
{overflow_a}
\setcounter{{page}}{{\saved}}
AfterSet=\thepage.
{overflow_b}
\saved=\value{{page}}
SavedNow=\the\saved.
\addtocounter{{page}}{{\saved}}
AfterAdd=\thepage.
\makeatletter
\c@page=\saved
AfterDirect=\thepage.
\multiply\c@page by 2
\makeatother
AfterMul=\thepage.
\end{{document}}
"#
    );
    let pure = expand_latex(&doc);
    assert!(!pure.contains("tylax"), "{pure}");

    for (tag, use_nopre) in [("def", false), ("nopre", true)] {
        let converted = if use_nopre {
            latex_document_to_typst_with_options(
                &doc,
                &L2TOptions {
                    preamble: PreambleMode::None,
                    ..L2TOptions::default()
                },
            )
        } else {
            latex_document_to_typst(&doc)
        };
        assert!(!converted.contains("\\tylax"), "{converted}");
        if let Some(pdf_text) =
            compile_typst_to_text(&format!("tylax_dyn_page_set_{tag}"), &converted)
        {
            assert!(
                pdf_text.contains("StartPage=1.") && pdf_text.contains("AfterSet=1."),
                "unexpected StartPage/AfterSet in dynamic page set ({tag}) PDF:\n{pdf_text}\n--- typst ---\n{converted}"
            );
            let saved_val: i32 = pdf_text
                .split("SavedNow=")
                .nth(1)
                .and_then(|rest| rest.split('.').next())
                .and_then(|s| s.trim().parse().ok())
                .unwrap_or_else(|| {
                    panic!(
                        "missing `SavedNow=<n>.` in ({tag}) PDF:\n{pdf_text}\n--- typst ---\n{converted}"
                    )
                });
            assert!(
                saved_val >= 2,
                "expected natural overflow after Set=1 to advance page >= 2 in ({tag}) PDF, got {saved_val}:\n{pdf_text}"
            );
            let doubled = saved_val * 2;
            for expected in [
                format!("AfterAdd={doubled}."),
                format!("AfterDirect={saved_val}."),
                format!("AfterMul={doubled}."),
            ] {
                assert!(
                    pdf_text.contains(&expected),
                    "missing `{expected}` in dynamic page set ({tag}) PDF:\n{pdf_text}\n--- typst ---\n{converted}"
                );
            }
        }
    }
}

#[test]
fn custom_thefootnote_templates_and_fnsymbol_in_pdf() {
    let doc = r#"
\documentclass{article}
\begin{document}
\renewcommand{\thefootnote}{[\arabic{footnote}]}
B1: A\footnote{BracketedFirst}\label{fn_br} The=\thefootnote|Ref=\ref{fn_br}.
\renewcommand{\thefootnote}{\fnsymbol{footnote}}
\setcounter{footnote}{0}
S: X\footnote{StarNote} Y\footnote{DaggerNote} Z\footnote{DDaggerNote}\label{fn_sym} RefS=\ref{fn_sym}.
\makeatletter
\renewcommand{\thefootnote}{\the\c@page-\arabic{footnote}}
\makeatother
\setcounter{footnote}{0}
P: Q\footnote{PageFn} M\footnotemark\footnotetext{PageText}.
\end{document}
"#;
    let pure = expand_latex(doc);
    assert!(!pure.contains("tylax"), "{pure}");

    for (tag, use_nopre) in [("def", false), ("nopre", true)] {
        let converted = if use_nopre {
            latex_document_to_typst_with_options(
                doc,
                &L2TOptions {
                    preamble: PreambleMode::None,
                    ..L2TOptions::default()
                },
            )
        } else {
            latex_document_to_typst(doc)
        };
        assert!(!converted.contains("\\tylax"), "{converted}");
        if let Some(pdf_text) =
            compile_typst_to_text(&format!("tylax_custom_thefn_{tag}"), &converted)
        {
            for expected in [
                "B1: A[1] The=[1]|Ref=[1].",
                "[1]",
                "BracketedFirst",
                "S: X* Y\u{2020} Z\u{2021} RefS=\u{2021}.",
                "StarNote",
                "\u{2020}",
                "DaggerNote",
                "\u{2021}",
                "DDaggerNote",
                "P: Q1-1 M1-2.",
                "1-1PageFn",
                "1-2PageText",
            ] {
                assert!(
                    pdf_text.contains(expected),
                    "missing `{expected}` in custom thefootnote ({tag}) PDF:\n{pdf_text}\n--- typst ---\n{converted}"
                );
            }
        }
    }
}

#[test]
fn footnotemark_and_footnotetext_variants_in_pdf() {
    let doc = r#"
\documentclass{article}
\begin{document}
A\footnotemark B.\footnotetext{First} C\footnote{Second}.
M\footnotemark N\footnotemark \addtocounter{footnote}{-1}\footnotetext{MultiOne}\stepcounter{footnote}\footnotetext{MultiTwo} After\footnote{AfterMulti}.
\texttt{TT\footnotemark}\footnotetext{InTT}
E\footnotemark[9] Opt.\footnotetext[9]{OptNine} Next\footnote{AfterOpt}.
\setcounter{footnote}{-2}
Neg\footnotemark\footnotetext{NegOne} \setcounter{footnote}{0}\footnotetext{ZeroOnly} Pos\footnote{PosOne}.
\end{document}
"#;
    let pure = expand_latex(doc);
    assert!(!pure.contains("tylax"), "{pure}");

    for (tag, use_nopre) in [("def", false), ("nopre", true)] {
        let converted = if use_nopre {
            latex_document_to_typst_with_options(
                doc,
                &L2TOptions {
                    preamble: PreambleMode::None,
                    ..L2TOptions::default()
                },
            )
        } else {
            latex_document_to_typst(doc)
        };
        assert!(!converted.contains("\\tylax"), "{converted}");
        if let Some(pdf_text) =
            compile_typst_to_text(&format!("tylax_footnotemark_text_{tag}"), &converted)
        {
            for expected in [
                "A1 B.",
                "C2.",
                "M3 N4",
                "After5.",
                "TT6",
                "E9 Opt.",
                "Next7.",
                "Neg\u{2212}1Pos1.",
                "1First",
                "2Second",
                "3MultiOne",
                "4MultiTwo",
                "5AfterMulti",
                "6InTT",
                "9OptNine",
                "7AfterOpt",
                "-1NegOne",
                "0ZeroOnly",
                "1PosOne",
            ] {
                assert!(
                    pdf_text.contains(expected),
                    "missing `{expected}` in footnotemark/footnotetext ({tag}) PDF:\n{pdf_text}\n--- typst ---\n{converted}"
                );
            }
            for bad in ["B. 1", "Opt. 9"] {
                assert!(
                    !pdf_text.contains(bad),
                    "duplicate body superscript `{bad}` in footnotemark/footnotetext ({tag}) PDF:\n{pdf_text}\n--- typst ---\n{converted}"
                );
            }
        }
    }
}

#[test]
fn title_and_caption_texttt_backticks_paths_and_accents_compile_in_pdf() {
    let doc = r#"
\documentclass{article}
\title{Path \texttt{C:\textbackslash{}tmp} and C:\textbackslash{}bin -- Caf\'e, h\^otel, na\"{\i}ve, fa\c{c}ade}
\begin{document}
\maketitle
\begin{figure}\caption{Run \texttt{a`b} now; Caf\'e, \'{e}t\'{e}, h\^otel, na\"{\i}ve, fa\c{c}ade}\end{figure}
\end{document}
"#;
    let pure = expand_latex(doc);
    assert!(!pure.contains("tylax"), "{pure}");

    for (tag, use_nopre) in [("def", false), ("nopre", true)] {
        let converted = if use_nopre {
            latex_document_to_typst_with_options(
                doc,
                &L2TOptions {
                    preamble: PreambleMode::None,
                    ..L2TOptions::default()
                },
            )
        } else {
            latex_document_to_typst(doc)
        };
        assert!(!converted.contains("\\tylax"), "{converted}");
        assert!(
            converted
                .contains("title: \"Path C:\\\\tmp and C:\\\\bin -- Café, hôtel, naïve, façade\","),
            "unexpected PDF metadata title ({tag}):\n{converted}"
        );
        if let Some(pdf_text) =
            compile_typst_to_text(&format!("tylax_caption_accents_paths_{tag}"), &converted)
        {
            let normalized = pdf_text.split_whitespace().collect::<Vec<_>>().join(" ");
            for expected in [
                "Path C:\\tmp and C:\\bin",
                "Café, hôtel, naïve, façade",
                "Run a`b now; Café, été, hôtel, naïve, façade",
            ] {
                assert!(
                    normalized.contains(expected),
                    "missing `{expected}` in title/caption PDF ({tag}):\n{pdf_text}\n--- typst ---\n{converted}"
                );
            }
        }
    }
}

#[test]
fn metadata_preserves_literal_backslashes_before_at_and_slash_in_pdf() {
    let doc = r#"
\documentclass{article}
\title{Path \texttt{C:\textbackslash{}@user\textbackslash{}tmp} and C:\textbackslash{}/slash}
\author{Jane Doe, jane@example.com, \texttt{D:\textbackslash{}@dir\textbackslash{}/sub}}
\begin{document}
\maketitle
Body.
\end{document}
"#;
    let pure = expand_latex(doc);
    assert!(!pure.contains("tylax"), "{pure}");

    for (tag, use_nopre) in [("def", false), ("nopre", true)] {
        let converted = if use_nopre {
            latex_document_to_typst_with_options(
                doc,
                &L2TOptions {
                    preamble: PreambleMode::None,
                    ..L2TOptions::default()
                },
            )
        } else {
            latex_document_to_typst(doc)
        };
        assert!(!converted.contains("\\tylax"), "{converted}");
        assert!(
            converted.contains("title: \"Path C:\\\\@user\\\\tmp and C:\\\\/slash\","),
            "unexpected PDF metadata title ({tag}):\n{converted}"
        );
        assert!(
            converted.contains("author: \"Jane Doe, jane@example.com, D:\\\\@dir\\\\/sub\","),
            "unexpected PDF metadata author ({tag}):\n{converted}"
        );
        if let Some(pdf_text) =
            compile_typst_to_text(&format!("tylax_metadata_at_slash_{tag}"), &converted)
        {
            let normalized = pdf_text.split_whitespace().collect::<Vec<_>>().join(" ");
            for expected in [
                "Path C:\\@user\\tmp and C:\\/slash",
                "Jane Doe, jane@example.com, D:\\@dir\\/sub",
            ] {
                assert!(
                    normalized.contains(expected),
                    "missing `{expected}` in metadata at/slash PDF ({tag}):\n{pdf_text}\n--- typst ---\n{converted}"
                );
            }
        }
    }
}
