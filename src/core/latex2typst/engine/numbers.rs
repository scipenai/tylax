//! Numeric formatting and arithmetic helpers for TeX registers and LaTeX counters.

use super::token::TexToken;
use crate::core::latex2typst::utils::to_roman_numeral;

/// Maximum integer magnitude formatted as Roman numerals to avoid unbounded allocations.
pub(crate) const MAX_ROMAN_VALUE: i32 = 100_000;

/// Typst synchronization target for a built-in LaTeX counter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CounterSyncKind {
    /// Tracked in engine only; no Typst counter sync statement emitted.
    None,
    /// Typst `heading` counter (`chapter` / `section` / ...).
    Heading,
    /// Typst `math.equation` counter.
    Equation,
    /// Typst `figure.where(kind: image)` counter.
    Figure,
    /// Typst `figure.where(kind: table)` counter.
    Table,
    /// Typst `footnote` counter.
    Footnote,
    /// Typst layout-time `page` counter.
    Page,
    /// Typst numbered list (`enum`) counter at 0-based nesting depth `0..=3`.
    Enum(u8),
    /// Part counter cached on converter state.
    Part,
    /// Section numbering depth threshold.
    Secnumdepth,
}

/// Default `\the<counter>` formatting rule for a built-in LaTeX counter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CounterTheFormat {
    /// No built-in `\the<counter>` macro (e.g. `secnumdepth`, `tocdepth`).
    None,
    /// `\arabic{<counter>}`
    Arabic,
    /// `\Roman{<counter>}`
    UpperRoman,
    /// `\alph{<counter>}`
    LowerAlph,
    /// `\roman{<counter>}`
    LowerRoman,
    /// `\Alph{<counter>}`
    UpperAlph,
    /// `\<parent_the>.\arabic{<counter>}` (either always, or only when chapters exist).
    Hierarchical {
        parent_the: &'static str,
        only_with_chapters: bool,
    },
    /// `\ifnum\value{chapter}>0 \thechapter.\fi\arabic{<counter>}` when chapters exist,
    /// else `\arabic{<counter>}`.
    ChapterConditional,
}

/// Unified specification of a built-in LaTeX counter, acting as the single source
/// of truth for engine defaults, reset hierarchies, `\the<name>` expansion, and
/// Typst synchronization.
#[derive(Debug, Clone, Copy)]
pub(crate) struct CounterSpec {
    pub(crate) name: &'static str,
    pub(crate) default_article: i32,
    pub(crate) default_report: i32,
    pub(crate) sync: CounterSyncKind,
    pub(crate) the_format: CounterTheFormat,
    pub(crate) children_article: &'static [&'static str],
    pub(crate) children_report: &'static [&'static str],
}

