//! Expansion limits of the LaTeX macro engine.
//!
//! `with_max_depth` bounds how deeply expansions nest (not how many macros a
//! document uses), `with_max_tokens` bounds tokens produced by expansion (not
//! the length of the document), thousands of definitions or `\expandafter` /
//! `\csname` uses do not exhaust the stack, and a `\makeatletter` definition
//! leaves the rest of the input untouched.

#[cfg(feature = "cli")]
use std::collections::HashSet;
#[cfg(feature = "cli")]
use std::io::Write;
#[cfg(feature = "cli")]
use std::process::{Command, Stdio};

use tylax::core::latex2typst::engine::engine::{ExpansionConfig, ExpansionContext, ExpansionState};
use tylax::core::latex2typst::engine::{
    detokenize, expand_latex, expand_latex_with_warnings, tokenize, ArgumentErrorType, Engine,
    EngineWarning, MacroDb, MacroDef,
};

#[cfg(feature = "cli")]
const ALOT: usize = 20_000;

/// Uses per expandafter/csname test: thousands, with total output far below the default token limit.
#[cfg(feature = "cli")]
const MANY_USES: usize = 5_000;

fn strip_ws(s: &str) -> String {
    s.chars().filter(|c| !c.is_whitespace()).collect()
}

fn count(haystack: &str, needle: &str) -> usize {
    haystack.matches(needle).count()
}

/// The last `n` characters of `s` (the end of a diagnostic is the useful part).
#[cfg(feature = "cli")]
fn tail(s: &str, n: usize) -> String {
    let chars: Vec<char> = s.chars().collect();
    chars[chars.len().saturating_sub(n)..].iter().collect()
}

fn has_depth_warning(w: &[EngineWarning]) -> bool {
    w.iter()
        .any(|w| matches!(w, EngineWarning::DepthExceeded { .. }))
}

fn has_token_warning(w: &[EngineWarning]) -> bool {
    w.iter()
        .any(|w| matches!(w, EngineWarning::TokenLimitExceeded { .. }))
}

fn has_limit_warning(w: &[EngineWarning]) -> bool {
    has_depth_warning(w) || has_token_warning(w)
}

fn has_runaway_warning(w: &[EngineWarning]) -> bool {
    w.iter().any(|w| {
        matches!(
            w,
            EngineWarning::ArgumentParsingFailed {
                error_kind: ArgumentErrorType::RunawayArgument,
                ..
            }
        )
    })
}

/// Run an engine with the given configuration; returns (output, warnings).
fn run_engine(mut engine: Engine, input: &str) -> (String, Vec<EngineWarning>) {
    let out = engine.process(tokenize(input));
    let warnings = engine.take_structured_warnings();
    (detokenize(&out), warnings)
}

/// A letters-only control-word name, unique per index.
fn alpha_name(prefix: &str, mut i: usize) -> String {
    let mut s = String::from(prefix);
    loop {
        s.push((b'a' + (i % 26) as u8) as char);
        i /= 26;
        if i == 0 {
            break;
        }
    }
    s
}

/// `n` uses of `body` separated by spaces.
fn repeat_uses(body: &str, n: usize) -> String {
    let mut s = String::new();
    for _ in 0..n {
        s.push_str(body);
        s.push(' ');
    }
    s
}

/// Plain prose of roughly `words` words.
fn plain_text(words: usize) -> String {
    let vocab = [
        "lorem",
        "ipsum",
        "dolor",
        "sit",
        "amet",
        "consectetur",
        "adipiscing",
        "elit",
    ];
    let mut s = String::new();
    for i in 0..words {
        s.push_str(vocab[i % vocab.len()]);
        s.push(if i % 17 == 16 { '\n' } else { ' ' });
    }
    s
}

/// A chain `\zqnest<0>` -> `\zqnest<1>` -> (and so on) -> `\zqnest<depth-1>` -> `leaf`.
/// Returns (definitions, name of the outermost macro).
fn nesting_chain(depth: usize, leaf: &str) -> (String, String) {
    let mut defs = String::new();
    for i in 0..depth {
        let name = alpha_name("zqnest", i);
        let body = if i + 1 == depth {
            leaf.to_string()
        } else {
            format!("\\{}", alpha_name("zqnest", i + 1))
        };
        defs.push_str(&format!("\\def\\{}{{{}}}", name, body));
    }
    (defs, alpha_name("zqnest", 0))
}

/// Doubling bomb: level 0 is `xx`, level k is two copies of level k-1.
/// Returns (definitions, name of the top macro).
fn doubling_bomb(levels: usize) -> (String, String) {
    let mut defs = String::from(r"\def\zqbomba{xx}");
    for i in 1..levels {
        defs.push_str(&format!(
            "\\def\\{}{{\\{}\\{}}}",
            alpha_name("zqbomb", i),
            alpha_name("zqbomb", i - 1),
            alpha_name("zqbomb", i - 1)
        ));
    }
    (defs, alpha_name("zqbomb", levels - 1))
}

#[cfg(feature = "cli")]
fn document(body: &str) -> String {
    format!(
        "\\documentclass{{article}}\n\\begin{{document}}\n{}\n\\end{{document}}\n",
        body
    )
}