const STANDARD_COUNTER_SPECS: &[CounterSpec] = &[
    CounterSpec {
        name: "part",
        default_article: 0,
        default_report: 0,
        sync: CounterSyncKind::Part,
        the_format: CounterTheFormat::UpperRoman,
        children_article: &[],
        children_report: &[],
    },
    CounterSpec {
        name: "chapter",
        default_article: 0,
        default_report: 0,
        sync: CounterSyncKind::Heading,
        the_format: CounterTheFormat::Arabic,
        children_article: &["section"],
        children_report: &["section", "equation", "figure", "table", "footnote"],
    },
    CounterSpec {
        name: "section",
        default_article: 0,
        default_report: 0,
        sync: CounterSyncKind::Heading,
        the_format: CounterTheFormat::Hierarchical {
            parent_the: "thechapter",
            only_with_chapters: true,
        },
        children_article: &["subsection"],
        children_report: &["subsection"],
    },
    CounterSpec {
        name: "subsection",
        default_article: 0,
        default_report: 0,
        sync: CounterSyncKind::Heading,
        the_format: CounterTheFormat::Hierarchical {
            parent_the: "thesection",
            only_with_chapters: false,
        },
        children_article: &["subsubsection"],
        children_report: &["subsubsection"],
    },
    CounterSpec {
        name: "subsubsection",
        default_article: 0,
        default_report: 0,
        sync: CounterSyncKind::Heading,
        the_format: CounterTheFormat::Hierarchical {
            parent_the: "thesubsection",
            only_with_chapters: false,
        },
        children_article: &["paragraph"],
        children_report: &["paragraph"],
    },
    CounterSpec {
        name: "paragraph",
        default_article: 0,
        default_report: 0,
        sync: CounterSyncKind::Heading,
        the_format: CounterTheFormat::Hierarchical {
            parent_the: "thesubsubsection",
            only_with_chapters: false,
        },
        children_article: &["subparagraph"],
        children_report: &["subparagraph"],
    },
    CounterSpec {
        name: "subparagraph",
        default_article: 0,
        default_report: 0,
        sync: CounterSyncKind::None,
        the_format: CounterTheFormat::Hierarchical {
            parent_the: "theparagraph",
            only_with_chapters: false,
        },
        children_article: &[],
        children_report: &[],
    },
    CounterSpec {
        name: "page",
        default_article: 1,
        default_report: 1,
        sync: CounterSyncKind::Page,
        the_format: CounterTheFormat::Arabic,
        children_article: &[],
        children_report: &[],
    },
    CounterSpec {
        name: "equation",
        default_article: 0,
        default_report: 0,
        sync: CounterSyncKind::Equation,
        the_format: CounterTheFormat::ChapterConditional,
        children_article: &[],
        children_report: &[],
    },
    CounterSpec {
        name: "figure",
        default_article: 0,
        default_report: 0,
        sync: CounterSyncKind::Figure,
        the_format: CounterTheFormat::ChapterConditional,
        children_article: &[],
        children_report: &[],
    },
    CounterSpec {
        name: "table",
        default_article: 0,
        default_report: 0,
        sync: CounterSyncKind::Table,
        the_format: CounterTheFormat::ChapterConditional,
        children_article: &[],
        children_report: &[],
    },
    CounterSpec {
        name: "footnote",
        default_article: 0,
        default_report: 0,
        sync: CounterSyncKind::Footnote,
        the_format: CounterTheFormat::Arabic,
        children_article: &[],
        children_report: &[],
    },
    CounterSpec {
        name: "enumi",
        default_article: 0,
        default_report: 0,
        sync: CounterSyncKind::Enum(0),
        the_format: CounterTheFormat::Arabic,
        children_article: &[],
        children_report: &[],
    },
    CounterSpec {
        name: "enumii",
        default_article: 0,
        default_report: 0,
        sync: CounterSyncKind::Enum(1),
        the_format: CounterTheFormat::LowerAlph,
        children_article: &[],
        children_report: &[],
    },
    CounterSpec {
        name: "enumiii",
        default_article: 0,
        default_report: 0,
        sync: CounterSyncKind::Enum(2),
        the_format: CounterTheFormat::LowerRoman,
        children_article: &[],
        children_report: &[],
    },
    CounterSpec {
        name: "enumiv",
        default_article: 0,
        default_report: 0,
        sync: CounterSyncKind::Enum(3),
        the_format: CounterTheFormat::UpperAlph,
        children_article: &[],
        children_report: &[],
    },
    CounterSpec {
        name: "secnumdepth",
        default_article: 3,
        default_report: 2,
        sync: CounterSyncKind::Secnumdepth,
        the_format: CounterTheFormat::None,
        children_article: &[],
        children_report: &[],
    },
    CounterSpec {
        name: "tocdepth",
        default_article: 3,
        default_report: 2,
        sync: CounterSyncKind::None,
        the_format: CounterTheFormat::None,
        children_article: &[],
        children_report: &[],
    },
];

/// Look up the declarative specification for a built-in LaTeX counter.
pub(crate) fn counter_spec(name: &str) -> Option<&'static CounterSpec> {
    STANDARD_COUNTER_SPECS.iter().find(|spec| spec.name == name)
}

/// Return whether a LaTeX document class defaults to two-sided layout
/// (unless overridden by `oneside` / `twoside` class options).
pub(crate) fn is_twoside_document_class(class: &str, options: Option<&str>) -> bool {
    let mut twoside = matches!(class.trim(), "book" | "memoir" | "scrbook");
    if let Some(opts) = options {
        for opt in opts.split(',') {
            match opt.trim() {
                "twoside" => twoside = true,
                "oneside" => twoside = false,
                _ => {}
            }
        }
    }
    twoside
}

/// Return whether `name` is a built-in standard LaTeX counter.
pub(crate) fn is_standard_counter(name: &str) -> bool {
    counter_spec(name).is_some()
}

/// Return the default value for built-in counter `name` before explicit assignment.
pub(crate) fn standard_counter_default(name: &str, has_chapters: bool) -> Option<i32> {
    counter_spec(name).map(|spec| {
        if has_chapters {
            spec.default_report
        } else {
            spec.default_article
        }
    })
}

/// Return whether standard counter `name` has a built-in `\the<name>` formatter.
pub(crate) fn has_standard_the_macro(name: &str) -> bool {
    counter_spec(name).is_some_and(|spec| spec.the_format != CounterTheFormat::None)
}

/// Return standard child counters reset whenever `parent` is stepped in LaTeX.
pub(crate) fn standard_counter_children(
    parent: &str,
    has_chapters: bool,
) -> &'static [&'static str] {
    counter_spec(parent)
        .map(|spec| {
            if has_chapters {
                spec.children_report
            } else {
                spec.children_article
            }
        })
        .unwrap_or(&[])
}

/// Return the LaTeX sectioning depth (`secnumdepth` threshold) for `cmd`.
pub(crate) fn latex_section_level(cmd: &str, has_chapters: bool) -> Option<i32> {
    match cmd {
        "part" => Some(if has_chapters { -1 } else { 0 }),
        "chapter" => Some(0),
        "section" => Some(1),
        "subsection" => Some(2),
        "subsubsection" => Some(3),
        "paragraph" => Some(4),
        "subparagraph" => Some(5),
        _ => None,
    }
}

/// Return whether `name` is a standard LaTeX sectioning command whose unstarred
/// invocation steps the matching counter.
pub(crate) fn is_sectioning_command(name: &str) -> bool {
    matches!(
        name,
        "part"
            | "chapter"
            | "section"
            | "subsection"
            | "subsubsection"
            | "paragraph"
            | "subparagraph"
    )
}

/// Return whether `name` is a built-in numbered LaTeX theorem-like environment
/// (matching `environment.rs`, excluding unnumbered `proof`).
pub(crate) fn is_builtin_numbered_theorem_env(name: &str) -> bool {
    matches!(
        name,
        "theorem"
            | "lemma"
            | "proposition"
            | "corollary"
            | "definition"
            | "example"
            | "remark"
            | "conjecture"
            | "claim"
            | "fact"
            | "observation"
            | "property"
            | "question"
            | "problem"
            | "solution"
            | "answer"
            | "exercise"
            | "assumption"
            | "hypothesis"
            | "notation"
            | "conclusion"
    )
}

/// Return whether mutations to `name` should emit Typst counter sync markers
/// when running inside the LaTeX -> Typst converter.
pub(crate) fn is_typst_synced_counter(name: &str) -> bool {
    counter_spec(name).is_some_and(|spec| spec.sync != CounterSyncKind::None)
}

/// Return the standard `enumerate` counter name for 0-based nesting depth `0..=3`.
pub(crate) fn enum_counter_name(depth: u8) -> Option<&'static str> {
    match depth {
        0 => Some("enumi"),
        1 => Some("enumii"),
        2 => Some("enumiii"),
        3 => Some("enumiv"),
        _ => None,
    }
}

/// Return standard LaTeX `\p@<counter>` label-prefix tokens when non-empty.
pub(crate) fn standard_p_prefix_tokens(name: &str) -> Option<Vec<TexToken>> {
    match name {
        "enumii" => Some(vec![TexToken::ControlSeq("theenumi".to_string())]),
        "enumiii" => Some(vec![
            TexToken::ControlSeq("theenumi".to_string()),
            TexToken::Char('('),
            TexToken::ControlSeq("theenumii".to_string()),
            TexToken::Char(')'),
        ]),
        "enumiv" => Some(vec![
            TexToken::ControlSeq("theenumi".to_string()),
            TexToken::Char('('),
            TexToken::ControlSeq("theenumii".to_string()),
            TexToken::Char(')'),
            TexToken::ControlSeq("theenumiii".to_string()),
        ]),
        _ => None,
    }
}