/// Run the `t2l` CLI (LaTeX -> Typst) in a child process so that a stack
/// overflow cannot take down the test harness.
#[cfg(feature = "cli")]
fn run_cli(input: &str) -> (bool, String, String) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_t2l"))
        .args(["-d", "l2t"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn t2l");
    let mut stdin = child.stdin.take().expect("stdin");
    let data = input.to_string();
    let writer = std::thread::spawn(move || {
        let _ = stdin.write_all(data.as_bytes());
    });
    let out = child.wait_with_output().expect("wait t2l");
    let _ = writer.join();
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

/// Convert with the CLI and require a successful exit. Inputs without a
/// `\documentclass` are wrapped in a minimal document so that the converter
/// treats them as prose.
#[cfg(feature = "cli")]
fn cli_ok(input: &str) -> String {
    let full = if input.contains(r"\documentclass") {
        input.to_string()
    } else {
        document(input)
    };
    let (ok, stdout, stderr) = run_cli(&full);
    assert!(
        ok,
        "t2l did not exit successfully; stderr: {}",
        tail(&stderr, 600)
    );
    stdout
}

/// Alphanumeric runs of the output.
#[cfg(feature = "cli")]
fn words(s: &str) -> HashSet<String> {
    s.split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(|w| w.to_string())
        .collect()
}

#[test]
fn sequential_zero_arg_uses_beyond_default_limit_all_expand() {
    let input = format!(
        r"\newcommand{{\myR}}{{\mathbb{{R}}}} {}",
        repeat_uses(r"\myR", 250)
    );
    let r = expand_latex_with_warnings(&input, false);
    assert_eq!(count(&r.output, r"\mathbb{R}"), 250);
    assert!(!r.output.contains(r"\myR"));
    assert!(!has_depth_warning(&r.warnings), "{:?}", r.warnings);
}

#[test]
fn sequential_one_arg_uses_keep_their_body() {
    let input = format!(
        r"\newcommand{{\vecnorm}}[1]{{\|#1\|}} {}",
        repeat_uses(r"\vecnorm{qv}", 1000)
    );
    let r = expand_latex_with_warnings(&input, false);
    let out = strip_ws(&r.output);
    assert_eq!(count(&out, r"\|qv\|"), 1000);
    assert_eq!(
        count(&out, "qv"),
        1000,
        "no bare argument leftovers expected"
    );
    assert!(!has_depth_warning(&r.warnings), "{:?}", r.warnings);
}

#[test]
fn definition_after_many_uses_still_defines() {
    let input = format!(
        r"\def\xa{{a}} {} \newcommand{{\Foo}}[1]{{FOO<#1>}} \Foo{{arg}}",
        repeat_uses(r"\xa", 300)
    );
    let out = strip_ws(&expand_latex(&input));
    assert!(
        out.contains("FOO<arg>"),
        "{}",
        &out[out.len().saturating_sub(80)..]
    );
    assert!(!out.contains(r"\Foo"));
    assert!(!out.contains("newcommand"));
}

#[test]
fn iftrue_conditional_after_many_uses_still_works() {
    let input = format!(
        r"\def\xa{{a}}\def\Foo{{YESBRANCH}} {} \iftrue \Foo\else NOBRANCH\fi",
        repeat_uses(r"\xa", 300)
    );
    let out = expand_latex(&input);
    assert!(
        out.contains("YESBRANCH"),
        "{}",
        &out[out.len().saturating_sub(80)..]
    );
    assert!(!out.contains("NOBRANCH"));
    assert!(!out.contains(r"\Foo"));
}

#[test]
fn user_environment_after_many_uses_still_works() {
    let input = format!(
        r"\def\xa{{a}}\def\Foo{{BEGINMARK}}\def\Bar{{ENDMARK}} \newenvironment{{zqbox}}{{\Foo}}{{\Bar}} {} \begin{{zqbox}}inside\end{{zqbox}}",
        repeat_uses(r"\xa", 300)
    );
    let out = strip_ws(&expand_latex(&input));
    assert!(
        out.contains("BEGINMARKinsideENDMARK"),
        "{}",
        &out[out.len().saturating_sub(80)..]
    );
    assert!(!out.contains("zqbox"));
}

#[test]
fn many_uses_without_recursion_report_no_depth_warning() {
    let input = format!(
        r"\newcommand{{\myR}}{{\mathbb{{R}}}}\newcommand{{\vecnorm}}[1]{{\|#1\|}} {}",
        repeat_uses(r"$\vecnorm{x} \in \myR$", 500)
    );
    let r = expand_latex_with_warnings(&input, false);
    assert!(
        !has_depth_warning(&r.warnings),
        "{:?}",
        &r.warnings[..r.warnings.len().min(3)]
    );
    assert_eq!(count(&r.output, r"\mathbb{R}"), 500);
}

#[test]
fn small_depth_limit_allows_thousand_sequential_uses() {
    let input = format!(r"\def\xa{{QZ}} {}", repeat_uses(r"\xa", 1000));
    let (out, warnings) = run_engine(Engine::new().with_max_depth(5), &input);
    assert_eq!(count(&out, "QZ"), 1000);
    assert!(
        !has_depth_warning(&warnings),
        "{:?}",
        &warnings[..warnings.len().min(3)]
    );
}

#[test]
fn nesting_beyond_limit_warns_after_many_sequential_uses() {
    let (defs, top) = nesting_chain(60, "DEEPLEAF");
    let input = format!(
        r"\def\xa{{QZ}} {} {} \{}",
        defs,
        repeat_uses(r"\xa", 300),
        top
    );
    let (out, warnings) = run_engine(Engine::new().with_max_depth(10), &input);
    assert_eq!(count(&out, "QZ"), 300);
    assert!(has_depth_warning(&warnings));
}

#[test]
fn csname_chain_counts_only_macro_nesting() {
    let input = format!(
        r"\def\xq{{QZ}}\def\xd{{LEAF}}\def\xc{{\csname xd\endcsname}}\def\xb{{\csname xc\endcsname}}\def\xa{{\csname xb\endcsname}} {} \xa",
        repeat_uses(r"\xq", 300)
    );
    let (out, warnings) = run_engine(Engine::new().with_max_depth(8), &input);
    assert_eq!(count(&out, "QZ"), 300);
    assert!(
        out.contains("LEAF"),
        "{:?}",
        &out[out.len().saturating_sub(80)..]
    );
    assert!(!has_depth_warning(&warnings), "{:?}", warnings);
}

#[test]
fn direct_recursion_warns_and_later_macro_expands() {
    let input = r"\def\xb{AFTERMARK}\def\xa{\xa} \xa \xb";
    let (out, warnings) = run_engine(Engine::new().with_max_depth(20), input);
    assert!(has_depth_warning(&warnings));
    assert!(out.contains("AFTERMARK"), "{:?}", out);
}

#[test]
fn indirect_recursion_warns_and_later_macro_expands() {
    let input = r"\def\Foo{AFTERMARK}\def\xa{\xb}\def\xb{\xa} \xa \Foo";
    let (out, warnings) = run_engine(Engine::new().with_max_depth(20), input);
    assert!(has_depth_warning(&warnings));
    assert!(out.contains("AFTERMARK"), "{:?}", out);
}

#[test]
fn expandafter_tail_recursion_warns_and_later_macro_expands() {
    let input = r"\def\xb{AFTERMARK}\def\zqe{}\def\xa{\expandafter\xa\zqe} \xa \xb";
    let (out, warnings) = run_engine(Engine::new().with_max_depth(20), input);
    assert!(has_depth_warning(&warnings), "{:?}", warnings);
    assert!(out.contains("AFTERMARK"), "{:?}", out);
}

#[cfg(not(feature = "cli"))]
fn doc_for_test(body: &str) -> String {
    format!(
        "\\documentclass{{article}}\n\\begin{{document}}\n{}\n\\end{{document}}\n",
        body
    )
}

#[test]
fn document_definitions_conditionals_environments_after_250_uses() {
    let body = format!(
        "\\newcommand{{\\myR}}{{\\mathbb{{R}}}}\n{}\n\\newcommand{{\\Foo}}{{FOOBODY}}\n\\Foo\n\\newenvironment{{zqbox}}{{BEGINMARK}}{{ENDMARK}}\n\\begin{{zqbox}}inside\\end{{zqbox}}\n\\iftrue YESBRANCH\\else NOBRANCH\\fi\n",
        repeat_uses(r"$\myR$", 250)
    );
    #[cfg(feature = "cli")]
    let doc = document(&body);
    #[cfg(not(feature = "cli"))]
    let doc = doc_for_test(&body);
    let out = strip_ws(&tylax::latex_document_to_typst(&doc));
    assert!(
        out.contains("FOOBODY"),
        "{}",
        &out[out.len().saturating_sub(120)..]
    );
    assert!(out.contains("BEGINMARKinsideENDMARK"));
    assert!(out.contains("YESBRANCH"));
    assert!(!out.contains("NOBRANCH"));
}

#[test]
fn large_plain_document_then_macro_expands_without_token_warning() {
    let input = format!(
        r"\newcommand{{\vecnorm}}[1]{{\|#1\|}} {} \vecnorm{{lastarg}}",
        plain_text(30_000)
    );
    let r = expand_latex_with_warnings(&input, false);
    assert!(strip_ws(&r.output).contains(r"\|lastarg\|"));
    assert!(!has_token_warning(&r.warnings), "{:?}", r.warnings);
}

#[test]
fn small_token_limit_still_stops_doubling_bomb_after_long_text() {
    let (defs, top) = doubling_bomb(20);
    let input = format!(
        r"{} \def\xa{{BEFOREMARK}} {} \xa \{} \xa",
        defs,
        plain_text(3_000),
        top
    );
    let (out, warnings) = run_engine(Engine::new().with_max_tokens(1_000), &input);
    assert!(has_limit_warning(&warnings));
    assert!(out.contains("BEFOREMARK"));
}

#[cfg(feature = "cli")]
#[test]
fn twenty_thousand_newcommands_convert_and_work() {
    let mut input = String::new();
    for i in 0..ALOT {
        input.push_str(&format!(
            "\\newcommand{{\\{}}}{{V{}}}",
            alpha_name("zq", i),
            i
        ));
    }
    let sample: Vec<usize> = (0..ALOT).step_by(97).chain([ALOT - 1]).collect();
    for &i in &sample {
        input.push_str(&format!("\\{}; ", alpha_name("zq", i)));
    }
    let out = words(&cli_ok(&input));
    for &i in &sample {
        assert!(out.contains(&format!("V{}", i)), "missing V{}", i);
    }
}

#[cfg(feature = "cli")]
#[test]
fn thousands_of_expandafter_uses_in_macro_bodies() {
    let input = format!(
        r"\def\xb{{B}}\def\zqw{{\expandafter Q\xb}} {} end",
        repeat_uses(r"\zqw,", MANY_USES)
    );
    let out = cli_ok(&input);
    assert_eq!(count(&out, "QB"), MANY_USES);
}

#[cfg(feature = "cli")]
#[test]
fn thousands_of_bare_expandafter_uses_do_not_crash() {
    let input = format!(
        r"\def\xb{{B}} {} ENDMARKER",
        repeat_uses(r"\expandafter Q\xb,", MANY_USES)
    );
    let out = cli_ok(&input);
    assert!(out.contains("QB"));
    assert!(out.contains("ENDMARKER"));
}

#[cfg(feature = "cli")]
#[test]
fn thousands_of_csname_uses_in_macro_bodies() {
    let input = format!(
        r"\def\xb{{QB}}\def\zqc{{\csname xb\endcsname}} {} end",
        repeat_uses(r"\zqc,", MANY_USES)
    );
    let out = cli_ok(&input);
    assert_eq!(count(&out, "QB"), MANY_USES);
}

#[cfg(feature = "cli")]
#[test]
fn thousands_of_bare_csname_uses_do_not_crash() {
    let input = format!(
        r"\def\xb{{QB}} {} ENDMARKER",
        repeat_uses(r"\csname xb\endcsname,", MANY_USES)
    );
    let out = cli_ok(&input);
    assert!(out.contains("QB"));
    assert!(out.contains("ENDMARKER"));
}

#[test]
fn at_letter_def_does_not_glue_alpha_and_x() {
    let out = expand_latex(r"\makeatletter \def\my@x{Y} \makeatother $\alpha x$");
    assert!(!out.contains(r"\alphax"), "{:?}", out);
    assert!(out.contains(r"\alpha"));
    assert!(out.contains('x'));
}

#[test]
fn at_letter_def_does_not_glue_item_and_text() {
    let out = expand_latex(
        r"\makeatletter \def\my@x{Y} \makeatother \begin{itemize} \item First \item Second \end{itemize}",
    );
    assert!(!out.contains(r"\itemFirst"), "{:?}", out);
    assert!(!out.contains(r"\itemSecond"));
    assert_eq!(count(&out, r"\item"), 2);
    assert!(out.contains("First") && out.contains("Second"));
}

#[test]
fn makeatother_takes_effect_after_at_letter_def() {
    let out =
        expand_latex(r"\newcommand{\foo}{FOOX}\makeatletter \def\my@x{Y} \makeatother \foo@bar");
    assert!(strip_ws(&out).contains("FOOX@bar"), "{:?}", out);
    assert!(!out.contains(r"\foo"));
}

#[test]
fn leading_at_name_defines_and_expands_without_gluing_later_text() {
    let out = expand_latex(r"\makeatletter\def\@zqfoo{ATFOO}\@zqfoo\makeatother $\beta y$");
    assert!(out.contains("ATFOO"), "{:?}", out);
    assert!(!out.contains(r"\betay"), "{:?}", out);
    assert!(out.contains(r"\beta"));
}

#[cfg(feature = "cli")]
#[test]
fn cli_definitions_conditionals_environments_after_thousand_uses() {
    let input = format!(
        "\\def\\xa{{a}}\n{}\n\\newcommand{{\\Foo}}[1]{{LEFTMARK #1 RIGHTMARK}}\n\\Foo{{middle}}\n\\newenvironment{{zqbox}}{{BEGINMARK}}{{ENDMARK}}\n\\begin{{zqbox}}inside\\end{{zqbox}}\n\\iftrue YESBRANCH\\else NOBRANCH\\fi\n",
        repeat_uses(r"\xa", 1_000)
    );
    let out = strip_ws(&cli_ok(&input));
    assert!(
        out.contains("LEFTMARKmiddleRIGHTMARK"),
        "{}",
        &out[out.len().saturating_sub(160)..]
    );
    assert!(out.contains("BEGINMARKinsideENDMARK"));
    assert!(out.contains("YESBRANCH"));
    assert!(!out.contains("NOBRANCH"));
}

#[test]
fn at_letter_does_not_glue_control_symbols() {
    let out = expand_latex(
        r"\def\first#1{[#1]}\makeatletter \def\my@x{Y} \first\\@foo \first\{@bar \first\,@baz \makeatother",
    );
    assert!(out.contains(r"[\\]@foo"), "{out:?}");
    assert!(out.contains(r"[\{]@bar"), "{out:?}");
    assert!(out.contains(r"[\,]@baz"), "{out:?}");
}

#[test]
fn ifx_ignores_at_space_boundary() {
    let out = expand_latex(r"\def\a{\foo @x}\def\b{\foo@x}\ifx\a\b SAME\else DIFF\fi");
    assert!(out.contains("SAME"), "{out:?}");
    assert!(!out.contains("DIFF"), "{out:?}");
}

#[test]
fn unclosed_large_argument_respects_max_arg_tokens() {
    let input = format!(
        r"\def\a#1{{[#1]}} \a{{{} TAILMARKER",
        repeat_uses("x", 15_000)
    );
    let (out, warnings) = run_engine(Engine::new(), &input);
    assert!(has_runaway_warning(&warnings), "{warnings:?}");
    assert!(
        out.contains("TAILMARKER"),
        "trailing text should not be swallowed"
    );
    assert!(
        !out.contains("[x"),
        "unclosed over-limit argument should roll back instead of expanding: {:?}",
        &out[..out.len().min(64)]
    );
}

#[test]
fn repeated_distinct_bombs_stay_bounded() {
    let (defs, top) = doubling_bomb(12);
    let mut input = format!("{defs} ");
    for i in 0..100 {
        input.push_str(&format!(r"\{top}{{{i}}} "));
    }
    input.push_str(r"\def\endmark{AFTERBOMBS}\endmark");
    let (out, warnings) = run_engine(Engine::new().with_max_tokens(200), &input);
    assert!(has_token_warning(&warnings), "{warnings:?}");
    assert!(out.contains("AFTERBOMBS"), "{out:?}");
}

#[test]
fn passing_doc_token_through_recursion_does_not_multiply_token_limit() {
    let body = "a ".repeat(400);
    let input = format!(r"\def\b#1{{{body}\c #1}}\def\c{{\b}}\b x \def\endm{{DONE}}\endm");
    let (out, warnings) = run_engine(
        Engine::new().with_max_tokens(1_000).with_max_depth(50),
        &input,
    );
    assert!(has_token_warning(&warnings), "{warnings:?}");
    assert!(out.contains("DONE"), "{out:?}");
}

#[test]
fn bare_expandafter_recursion_hits_depth_limit_before_token_limit() {
    let input = r"\def\xb{AFTERMARK}\def\a{\expandafter\a}\a x \xb";
    let (out, warnings) = run_engine(
        Engine::new().with_max_depth(20).with_max_tokens(10_000),
        input,
    );
    assert!(has_depth_warning(&warnings), "{warnings:?}");
    assert!(!has_token_warning(&warnings), "{warnings:?}");
    assert!(out.contains("AFTERMARK"), "{out:?}");
}

#[test]
fn top_level_expandafter_over_token_limit_warns_once() {
    let input = r"\def\skip#1{SKIP}\def\bomb{123456789012}\expandafter\skip\bomb";
    let (out, warnings) = run_engine(Engine::new().with_max_tokens(5), input);
    let token_warns = warnings
        .iter()
        .filter(|w| matches!(w, EngineWarning::TokenLimitExceeded { .. }))
        .count();
    assert_eq!(token_warns, 1, "{warnings:?}");
    assert!(out.contains(r"\expandafter"), "{out:?}");
    assert!(out.contains("SKIP"), "{out:?}");
    assert!(!out.contains(r"\skip"), "{out:?}");
}

#[test]
fn exact_max_arg_tokens_mandatory_and_optional_succeed() {
    let body_10k = format!("{}R", "x".repeat(9_999));

    let mandatory = format!(r"\def\wrap#1{{#1}}\wrap{{{body_10k}}}TAIL");
    let (out, warnings) = run_engine(Engine::new(), &mandatory);
    assert!(warnings.is_empty(), "{warnings:?}");
    assert!(
        out.ends_with("RTAIL"),
        "tail: {:?}",
        &out[out.len().saturating_sub(32)..]
    );
    assert!(!out.contains("R}TAIL"));

    let optional = format!(r"\newcommand{{\opt}}[2][def]{{#1|#2}}\opt[{body_10k}]{{Y}}TAIL");
    let (out, warnings) = run_engine(Engine::new(), &optional);
    assert!(warnings.is_empty(), "{warnings:?}");
    assert!(
        out.ends_with("R|YTAIL"),
        "tail: {:?}",
        &out[out.len().saturating_sub(32)..]
    );
    assert!(!out.contains("R]"));
}

#[test]
fn over_limit_optional_and_pattern_braced_arguments_report_runaway() {
    let opt_over = format!(
        r"\newcommand{{\opt}}[2][def]{{[#1|#2]}}\opt[{}]{{Y}}TAIL",
        "x".repeat(10_005)
    );
    let (out, warnings) = run_engine(Engine::new(), &opt_over);
    assert!(has_runaway_warning(&warnings), "{warnings:?}");
    assert!(out.contains("TAIL"));

    let pat_exact = format!(
        r"\def\pat[#1]#2{{(#1|#2)}}\pat[ok]{{{}R}}TAIL",
        "x".repeat(9_999)
    );
    let (out, warnings) = run_engine(Engine::new(), &pat_exact);
    assert!(warnings.is_empty(), "{warnings:?}");
    assert!(
        out.ends_with("R)TAIL"),
        "tail: {:?}",
        &out[out.len().saturating_sub(32)..]
    );

    let pat_over_closed = format!(
        r"\def\pat[#1]#2{{(#1|#2)}}\pat[ok]{{{}}}TAIL",
        "x".repeat(12_000)
    );
    let (out, warnings) = run_engine(Engine::new(), &pat_over_closed);
    assert!(has_runaway_warning(&warnings), "{warnings:?}");
    assert!(out.contains("TAIL"));

    let pat_over_unclosed = format!(
        r"\def\pat[#1]#2{{(#1|#2)}}\pat[ok]{{{} TAILMARKER",
        "x".repeat(12_000)
    );
    let (out, warnings) = run_engine(Engine::new(), &pat_over_unclosed);
    assert!(has_runaway_warning(&warnings), "{warnings:?}");
    assert!(out.contains("TAILMARKER"));
}

#[test]
fn wrapper_macro_preserves_independent_doc_arg_budgets() {
    let defs = r"\def\atom{AB}\def\inner#1{#1}\def\outer{\inner}";

    let direct = format!(r"{defs} \inner{{\atom\atom\atom\atom\atom}}TAIL");
    let (out, warnings) = run_engine(Engine::new().with_max_tokens(8), &direct);
    assert!(warnings.is_empty(), "{warnings:?}");
    assert_eq!(strip_ws(&out), "ABABABABABTAIL");

    let wrapped = format!(r"{defs} \outer{{\atom\atom\atom\atom\atom}}TAIL");
    let (out, warnings) = run_engine(Engine::new().with_max_tokens(8), &wrapped);
    assert!(warnings.is_empty(), "{warnings:?}");
    assert_eq!(strip_ws(&out), "ABABABABABTAIL");
}

#[test]
fn delimited_argument_limit_counts_partial_match_tokens() {
    let over_normal = format!(r"\def\eat#1aaaa{{[#1]}}\eat {}aaaa", "x".repeat(12_000));
    let (_, warnings) = run_engine(Engine::new(), &over_normal);
    assert!(has_runaway_warning(&warnings), "{warnings:?}");

    let over_partial = format!(r"\def\eat#1aaaa{{[#1]}}\eat {}aaaa", "aaab".repeat(3_000));
    let (_, warnings) = run_engine(Engine::new(), &over_partial);
    assert!(has_runaway_warning(&warnings), "{warnings:?}");

    let exact_partial = format!(r"\def\eat#1aaaa{{[#1]}}\eat {}aaaa", "aaab".repeat(2_500));
    let (out, warnings) = run_engine(Engine::new(), &exact_partial);
    assert!(warnings.is_empty(), "{warnings:?}");
    assert!(out.starts_with("[aaab"), "{:?}", &out[..out.len().min(32)]);
    assert!(
        out.ends_with("aaab]"),
        "{:?}",
        &out[out.len().saturating_sub(32)..]
    );
}

#[test]
fn over_limit_definitions_do_not_register_truncated_macros() {
    let big_10001 = "x".repeat(10_001);
    for (cmd, src) in [
        ("def", format!(r"\def\big{{{big_10001}}}TAIL\big")),
        (
            "newcommand",
            format!(r"\newcommand{{\big}}{{{big_10001}}}TAIL\big"),
        ),
        ("edef", format!(r"\edef\big{{{big_10001}}}TAIL\big")),
    ] {
        let (out, warnings) = run_engine(Engine::new(), &src);
        assert!(has_runaway_warning(&warnings), "{cmd}: {warnings:?}");
        assert!(out.contains("TAIL"), "{cmd}");
        assert!(
            out.ends_with(r"TAIL\big"),
            "{cmd}: {:?}",
            &out[out.len().saturating_sub(32)..]
        );
    }

    let ok_10k = format!(r"\def\ok{{{}R}}TAIL\ok", "x".repeat(9_999));
    let (out, warnings) = run_engine(Engine::new(), &ok_10k);
    assert!(warnings.is_empty(), "{warnings:?}");
    assert!(out.starts_with("TAIL"), "{:?}", &out[..out.len().min(32)]);
    assert!(
        out.ends_with("R"),
        "{:?}",
        &out[out.len().saturating_sub(32)..]
    );
}

#[test]
fn ifstrequal_respects_max_arg_tokens_without_silent_truncation() {
    let exact = format!(
        r"\ifstrequal{{{}}}{{short}}{{YES}}{{NO}}TAIL",
        "x".repeat(10_000)
    );
    let (out, warnings) = run_engine(Engine::new(), &exact);
    assert!(warnings.is_empty(), "{warnings:?}");
    assert_eq!(out, "NOTAIL");

    let over = format!(
        r"\ifstrequal{{{}}}{{short}}{{YES}}{{NO}}TAIL",
        "x".repeat(10_001)
    );
    let (out, warnings) = run_engine(Engine::new(), &over);
    assert!(has_runaway_warning(&warnings), "{warnings:?}");
    assert!(
        out.starts_with(r"\ifstrequal{"),
        "{:?}",
        &out[..out.len().min(32)]
    );
    assert!(
        out.ends_with("}{short}{YES}{NO}TAIL"),
        "{:?}",
        &out[out.len().saturating_sub(48)..]
    );
}

#[test]
fn delimited_partial_match_at_limit_does_not_swallow_trailing_macro() {
    let at_10k = format!(
        r"\def\marker{{EXPANDED}}\def\eat#1aaaa{{[#1]}}\eat {}aaa\marker",
        "x".repeat(10_000)
    );
    let (out, warnings) = run_engine(Engine::new(), &at_10k);
    assert!(has_runaway_warning(&warnings), "{warnings:?}");
    assert!(
        out.contains("EXPANDED"),
        "{:?}",
        &out[out.len().saturating_sub(32)..]
    );
    assert!(!out.contains(r"\marker"));

    let before_limit = format!(
        r"\def\marker{{EXPANDED}}\def\eat#1aaaa{{[#1]}}\eat {}aaa\marker",
        "x".repeat(9_999)
    );
    let (out, warnings) = run_engine(Engine::new(), &before_limit);
    assert!(has_runaway_warning(&warnings), "{warnings:?}");
    assert!(
        out.contains("EXPANDED"),
        "{:?}",
        &out[out.len().saturating_sub(32)..]
    );
    assert!(!out.contains(r"\marker"));

    let long_delim = "a".repeat(12_000);
    let long_partial = "a".repeat(11_999);
    let at_10k_long = format!(
        r"\def\marker{{EXPANDED}}\def\eat#1{long_delim}{{[#1]}}\eat {}{long_partial}\marker",
        "x".repeat(10_000)
    );
    let (out, warnings) = run_engine(Engine::new(), &at_10k_long);
    assert!(has_runaway_warning(&warnings), "{warnings:?}");
    assert!(
        out.contains("EXPANDED"),
        "{:?}",
        &out[out.len().saturating_sub(32)..]
    );
    assert!(!out.contains(r"\marker"));
}

#[test]
fn over_limit_closed_arguments_do_not_execute_side_effects() {
    let payload = format!(r"{}\gdef\status{{NEW}}", "x".repeat(10_005));

    let single = format!(r"\def\status{{OLD}}\def\ignore#1{{}}\ignore{{{payload}}}TAIL:\status");
    let (out, warnings) = run_engine(Engine::new(), &single);
    assert!(has_runaway_warning(&warnings), "single: {warnings:?}");
    assert!(
        out.ends_with("TAIL:OLD"),
        "single: {:?}",
        &out[out.len().saturating_sub(32)..]
    );
    assert!(!out.contains("TAIL:NEW"));

    let multi = format!(
        r"\def\status{{OLD}}\def\ignoretwo#1#2{{}}\ignoretwo{{{payload}}}{{\gdef\status{{NEW}}}}TAIL:\status"
    );
    let (out, warnings) = run_engine(Engine::new(), &multi);
    assert!(has_runaway_warning(&warnings), "multi: {warnings:?}");
    assert!(
        out.ends_with("TAIL:OLD"),
        "multi: {:?}",
        &out[out.len().saturating_sub(32)..]
    );

    let optional = format!(
        r"\def\status{{OLD}}\newcommand{{\opt}}[2][def]{{}}\opt[{payload}]{{\gdef\status{{ARG2}}}}TAIL:\status"
    );
    let (out, warnings) = run_engine(Engine::new(), &optional);
    assert!(has_runaway_warning(&warnings), "optional: {warnings:?}");
    assert!(
        out.ends_with("TAIL:OLD"),
        "optional: {:?}",
        &out[out.len().saturating_sub(32)..]
    );

    let def_over = format!(r"\def\status{{OLD}}\def\big{{{payload}}}TAIL:\status\big");
    let (out, warnings) = run_engine(Engine::new(), &def_over);
    assert!(has_runaway_warning(&warnings), "def: {warnings:?}");
    assert!(
        out.ends_with(r"TAIL:OLD\big"),
        "def: {:?}",
        &out[out.len().saturating_sub(32)..]
    );

    let ifstr = format!(
        r"\def\status{{OLD}}\ifstrequal{{{payload}}}{{short}}{{\gdef\status{{YES}}}}{{\gdef\status{{NO}}}}TAIL:\status"
    );
    let (out, warnings) = run_engine(Engine::new(), &ifstr);
    assert!(has_runaway_warning(&warnings), "ifstrequal: {warnings:?}");
    assert!(
        out.ends_with("TAIL:OLD"),
        "ifstrequal: {:?}",
        &out[out.len().saturating_sub(32)..]
    );

    let delimited = format!(r"\def\status{{OLD}}\def\eat#1END{{}}\eat {payload}END TAIL:\status");
    let (out, warnings) = run_engine(Engine::new(), &delimited);
    assert!(has_runaway_warning(&warnings), "delimited: {warnings:?}");
    assert!(
        out.ends_with("TAIL:OLD"),
        "delimited: {:?}",
        &out[out.len().saturating_sub(32)..]
    );
}

#[test]
fn long_repeating_delimiter_stays_linear_and_respects_makeatletter() {
    let delim = "a".repeat(8_000);
    let arg = format!("{}b", "a".repeat(7_999));
    let ok = format!(r"\def\eat#1{delim}{{[#1]}}\eat {arg}{delim}");
    let (out, warnings) = run_engine(Engine::new(), &ok);
    assert!(warnings.is_empty(), "{warnings:?}");
    assert!(
        out.ends_with("ab]"),
        "{:?}",
        &out[out.len().saturating_sub(32)..]
    );

    let runaway = format!(r"\def\eat#1{delim}{{[#1]}}\eat {arg}{arg}");
    let (_, warnings) = run_engine(Engine::new(), &runaway);
    assert!(has_runaway_warning(&warnings), "{warnings:?}");

    let at_letter = r"\makeatletter\def\eat#1\foo@bar{[#1]}\eat hello\foo@bar\makeatother";
    let (out, warnings) = run_engine(Engine::new(), at_letter);
    assert!(warnings.is_empty(), "{warnings:?}");
    assert_eq!(out, "[hello]");
}

#[test]
fn over_limit_pattern_signatures_isolate_all_remaining_arguments() {
    let payload = format!(r"{}\gdef\status{{NEW}}", "x".repeat(10_005));

    let delim_then_braced = format!(
        r"\def\status{{OLD}}\def\eat#1;#2{{}}\eat {payload};{{\gdef\status{{NEW}}}}TAIL:\status"
    );
    let (out, warnings) = run_engine(Engine::new(), &delim_then_braced);
    assert!(
        has_runaway_warning(&warnings),
        "delim_then_braced: {warnings:?}"
    );
    assert!(
        out.ends_with("TAIL:OLD"),
        "delim_then_braced: {:?}",
        &out[out.len().saturating_sub(32)..]
    );
    assert!(!out.contains("TAIL:NEW"));

    let braced_then_delim = format!(
        r"\def\status{{OLD}}\def\eat#1#2;{{}}\eat{{{payload}}}\gdef\status{{NEW}};TAIL:\status"
    );
    let (out, warnings) = run_engine(Engine::new(), &braced_then_delim);
    assert!(
        has_runaway_warning(&warnings),
        "braced_then_delim: {warnings:?}"
    );
    assert!(
        out.ends_with("TAIL:OLD"),
        "braced_then_delim: {:?}",
        &out[out.len().saturating_sub(32)..]
    );
    assert!(!out.contains("TAIL:NEW"));

    let multi_delim = format!(
        r"\def\status{{OLD}}\def\eat#1=#2;#3{{}}\eat {payload}=\gdef\status{{A}};{{\gdef\status{{B}}}}TAIL:\status"
    );
    let (out, warnings) = run_engine(Engine::new(), &multi_delim);
    assert!(has_runaway_warning(&warnings), "multi_delim: {warnings:?}");
    assert!(
        out.ends_with("TAIL:OLD"),
        "multi_delim: {:?}",
        &out[out.len().saturating_sub(32)..]
    );
    assert!(!out.contains("TAIL:A") && !out.contains("TAIL:B"));
}

#[test]
fn expandafter_and_max_depth_preserve_runaway_argument_isolation() {
    let payload = format!(r"{}\gdef\status{{NEW}}", "x".repeat(10_005));

    let expandafter_drop = format!(
        r"\def\status{{OLD}}\def\drop#1{{}}\def\ignore#1{{}}\expandafter\drop\ignore{{{payload}}}TAIL:\status"
    );
    let (out, warnings) = run_engine(Engine::new(), &expandafter_drop);
    assert!(
        has_runaway_warning(&warnings),
        "expandafter_drop: {warnings:?}"
    );
    assert!(
        out.ends_with("TAIL:OLD"),
        "expandafter_drop: {:?}",
        &out[out.len().saturating_sub(32)..]
    );
    assert!(!out.contains("TAIL:NEW"));

    let expandafter_chain = format!(
        r"\def\status{{OLD}}\def\drop#1{{}}\def\ignore#1{{}}\expandafter\expandafter\expandafter\drop\ignore{{{payload}}}TAIL:\status"
    );
    let (out, warnings) = run_engine(Engine::new(), &expandafter_chain);
    assert!(
        has_runaway_warning(&warnings),
        "expandafter_chain: {warnings:?}"
    );
    assert!(
        out.ends_with("TAIL:OLD"),
        "expandafter_chain: {:?}",
        &out[out.len().saturating_sub(32)..]
    );
    assert!(!out.contains("TAIL:NEW"));

    let expandafter_keep = format!(
        r"\def\status{{OLD}}\def\keep#1{{<#1>}}\def\ignore#1{{}}\expandafter\keep\ignore{{{payload}}}TAIL:\status"
    );
    let (out, warnings) = run_engine(Engine::new(), &expandafter_keep);
    assert!(
        has_runaway_warning(&warnings),
        "expandafter_keep: {warnings:?}"
    );
    assert!(out.contains(r"<\ignore>"), "{warnings:?}");
    assert!(
        out.ends_with("TAIL:OLD"),
        "expandafter_keep: {:?}",
        &out[out.len().saturating_sub(32)..]
    );
    assert!(!out.contains("TAIL:NEW"));

    let depth_one_wrapper = format!(
        r"\def\status{{OLD}}\def\ignore#1{{}}\def\outer{{\ignore}}\outer{{{payload}}}TAIL:\status"
    );
    let (out, warnings) = run_engine(Engine::new().with_max_depth(1), &depth_one_wrapper);
    assert!(has_runaway_warning(&warnings), "depth_one: {warnings:?}");
    assert!(!has_depth_warning(&warnings), "depth_one: {warnings:?}");
    assert!(
        out.ends_with("TAIL:OLD"),
        "depth_one: {:?}",
        &out[out.len().saturating_sub(32)..]
    );
    assert!(!out.contains("TAIL:NEW"));
}

#[test]
fn failed_inner_environment_does_not_close_same_named_outer_environment() {
    let over = "x".repeat(10_005);

    let nested = format!(
        r"\def\boxenv#1{{[B:#1]}}\def\endboxenv{{[E]}}\begin{{boxenv}}{{outer}}\begin{{boxenv}}{{{over}}}\def\innerlocal{{IN}}\end{{boxenv}}\def\outerlocal{{LOCAL}}\end{{boxenv}} AFTER:\outerlocal|\innerlocal"
    );
    let (out, warnings) = run_engine(Engine::new(), &nested);
    assert!(has_runaway_warning(&warnings), "nested: {warnings:?}");
    assert!(out.contains("[B:outer]"), "{warnings:?}");
    assert_eq!(count(&out, "[E]"), 1, "outer endboxenv should run once");
    assert!(out.contains(r"\begin{boxenv}"));
    assert!(out.contains(r"\end{boxenv}"));
    assert!(
        out.ends_with(r"AFTER:\outerlocal|\innerlocal"),
        "tail: {:?}",
        &out[out.len().saturating_sub(48)..]
    );
    assert!(!out.contains("LOCAL") && !out.contains("IN"));

    let single = format!(
        r"\def\boxenv#1{{[B:#1]}}\def\endboxenv{{[E]}}\begin{{boxenv}}{{{over}}}\def\envlocal{{LOCAL}}\end{{boxenv}} AFTER:\envlocal"
    );
    let (out, warnings) = run_engine(Engine::new(), &single);
    assert!(has_runaway_warning(&warnings), "single: {warnings:?}");
    assert!(out.contains(r"\begin{boxenv}"));
    assert!(out.contains(r"\end{boxenv}"));
    assert!(!out.contains("[B:"));
    assert!(!out.contains("[E]"));
    assert!(
        out.ends_with(r"AFTER:\envlocal"),
        "tail: {:?}",
        &out[out.len().saturating_sub(48)..]
    );
    assert!(!out.contains("LOCAL"));
}

#[test]
fn repeated_missing_delimiters_stay_bounded() {
    let filler = "x ".repeat(1_000);
    let mut input = String::from(r"\def\eat#1;{}");
    for _ in 0..32 {
        input.push_str(r"\eat a ");
        input.push_str(&filler);
    }
    input.push_str("TAILMARKER");
    let (out, warnings) = run_engine(Engine::new(), &input);
    assert!(has_runaway_warning(&warnings), "{warnings:?}");
    assert!(out.contains("TAILMARKER"));

    let long_payload = format!(r"{}\gdef\status{{NEW}}", "x".repeat(15_000));
    let long_braced =
        format!(r"\def\status{{OLD}}\def\ignore#1{{}}\ignore{{{long_payload}}}TAIL:\status");
    let (out, warnings) = run_engine(Engine::new(), &long_braced);
    assert!(has_runaway_warning(&warnings), "long_braced: {warnings:?}");
    assert!(out.ends_with("TAIL:OLD"));
    assert!(!out.contains("TAIL:NEW"));

    let long_delim =
        format!(r"\def\status{{OLD}}\def\eat#1END{{}}\eat {long_payload}END TAIL:\status");
    let (out, warnings) = run_engine(Engine::new(), &long_delim);
    assert!(has_runaway_warning(&warnings), "long_delim: {warnings:?}");
    assert!(out.ends_with("TAIL:OLD"));
    assert!(!out.contains("TAIL:NEW"));
}

#[test]
fn token_limit_rollback_restores_macro_definitions_and_edef_semantics() {
    let gdef_rollback =
        r"\def\foo{OLD}\def\big{aaaaaaaaaaaaaaa}\def\boom{\gdef\foo{NEW}\big}\boom \boom TAIL:\foo";
    let (out, warnings) = run_engine(Engine::new().with_max_tokens(14), gdef_rollback);
    assert!(has_token_warning(&warnings), "gdef: {warnings:?}");
    assert!(out.contains(r"\boom"), "{out:?}");
    assert!(out.ends_with("TAIL:OLD"), "{out:?}");
    assert!(!out.contains("TAIL:NEW"), "{out:?}");

    let scoped_rollback =
        r"{\def\keep{OUT}\def\big{aaaaaaaaaaaaaaa}\def\boom{{\def\keep{IN}\big}}\boom \keep}";
    let (out, warnings) = run_engine(Engine::new().with_max_tokens(14), scoped_rollback);
    assert!(has_token_warning(&warnings), "scoped: {warnings:?}");
    assert!(out.contains("OUT"), "{out:?}");
    assert!(!out.contains("IN"), "{out:?}");

    let edef_prior =
        r"\def\val{OLD}\def\x{PREV}\def\big{aaaaaaaaaaaaaaa}\edef\x{\val\big}\def\val{NEW}TAIL:\x";
    let (out, warnings) = run_engine(Engine::new().with_max_tokens(14), edef_prior);
    assert!(has_token_warning(&warnings), "edef_prior: {warnings:?}");
    assert!(out.contains(r"\edef"), "{out:?}");
    assert!(out.ends_with("TAIL:PREV"), "{out:?}");
    assert!(!out.contains("NEW"), "{out:?}");

    let global_edef_fresh =
        r"\def\val{OLD}\def\big{aaaaaaaaaaaaaaa}\global\edef\x{\val\big}\def\val{NEW}TAIL:\x";
    let (out, warnings) = run_engine(Engine::new().with_max_tokens(14), global_edef_fresh);
    assert!(
        has_token_warning(&warnings),
        "global_edef_fresh: {warnings:?}"
    );
    assert!(strip_ws(&out).contains(r"\global\edef"), "{out:?}");
    assert!(out.ends_with(r"TAIL:\x"), "{out:?}");
    assert!(!out.contains("NEW"), "{out:?}");
}

#[test]
fn very_large_closed_over_limit_arguments_stay_isolated() {
    let payload_25k = format!(r"{}\global\def\status{{NEW}}", "x".repeat(25_000));

    let empty_macro =
        format!(r"\def\status{{OLD}}\def\ignore#1{{}}\ignore{{{payload_25k}}}TAIL:\status");
    let (out, warnings) = run_engine(Engine::new(), &empty_macro);
    assert!(has_runaway_warning(&warnings), "empty_macro: {warnings:?}");
    assert!(
        out.ends_with("TAIL:OLD"),
        "empty_macro: {:?}",
        &out[out.len().saturating_sub(32)..]
    );
    assert!(!out.contains("TAIL:NEW"));

    let delimited =
        format!(r"\def\status{{OLD}}\def\eat#1END{{}}\eat {payload_25k}END TAIL:\status");
    let (out, warnings) = run_engine(Engine::new(), &delimited);
    assert!(has_runaway_warning(&warnings), "delimited: {warnings:?}");
    assert!(
        out.ends_with("TAIL:OLD"),
        "delimited: {:?}",
        &out[out.len().saturating_sub(32)..]
    );
    assert!(!out.contains("TAIL:NEW"));

    let expandafter_25k = format!(
        r"\def\status{{OLD}}\def\drop#1{{}}\def\ignore#1{{}}\expandafter\drop\ignore{{{payload_25k}}}TAIL:\status"
    );
    let (out, warnings) = run_engine(Engine::new(), &expandafter_25k);
    assert!(
        has_runaway_warning(&warnings),
        "expandafter_25k: {warnings:?}"
    );
    assert!(
        out.ends_with("TAIL:OLD"),
        "expandafter_25k: {:?}",
        &out[out.len().saturating_sub(32)..]
    );
    assert!(!out.contains("TAIL:NEW"));

    let mut unclosed_input = String::from(r"\def\ignore#1{}");
    for _ in 0..32 {
        unclosed_input.push_str(r"\ignore{");
        unclosed_input.push_str(&"x ".repeat(1_000));
        unclosed_input.push_str("{ok}");
    }
    unclosed_input.push_str(&"x ".repeat(6_000));
    unclosed_input.push_str("TAILMARKER");
    let (out, warnings) = run_engine(Engine::new(), &unclosed_input);
    assert!(has_runaway_warning(&warnings), "unclosed: {warnings:?}");
    assert!(out.contains("TAILMARKER"));
}

#[test]
fn token_limit_replay_does_not_execute_discarded_args_or_refused_env_end() {
    let direct = r"\def\status{OLD}\def\discard#1{123456789012345}\discard{\global\def\status{NEW}}TAIL:\status";
    let (out, warnings) = run_engine(Engine::new().with_max_tokens(14), direct);
    assert!(has_token_warning(&warnings), "direct: {warnings:?}");
    assert!(out.ends_with("TAIL:OLD"), "direct: {out:?}");
    assert!(!out.contains("TAIL:NEW"), "direct: {out:?}");

    let wrapped = r"\def\status{OLD}\def\discard#1{123456789012345}\def\outer{\discard}\outer{\global\def\status{NEW}} \outer{\global\def\status{NEW}} TAIL:\status";
    let (out, warnings) = run_engine(Engine::new().with_max_tokens(14), wrapped);
    assert!(has_token_warning(&warnings), "wrapped: {warnings:?}");
    assert!(out.ends_with("TAIL:OLD"), "wrapped: {out:?}");
    assert!(!out.contains("TAIL:NEW"), "wrapped: {out:?}");

    let expandafter_discard = r"\def\status{OLD}\def\drop#1{}\def\discard#1{123456789012345}\expandafter\drop\discard{\global\def\status{NEW}}TAIL:\status";
    let (out, warnings) = run_engine(Engine::new().with_max_tokens(14), expandafter_discard);
    assert!(
        has_token_warning(&warnings),
        "expandafter_discard: {warnings:?}"
    );
    assert!(out.ends_with("TAIL:OLD"), "expandafter_discard: {out:?}");
    assert!(!out.contains("TAIL:NEW"), "expandafter_discard: {out:?}");

    let env_with_arg = r"\def\status{OLD}\newenvironment{bigenv}[1]{123456789012345}{\global\def\status{END}}\begin{bigenv}{\global\def\status{ARG}}body\end{bigenv}TAIL:\status";
    let (out, warnings) = run_engine(Engine::new().with_max_tokens(14), env_with_arg);
    assert!(has_token_warning(&warnings), "env_with_arg: {warnings:?}");
    assert!(out.contains(r"\begin{bigenv}"), "{out:?}");
    assert!(out.contains(r"\end{bigenv}"), "{out:?}");
    assert!(out.ends_with("TAIL:OLD"), "env_with_arg: {out:?}");
    assert!(
        !out.contains("TAIL:ARG") && !out.contains("TAIL:END"),
        "env_with_arg: {out:?}"
    );

    let env_zero_arg = r"\def\status{OLD}\def\big{123456789012345}\newenvironment{bigenv}{\big}{\global\def\status{END}}\begin{bigenv}body\end{bigenv}TAIL:\status";
    let (out, warnings) = run_engine(Engine::new().with_max_tokens(14), env_zero_arg);
    assert!(has_token_warning(&warnings), "env_zero_arg: {warnings:?}");
    assert!(out.contains(r"\begin{bigenv}"), "{out:?}");
    assert!(out.contains(r"\end{bigenv}"), "{out:?}");
    assert!(out.ends_with("TAIL:OLD"), "env_zero_arg: {out:?}");
    assert!(!out.contains("TAIL:END"), "env_zero_arg: {out:?}");

    let nested_env = r"\def\status{OLD}\def\boxenv#1{[B:#1]}\def\endboxenv{[E]}\newenvironment{bigenv}[1]{123456789012345}{\global\def\status{END}}\begin{boxenv}{outer}\begin{bigenv}{\global\def\status{ARG}}\def\innerlocal{IN}\end{bigenv}\def\outerlocal{LOCAL}\end{boxenv} AFTER:\status|\outerlocal|\innerlocal";
    let (out, warnings) = run_engine(Engine::new().with_max_tokens(14), nested_env);
    assert!(has_token_warning(&warnings), "nested_env: {warnings:?}");
    assert!(out.contains("[B:outer]"), "{out:?}");
    assert_eq!(count(&out, "[E]"), 1, "{out:?}");
    assert!(out.contains(r"\begin{bigenv}"), "{out:?}");
    assert!(out.contains(r"\end{bigenv}"), "{out:?}");
    assert!(
        out.ends_with(r"AFTER:OLD|\outerlocal|\innerlocal"),
        "nested_env: {out:?}"
    );
    assert!(!out.contains("LOCAL") && !out.contains("IN"));
}

#[test]
fn over_limit_definition_headers_isolate_optional_and_body_groups() {
    let x_over = "x".repeat(10_005);
    let digit_over = "1".repeat(10_005);

    let newcmd_x = format!(
        r"\def\status{{OLD}}\newcommand{{\foo}}[{x_over}]{{\global\def\status{{NEW}}}}TAIL:\status"
    );
    let (out, warnings) = run_engine(Engine::new(), &newcmd_x);
    assert!(has_runaway_warning(&warnings), "newcmd_x: {warnings:?}");
    assert!(
        out.ends_with("TAIL:OLD"),
        "newcmd_x: {:?}",
        &out[out.len().saturating_sub(32)..]
    );
    assert!(!out.contains("TAIL:NEW"));

    let newcmd_digits = format!(
        r"\def\status{{OLD}}\newcommand{{\foo}}[{digit_over}]{{\global\def\status{{NEW}}}}TAIL:\status"
    );
    let (out, warnings) = run_engine(Engine::new(), &newcmd_digits);
    assert!(
        has_runaway_warning(&warnings),
        "newcmd_digits: {warnings:?}"
    );
    assert!(
        out.ends_with("TAIL:OLD"),
        "newcmd_digits: {:?}",
        &out[out.len().saturating_sub(32)..]
    );
    assert!(!out.contains("TAIL:NEW"));

    let newcmd_with_default = format!(
        r"\def\status{{OLD}}\newcommand{{\foo}}[{x_over}][\global\def\status{{DEF}}]{{\global\def\status{{BODY}}}}TAIL:\status"
    );
    let (out, warnings) = run_engine(Engine::new(), &newcmd_with_default);
    assert!(
        has_runaway_warning(&warnings),
        "newcmd_with_default: {warnings:?}"
    );
    assert!(
        out.ends_with("TAIL:OLD"),
        "newcmd_with_default: {:?}",
        &out[out.len().saturating_sub(32)..]
    );
    assert!(!out.contains("TAIL:DEF") && !out.contains("TAIL:BODY"));

    let newenv_count = format!(
        r"\def\status{{OLD}}\newenvironment{{myenv}}[{x_over}][\global\def\status{{D}}]{{\global\def\status{{B}}}}{{\global\def\status{{E}}}}TAIL:\status"
    );
    let (out, warnings) = run_engine(Engine::new(), &newenv_count);
    assert!(has_runaway_warning(&warnings), "newenv_count: {warnings:?}");
    assert!(
        out.ends_with("TAIL:OLD"),
        "newenv_count: {:?}",
        &out[out.len().saturating_sub(32)..]
    );

    let newenv_name = format!(
        r"\def\status{{OLD}}\newenvironment{{{x_over}}}[1][d]{{\global\def\status{{B}}}}{{\global\def\status{{E}}}}TAIL:\status"
    );
    let (out, warnings) = run_engine(Engine::new(), &newenv_name);
    assert!(has_runaway_warning(&warnings), "newenv_name: {warnings:?}");
    assert!(
        out.ends_with("TAIL:OLD"),
        "newenv_name: {:?}",
        &out[out.len().saturating_sub(32)..]
    );
}

#[test]
fn repeated_at_letter_and_rotating_missing_delimiters_stay_linear_and_isolate() {
    use std::fmt::Write;

    let mut src = String::from(
        r"\def\status{OLD}\def\eatX#1X{OKX}\def\eat#1;{OKS}\def\eatABCD#1ABCD{OKBOUND}\def\wrapABCD{\eatABCD z AB}\makeatletter\def\eat@item#1;{OKI}\def\eat@at#1\stop@here{OKAT}",
    );
    let mut tags = Vec::with_capacity(44);
    for i in 0..44usize {
        let a = (b'A' + (i / 26) as u8) as char;
        let b = (b'A' + (i % 26) as u8) as char;
        let tag = format!("{a}{b}");
        // Multi-token delimiters whose individual 1-grams all appear in the filler below.
        let _ = write!(src, r"\def\eat{tag}#1x{tag}!{{}}");
        tags.push(tag);
    }
    let alpha_chunk = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ!";
    let spacer = alpha_chunk.repeat(190);
    for _ in 0..8 {
        src.push_str(r"\eat@item ");
        src.push_str(&spacer);
    }
    for tag in &tags {
        let _ = write!(src, r"\eat{tag} ");
        src.push_str(&spacer);
    }
    src.push_str(r"\eatX ");
    for _ in 0..25_000 {
        src.push('x');
    }
    src.push_str(r"\global\def\status{NEW}X");
    src.push_str(r"{\eat x ;KEEP}\eat@at y \stop@here \wrapABCD CD TAIL:\status");

    let (out, warnings) = run_engine(Engine::new(), &src);
    assert!(
        has_runaway_warning(&warnings),
        "missing warnings: {warnings:?}"
    );
    let compact = strip_ws(&out);
    assert!(
        compact.contains("OKSKEEP"),
        "expected depth-1 braced `;` to match inside group, tail={:?}",
        &compact[compact.len().saturating_sub(64)..]
    );
    assert!(
        compact.contains("OKAT"),
        "expected @-glued delimiter to match after filter build, tail={:?}",
        &compact[compact.len().saturating_sub(64)..]
    );
    assert!(
        compact.contains("OKBOUND"),
        "expected cross-frame delimiter spanning upper/lower frames to match, tail={:?}",
        &compact[compact.len().saturating_sub(64)..]
    );
    assert!(
        out.ends_with("TAIL:OLD"),
        "expected over-limit closed delimited arg to stay isolated, tail={:?}",
        &out[out.len().saturating_sub(64)..]
    );
}

#[test]
fn at_letter_toggle_split_invalidates_delim_cache_and_filter() {
    use std::fmt::Write;

    // 1) Memoized `delim_eof_misses` path (< DELIM_INDEX_BUILD_MISSES):
    // `@bar` is hidden inside `\foo@bar` during the first miss under `\makeatletter`,
    // then `\foo` is consumed under `\makeatother` before switching back to `\makeatletter`.
    let mut cache_case =
        String::from(r"\def\eat#1@bar{OK}\def\foo{\makeatletter\eat}\makeatletter\eat ");
    for _ in 0..10_005 {
        cache_case.push('x');
    }
    cache_case.push_str(r"\makeatother\foo@bar!");

    let res_cache = expand_latex_with_warnings(&cache_case, false);
    assert_eq!(
        res_cache.warnings.len(),
        1,
        "only the initial intentional miss should warn: {:?}",
        res_cache.warnings
    );
    assert!(
        res_cache.output.ends_with("OK!"),
        "delim_eof_misses must invalidate split `@bar`, tail={:?}",
        &res_cache.output[res_cache.output.len().saturating_sub(32)..]
    );

    // 2) `StackDelimFilter` path (`>= DELIM_INDEX_BUILD_MISSES` misses on other delimiters
    // so `@bar` is NOT in `delim_eof_misses`): `\foo` + `@bar` are glued when the filter builds,
    // then popping `\foo` under `\makeatother` must invalidate the `at_letter == true` filter.
    let mut filter_case =
        String::from(r"\def\eat#1@bar{OK}\def\foo{\makeatletter\eat}\makeatletter");
    let spacer = "x".repeat(10_005);
    for i in 0..4usize {
        let ch = (b'A' + i as u8) as char;
        let _ = write!(filter_case, r"\def\miss{ch}#1;{ch}{{}}\miss{ch} {spacer}");
    }
    filter_case.push_str(r"\makeatother\foo@bar!");

    let res_filter = expand_latex_with_warnings(&filter_case, false);
    assert_eq!(
        res_filter.warnings.len(),
        4,
        "split `@bar` should match after filter invalidation: {:?}",
        res_filter.warnings
    );
    assert!(
        res_filter.output.ends_with("OK!"),
        "StackDelimFilter must invalidate split `@bar`, tail={:?}",
        &res_filter.output[res_filter.output.len().saturating_sub(32)..]
    );
}

#[test]
fn short_frames_and_cross_frame_long_delimiters_work_through_expand_latex() {
    use std::fmt::Write;

    // Short frames (< DELIM_INDEX_MIN_LEN each) created via `tokenize_marked` BOUNDARYs
    // at `\noop @`, plus a 300-token (> 256) cross-frame delimiter match and miss.
    let delim300 = "pq".repeat(150);
    let delim300_half = "pq".repeat(75);
    let delim300_miss = "rs".repeat(150);
    let mut src = format!(
        r"\def\noop{{}}\def\status{{OLD}}\def\eatX#1X{{OKX}}\def\missLong#1{delim300_miss}{{MISSLONG}}\def\eatLong#1{delim300}{{OKLONG}}\def\wrapLong{{\eatLong z {delim300_half}}}"
    );
    let mut tags = Vec::with_capacity(20);
    for i in 0..20usize {
        let a = (b'A' + (i / 26) as u8) as char;
        let b = (b'A' + (i % 26) as u8) as char;
        let tag = format!("{a}{b}");
        let _ = write!(src, r"\def\eat{tag}#1x{tag}!{{}}");
        tags.push(tag);
    }

    // Build a >10,000-token spacer composed solely of ~56-token frames.
    let short_chunk = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ!\n";
    let mut short_spacer = String::with_capacity(190 * (short_chunk.len() + 7));
    for _ in 0..190 {
        short_spacer.push_str(short_chunk);
        short_spacer.push_str(r"\noop @");
    }

    for tag in &tags {
        let _ = write!(src, r"\eat{tag} ");
        src.push_str(&short_spacer);
    }
    src.push_str(r"\missLong ");
    src.push_str(&short_spacer);
    src.push_str(r"\eatX ");
    for _ in 0..25_000 {
        src.push('x');
    }
    src.push_str(r"\global\def\status{NEW}X");
    let _ = write!(src, r"\wrapLong {delim300_half} TAIL:\status");

    let res = expand_latex_with_warnings(&src, false);
    assert!(
        has_runaway_warning(&res.warnings),
        "expected RunawayArgument warnings: {:?}",
        res.warnings
    );
    assert!(
        res.output.contains("OKLONG"),
        "expected >256-token cross-frame delimiter to match, tail={:?}",
        &res.output[res.output.len().saturating_sub(64)..]
    );
    assert!(
        res.output.trim_end().ends_with("TAIL:OLD"),
        "expected closed over-limit arg isolation after short frames, tail={:?}",
        &res.output[res.output.len().saturating_sub(64)..]
    );

    // Also exercise normal `latex_to_typst` conversion with short BOUNDARY frames and a >256-token cross-frame delimiter.
    let l2t_src = format!(
        r"\def\noop{{}}\def\eatLong#1{delim300}{{OKL2T}}\def\wrapLong{{\eatLong z {delim300_half}}}{}\wrapLong {delim300_half}",
        (0..20)
            .map(|_| format!("{short_chunk}\\noop @"))
            .collect::<String>()
    );
    let typst_out = tylax::latex_to_typst(&l2t_src);
    assert!(
        strip_ws(&typst_out).contains("OKL2T"),
        "normal latex_to_typst entry failed cross-frame long delimiter: {:?}",
        &typst_out[typst_out.len().saturating_sub(64)..]
    );
}

#[test]
fn adversarial_long_delimiter_and_short_frame_unclosed_braces_stay_bounded() {
    use std::fmt::Write;

    // Part A: 600-token (> 512 Bloom max scale) missing delimiters whose every <= 599-token
    // fragment appears separately in the document, followed by a valid 600-token match
    // and an over-limit 25k closed argument isolation check.
    let half_a = "pq".repeat(256); // 512 tokens
    let half_b = "uv".repeat(43); // 86 tokens
    let valid_delim = format!("{half_a}ZZ{half_b}"); // 600 tokens
    let mut part_a =
        format!(r"\def\status{{OLD}}\def\eatX#1X{{OKX}}\def\eatValid#1{valid_delim}{{OKVALID}}");
    let mut delims = Vec::with_capacity(20);
    for i in 0..20usize {
        let a = (b'A' + (i / 26) as u8) as char;
        let b = (b'A' + (i % 26) as u8) as char;
        let d = format!("{half_a}{a}{b}{half_b}"); // 600 tokens
        let _ = write!(part_a, r"\def\eatFrag{a}{b}#1{d}{{}}");
        delims.push((format!("{a}{b}"), d));
    }
    let spacer = "x".repeat(10_005);
    for (tag, _) in &delims {
        let _ = write!(part_a, r"\eatFrag{tag} {spacer}");
    }
    // Emit both 599-token prefix and 599-token suffix of every missing delimiter at depth 0
    // so every <=512-token n-gram is present while the full 600-token delimiter stays absent.
    for (_, d) in &delims {
        part_a.push_str(&d[..d.len() - 1]);
        part_a.push('!');
        part_a.push_str(&d[1..]);
        part_a.push('!');
    }
    let _ = write!(
        part_a,
        r"\eatValid ok {valid_delim}\eatX {}\global\def\status{{NEW}}X TAIL:\status",
        "x".repeat(25_000)
    );

    let res_a = expand_latex_with_warnings(&part_a, false);
    assert!(has_runaway_warning(&res_a.warnings), "{:?}", res_a.warnings);
    assert!(
        res_a.output.contains("OKVALID"),
        "valid 600-token delimiter should still match after misses: tail={:?}",
        &res_a.output[res_a.output.len().saturating_sub(64)..]
    );
    assert!(
        res_a.output.trim_end().ends_with("TAIL:OLD"),
        "over-limit closed arg should still isolate after budget refill: tail={:?}",
        &res_a.output[res_a.output.len().saturating_sub(64)..]
    );

    // Part B: repeated unclosed `{` calls across thousands of short BOUNDARY frames,
    // followed by a closed 25k braced arg and an `\edef` collecting frame check.
    let mut part_b = String::from(r"\def\noop{}\def\status{OLD}\def\ignore#1{}");
    let short_chunk = format!("{}\\noop @", "x".repeat(50));
    let long_unclosed_block = short_chunk.repeat(200);
    for _ in 0..24 {
        part_b.push_str(r"\ignore{");
        part_b.push_str(&long_unclosed_block);
    }
    let _ = write!(
        part_b,
        r"\edef\check{{\ignore{{inner}}KEEP}}\ignore{{{}\global\def\status{{NEW}}}}\check TAIL:\status",
        "x".repeat(25_000)
    );
    let res_b = expand_latex_with_warnings(&part_b, false);
    assert!(has_runaway_warning(&res_b.warnings), "{:?}", res_b.warnings);
    assert!(
        strip_ws(&res_b.output).contains("KEEPTAIL:OLD"),
        "short-frame unclosed braces must preserve isolation and collector recovery: tail={:?}",
        &res_b.output[res_b.output.len().saturating_sub(64)..]
    );
}

#[test]
fn large_closed_delimited_and_optional_arguments_stay_isolated_after_misses() {
    use std::fmt::Write;

    let half_a = "pq".repeat(256);
    let half_b = "uv".repeat(43);
    let mut src = String::from(
        r"\def\statusA{OLD}\def\statusB{OLD}\def\statusC{OLD}\def\eatX#1X{OKX}\newcommand{\optTwo}[2][DEF]{#2}\newcommand{\optOne}[1][DEF]{#1}",
    );

    let mut delims = Vec::with_capacity(32);
    for i in 0..32usize {
        let a = (b'A' + (i / 26) as u8) as char;
        let b = (b'A' + (i % 26) as u8) as char;
        let d = format!("{half_a}{a}{b}{half_b}");
        let _ = write!(src, r"\def\eatFrag{a}{b}#1{d}{{}}");
        delims.push((format!("{a}{b}"), d));
    }
    let spacer = "x".repeat(10_005);
    for (tag, _) in &delims {
        let _ = write!(src, r"\eatFrag{tag} {spacer}");
    }
    for (_, d) in &delims {
        src.push_str(&d[..d.len() - 1]);
        src.push('!');
        src.push_str(&d[1..]);
        src.push('!');
    }

    // 1) Closed 100,000-token delimited argument after heavy prior misses.
    let _ = write!(
        src,
        r"\eatX {}\global\def\statusA{{NEW}}X",
        "x".repeat(100_000)
    );
    // 2) Closed 300,000-token optional `[...]` argument (depth == 0 at limit).
    let _ = write!(
        src,
        r"\optTwo[{}\global\def\statusB{{NEW}}]{{BODYKEEP}}",
        "x".repeat(300_000)
    );
    // 3) Closed 300,000-token optional `[...]` argument with open `{` across limit (depth > 0).
    let _ = write!(
        src,
        r"\optOne[{{{}\global\def\statusC{{NEW}}}}]",
        "x".repeat(300_000)
    );
    src.push_str(r" TAIL:\statusA|\statusB|\statusC");

    let res = expand_latex_with_warnings(&src, false);
    assert!(has_runaway_warning(&res.warnings), "{:?}", res.warnings);
    assert!(
        strip_ws(&res.output).ends_with("TAIL:OLD|OLD|OLD"),
        "closed 100k delimited and 300k optional args must remain isolated after prior misses, tail={:?}",
        &res.output[res.output.len().saturating_sub(96)..]
    );
    assert!(
        res.output.contains("BODYKEEP"),
        "following mandatory arg of isolated optional call should still be preserved"
    );
}

#[test]
fn repeated_long_delimiter_calls_over_cached_len_preserve_semantics() {
    let delim20k = format!("{}Z", "ab".repeat(10_000));
    let braced20k = format!("{{{}}}", "cd".repeat(10_000));
    let mut src = format!(
        r"\def\status{{OLD}}\def\eat#1{delim20k}{{}}\let\eatalias=\eat\def\wrap{{\eat p}}\def\eatbr#1{braced20k}{{}}"
    );
    let spacer = "x".repeat(10_005);
    for _ in 0..8 {
        src.push_str(r"\eat ");
        src.push_str(&spacer);
        src.push_str(r"\eatalias ");
        src.push_str(&spacer);
        src.push_str(r"\wrap ");
        src.push_str(&spacer);
        src.push_str(r"\eatbr ");
        src.push_str(&spacer);
    }
    src.push_str(r"\eat ");
    src.push_str(&"x".repeat(12_000));
    src.push_str(r"\global\def\status{NEW}");
    src.push_str(&delim20k);
    src.push_str(r"TAIL:\status");

    let res = expand_latex_with_warnings(&src, false);
    assert!(has_runaway_warning(&res.warnings), "{:?}", res.warnings);
    assert!(
        strip_ws(&res.output).ends_with("TAIL:OLD"),
        "20k delimited arg must isolate cleanly, tail={:?}",
        &res.output[res.output.len().saturating_sub(64)..]
    );
    assert!(!res.output.contains("TAIL:NEW"));
}

#[test]
fn block_index_exactness_finds_earliest_match_and_respects_makeatletter() {
    use std::fmt::Write;

    let half_a = "pq".repeat(256);
    let half_b = "uv".repeat(43);
    let valid_delim = format!("{half_a}ZZ{half_b}");
    let spacer = "x".repeat(10_005);

    // Trigger StackDelimFilter + StackBlockIndex (B=256), then match valid_delim
    // twice so we verify the earliest occurrence wins.
    let mut src = format!(r"\def\eatValid#1{valid_delim}{{FIRST:#1}}");
    let mut delims = Vec::with_capacity(8);
    for i in 0..8usize {
        let tag = format!("{}!", (b'A' + i as u8) as char);
        let d = format!("{half_a}{tag}{half_b}");
        let _ = write!(src, r"\def\eatFrag{i}#1{d}{{}}");
        delims.push(d);
    }
    for i in 0..8usize {
        let _ = write!(src, r"\eatFrag{i} {spacer}");
    }
    for d in &delims {
        src.push_str(&d[..d.len() - 1]);
        src.push('!');
        src.push_str(&d[1..]);
        src.push('!');
    }
    let _ = write!(
        src,
        r"\eatValid ARGONE{valid_delim}MIDKEEP {valid_delim}TAIL"
    );

    let res = expand_latex_with_warnings(&src, false);
    assert!(has_runaway_warning(&res.warnings), "{:?}", res.warnings);
    let compact = strip_ws(&res.output);
    assert!(
        compact.contains("FIRST:ARGONEMIDKEEP"),
        "block index must return earliest delimiter occurrence: tail={:?}",
        &compact[compact.len().saturating_sub(96)..]
    );

    // Same adversarial fragment trigger under `\makeatletter` with glued `@` tokens.
    let mut at_src = format!(r"\makeatletter\def\eatAt#1\foo@bar{half_a}{half_b}{{ATOK}}");
    for i in 0..8usize {
        let _ = write!(at_src, r"\def\missAt{i}#1\m@{i}{half_a}{half_b}{{}}");
    }
    for i in 0..8usize {
        let _ = write!(at_src, r"\missAt{i} {spacer}");
    }
    for i in 0..8usize {
        let _ = write!(at_src, r"\m@{i}{half_a}{half_b}X {half_a}{half_b}X ");
    }
    let _ = write!(at_src, r"\eatAt arg \foo@bar{half_a}{half_b} ENDAT");

    let at_res = expand_latex_with_warnings(&at_src, false);
    assert!(
        has_runaway_warning(&at_res.warnings),
        "{:?}",
        at_res.warnings
    );
    let at_compact = strip_ws(&at_res.output);
    assert!(
        at_compact.contains("ATOKENDAT"),
        "block index under makeatletter must match glued @ tokens: tail={:?}",
        &at_compact[at_compact.len().saturating_sub(96)..]
    );
}

#[test]
fn engine_and_macro_db_are_send_and_sync() {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<Engine>();
    assert_send_sync::<MacroDb>();
    assert_send_sync::<MacroDef>();
    assert_send_sync::<ExpansionConfig>();
    assert_send_sync::<ExpansionContext>();
    assert_send_sync::<ExpansionState>();
}

#[test]
fn makeatletter_wrapper_block_index_matches_exact_logical_offset() {
    use std::fmt::Write;

    let half_a = "pq".repeat(256);
    let half_b = "uv".repeat(43);
    // Use `!` after `\foo@bar` so `half_a`/`half_b` stay separate character tokens under `\makeatletter`.
    let valid_delim = format!(r"\foo@bar!{half_a}{half_b}");
    let spacer = "x".repeat(10_005);

    let mut src = format!(
        r"\makeatletter\def\status{{OLD}}\def\hdr@tok{{H}}\def\eatX#1X{{OKX}}\def\eatAt#1{valid_delim}{{MATCH:[#1]}}\def\wrapMatch{{\eatAt \hdr@tok BEFORE}}\def\wrapCross{{\eatAt \hdr@tok \foo@bar!{half_a}}}\def\wrapOver{{\eatX \hdr@tok }}"
    );
    let mut delims = Vec::with_capacity(8);
    for i in 0..8usize {
        let letter = (b'A' + i as u8) as char;
        let d = format!(r"\m@{letter}!{half_a}{half_b}");
        let _ = write!(
            src,
            r"\def\missAt{letter}#1{d}{{}}\def\wrapMiss{letter}{{\missAt{letter} \hdr@tok}}"
        );
        delims.push(d);
    }
    for i in 0..8usize {
        let letter = (b'A' + i as u8) as char;
        let _ = write!(src, r"\wrapMiss{letter} {spacer}");
    }
    for d in &delims {
        let _ = write!(src, r"{}X !{half_a}{half_b}X ", &d[..d.len() - 1]);
    }
    // 1) Wrapper fresh frame has raw `@`-glued `\hdr@tok` + `BEFORE`; match starts inside indexed frame after `INFRAME`.
    let _ = write!(src, r"\wrapMatch INFRAME{valid_delim}AFTER|");
    // 2) Cross-frame match starting across fresh wrapper frame and indexed frame.
    let _ = write!(src, r"\wrapCross {half_b}CROSSAFTER|");
    // 3) Over-limit closed delimited arg via wrapper macro under \makeatletter stays isolated.
    let _ = write!(
        src,
        r"\wrapOver {}\global\def\status{{NEW}}X TAIL:\status",
        "x".repeat(25_000)
    );

    let res = expand_latex_with_warnings(&src, false);
    assert!(has_runaway_warning(&res.warnings), "{:?}", res.warnings);
    let compact = strip_ws(&res.output);
    assert!(
        compact.contains("MATCH:[HBEFOREINFRAME]AFTER|"),
        "wrapper under makeatletter shifted logical offset: tail={:?}, warnings={:?}",
        &compact[compact.len().saturating_sub(256)..],
        res.warnings
    );
    assert!(
        compact.contains("MATCH:[H]CROSSAFTER|"),
        "cross-frame wrapper match under makeatletter failed: tail={:?}",
        &compact[compact.len().saturating_sub(256)..]
    );
    assert!(
        compact.ends_with("TAIL:OLD"),
        "wrapper over-limit arg under makeatletter leaked side effect: tail={:?}",
        &compact[compact.len().saturating_sub(256)..]
    );
}