/// Classification of LaTeX display/alignment math environments for `equation` tracking.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MathEnvKind {
    /// Increments `equation` on `\begin{equation}` and unsteps on `\nonumber`/`\notag`/`\tag`.
    ImmediateSingle,
    /// Increments `equation` on `\end{multline}` unless suppressed by `\nonumber`/`\notag`/`\tag`.
    DeferredSingle,
    /// Multi-row numbered display math (`align`, `alignat`, `flalign`, `gather`, `eqnarray`):
    /// increments `equation` at each top-level row break and `\end{...}` unless suppressed.
    MultiRow,
    /// Starred or inner math environment that shields inner `\\` / `\nonumber` / `\tag`
    /// from outer math tracking (`align*`, `aligned`, `cases`, `split`, matrices).
    InnerOrStarred,
}

/// Classify a math environment for row-level `equation` counter tracking.
pub(crate) fn classify_math_env(env_name: &str) -> Option<MathEnvKind> {
    match env_name {
        "equation" => Some(MathEnvKind::ImmediateSingle),
        "multline" => Some(MathEnvKind::DeferredSingle),
        "align" | "alignat" | "flalign" | "gather" | "eqnarray" => Some(MathEnvKind::MultiRow),
        "equation*" | "align*" | "alignat*" | "flalign*" | "gather*" | "eqnarray*"
        | "multline*" | "aligned" | "alignedat" | "gathered" | "split" | "cases" | "dcases"
        | "rcases" | "matrix" | "pmatrix" | "bmatrix" | "Bmatrix" | "vmatrix" | "Vmatrix"
        | "smallmatrix" | "array" | "subarray" => Some(MathEnvKind::InnerOrStarred),
        _ => None,
    }
}

/// Clamp a 64-bit integer to TeX's 32-bit signed count register range.
pub(crate) fn clamp_i32(value: i64) -> i32 {
    value.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
}

/// Perform e-TeX `\numexpr` division, rounding to the nearest integer with ties
/// rounded away from zero. Returns `None` on division by zero.
pub(crate) fn etex_div_round(num: i64, den: i64) -> Option<i64> {
    if den == 0 {
        return None;
    }
    let n = i128::from(num).abs();
    let d = i128::from(den).abs();
    let q = (n + d / 2) / d;
    let signed = if (num < 0) ^ (den < 0) { -q } else { q };
    Some(signed.clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64)
}

/// Convert a signed integer into decimal character tokens (no trailing space).
pub(crate) fn int_to_tokens(value: i32) -> Vec<TexToken> {
    value.to_string().chars().map(TexToken::Char).collect()
}

/// Format `value` as Roman numerals in lower- or uppercase.
///
/// Matches TeX `\romannumeral`: values `<= 0` produce the empty string, and values
/// exceeding `MAX_ROMAN_VALUE` return `None` so token-limit handling can bound
/// runaway expansions instead of allocating huge strings.
pub(crate) fn format_roman(value: i32, uppercase: bool) -> Option<String> {
    if value <= 0 {
        return Some(String::new());
    }
    if value > MAX_ROMAN_VALUE {
        return None;
    }
    let upper = to_roman_numeral(value as usize);
    Some(if uppercase {
        upper
    } else {
        upper.to_ascii_lowercase()
    })
}

/// Format `value` as a single alphabetic letter (`1..=26` -> `a..=z` or `A..=Z`).
/// Values outside `1..=26` produce the empty string.
pub(crate) fn format_alph(value: i32, uppercase: bool) -> String {
    if !(1..=26).contains(&value) {
        return String::new();
    }
    let base = if uppercase { b'A' } else { b'a' };
    let ch = (base + (value - 1) as u8) as char;
    ch.to_string()
}

/// Format `value` (`1..=9`) using LaTeX's standard `\fnsymbol` sequence
/// (`*`, `†`, `‡`, `§`, `¶`, `‖`, `**`, `††`, `‡‡`). Out-of-range values
/// produce the empty string.
pub(crate) fn format_fnsymbol(value: i32) -> String {
    match value {
        1 => "*".to_string(),
        2 => "\u{2020}".to_string(),
        3 => "\u{2021}".to_string(),
        4 => "\u{00A7}".to_string(),
        5 => "\u{00B6}".to_string(),
        6 => "\u{2016}".to_string(),
        7 => "**".to_string(),
        8 => "\u{2020}\u{2020}".to_string(),
        9 => "\u{2021}\u{2021}".to_string(),
        _ => String::new(),
    }
}
