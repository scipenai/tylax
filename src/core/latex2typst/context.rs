//! Core state and structures for LaTeX to Typst conversion
//!
//! This module contains the main converter struct and conversion state.

use mitex_parser::syntax::{CmdItem, SyntaxElement, SyntaxKind, SyntaxNode};
use mitex_parser::CommandSpec;
use mitex_spec::{ArgPattern, ArgShape, CmdShape, CommandSpecItem, GlobStr};
use mitex_spec_gen::DEFAULT_SPEC;
use rowan::ast::AstNode;
use std::collections::{HashMap, HashSet};
use std::fmt::Write;
use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};

use crate::data::constants::{AcronymDef, GlossaryDef};
use crate::data::extended_symbols::EXTENDED_SYMBOLS;
use crate::data::maps::TEX_COMMAND_SPEC;
use crate::features::refs::{
    citation_to_typst, reference_to_typst, BibBackend, CitationMode, CiteGroup, Reference,
    ReferenceType,
};
use fxhash::FxHashMap;
use lazy_static::lazy_static;

use super::counter_sync::CounterSyncState;
use super::engine::{ArgumentErrorType, EngineWarning};
use super::{parse_latex, ConversionResult, ConversionWarning, WarningKind};

use super::utils::{
    brackets_balanced, clean_whitespace, convert_caption_text, ends_with_unescaped_backslash,
    extract_arg_content, extract_arg_content_untrimmed, extract_arg_content_with_braces,
    extract_curly_inner_content, has_more_open_braces, protect_top_level_comma,
    protect_zero_arg_commands, restore_protected_commands, sanitize_label, scan_brackets,
    BracketScanner,
};

/// Marker for a `\big`-style vertical delimiter, paired during math cleanup.
pub(crate) const SIZED_BAR_SENTINEL: &str = "\u{1f}";

/// Internal marker for a double vertical delimiter introduced by `\big\|`.
pub(crate) const SIZED_DOUBLE_BAR_SENTINEL: &str = "\u{1e}";

/// Internal marker emitted for `\nonumber` / `\notag` so multi-row aligned
/// math can suppress numbering on an individual row during emission.
pub(crate) const NONUMBER_SENTINEL: &str = "\u{1c}";

/// Internal marker preserving inner line breaks of nested `aligned`/`split`
/// environments inside an outer alignment while splitting outer rows.
pub(crate) const INNER_BREAK_SENTINEL: &str = "\u{1d}";

/// Internal start marker for a per-row `\tag{...}` / `\tag*{...}` override.
pub(crate) const TAG_START_SENTINEL: &str = "\u{1a}";

/// Internal end marker for a per-row `\tag{...}` / `\tag*{...}` override.
pub(crate) const TAG_END_SENTINEL: &str = "\u{1b}";

/// Remove any internal tag sentinel spans (`\u{1a}...\u{1b}`) left outside
/// handled display math row emitters.
pub(crate) fn strip_math_tag_sentinels(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(start) = rest.find(TAG_START_SENTINEL) {
        out.push_str(&rest[..start]);
        let after_start = &rest[start + TAG_START_SENTINEL.len()..];
        if let Some(end) = after_start.find(TAG_END_SENTINEL) {
            rest = &after_start[end + TAG_END_SENTINEL.len()..];
        } else {
            rest = after_start;
        }
    }
    out.push_str(rest);
    out
}

// =============================================================================
// LaTeX → Typst Conversion Options
// =============================================================================

/// Controls how the *style* preamble (`#set page` / `#set heading` /
/// `#set math.equation` / `#import polylux`) is emitted at the top of a
/// converted document.
///
/// This does **not** affect document metadata (`#set document(title:..)`)
/// or the rendered title block — those are derived from the LaTeX source
/// (`\title`, `\author`) and stay regardless of this setting.
#[derive(Debug, Clone, Default)]
pub enum PreambleMode {
    /// Emit the default style preamble for the detected document class.
    #[default]
    Default,
    /// Emit no style preamble at all. Body content only.
    None,
    /// Emit the given string verbatim in place of the default preamble,
    /// followed by one blank line. The caller is responsible for the
    /// content (e.g. providing alternative `#set` rules).
    Custom(String),
}

/// Options for LaTeX to Typst conversion
#[derive(Debug, Clone)]
pub struct L2TOptions {
    /// Use shorthand symbols (e.g., `->` instead of `arrow.r`)
    /// Default: true
    pub prefer_shorthands: bool,

    /// Convert simple fractions to slash notation (e.g., `a/b` instead of `frac(a, b)`)
    /// Only applies to simple single-character numerator/denominator
    /// Default: true
    pub frac_to_slash: bool,

    /// Use `oo` instead of `infinity` for `\infty`
    /// Default: false
    pub infty_to_oo: bool,

    /// Preserve original spacing in the output
    /// Default: false
    pub keep_spaces: bool,

    /// Non-strict mode: allow unknown commands to pass through
    /// Default: true
    pub non_strict: bool,

    /// Apply output optimizations (e.g., `floor.l x floor.r` → `floor(x)`)
    /// Default: true
    pub optimize: bool,

    /// Expand LaTeX macros before parsing
    /// When true, macros defined with \newcommand, \def, etc. are expanded
    /// Default: true
    pub expand_macros: bool,

    /// Controls emission of the style preamble in document mode.
    /// Default: [`PreambleMode::Default`]
    pub preamble: PreambleMode,
}

impl Default for L2TOptions {
    fn default() -> Self {
        Self {
            prefer_shorthands: true,
            frac_to_slash: true,
            infty_to_oo: false,
            keep_spaces: false,
            non_strict: true,
            optimize: true,
            expand_macros: true,
            preamble: PreambleMode::Default,
        }
    }
}

/// Build the default style preamble for the given LaTeX document class.
fn default_style_preamble(document_class: Option<&str>) -> String {
    match document_class.unwrap_or("article") {
        "report" | "book" | "memoir" => "#set page(paper: \"a4\")\n\
             #set heading(numbering: \"1.1\")\n\
             #set math.equation(numbering: n => {\n  \
               let ch = counter(heading).get().at(0, default: 0)\n  \
               let bare = if ch > 0 {\n    \
                 let fmt = if type(heading.numbering) == str { heading.numbering } else { \"1\" }\n    \
                 numbering(fmt, ch).trim(\".\", at: end) + \".\" + str(n)\n  \
               } else {\n    \
                 str(n)\n  \
               }\n  \
               [#(\"(\" + bare + \")\")#metadata((tylax-eq-bare: bare))]\n\
             })\n\
             #set figure(numbering: n => {\n  \
               let ch = counter(heading).get().at(0, default: 0)\n  \
               if ch > 0 {\n    \
                 let fmt = if type(heading.numbering) == str { heading.numbering } else { \"1\" }\n    \
                 numbering(fmt, ch).trim(\".\", at: end) + \".\" + str(n)\n  \
               } else {\n    \
                 numbering(\"1\", n)\n  \
               }\n\
             })\n\
             #show heading.where(level: 1): it => {\n  \
               if it.numbering != none {\n    \
                 counter(math.equation).update(0)\n    \
                 counter(figure.where(kind: image)).update(0)\n    \
                 counter(figure.where(kind: table)).update(0)\n    \
                 counter(footnote).update(0)\n  \
               }\n  \
               it\n\
             }\n\n"
            .to_string(),
        "beamer" => "#import \"@preview/polylux:0.3.1\": *\n\
             #set page(paper: \"presentation-16-9\")\n\n"
            .to_string(),
        _ => "#set page(paper: \"a4\")\n\
             #set heading(numbering: \"1.\")\n\
             #set math.equation(numbering: \"(1)\")\n\n"
            .to_string(),
    }
}

impl L2TOptions {
    /// Create new options with defaults
    pub fn new() -> Self {
        Self::default()
    }

    /// Create options optimized for human readability
    pub fn readable() -> Self {
        Self {
            infty_to_oo: true,
            ..Self::default()
        }
    }

    /// Create options for maximum compatibility (verbose output)
    pub fn verbose() -> Self {
        Self {
            prefer_shorthands: false,
            frac_to_slash: false,
            optimize: false,
            ..Self::default()
        }
    }

    /// Create strict mode options (errors on unknown commands)
    pub fn strict() -> Self {
        Self {
            non_strict: false,
            ..Self::default()
        }
    }

    /// Create options with macro expansion disabled
    pub fn no_expand() -> Self {
        Self {
            expand_macros: false,
            ..Self::default()
        }
    }
}

lazy_static! {
    /// Merged command specification for parsing
    pub static ref MERGED_SPEC: CommandSpec = {
        let mut commands: FxHashMap<String, _> = DEFAULT_SPEC
            .items()
            .map(|(k, v)| (k.to_string(), v.clone()))
            .collect();

        for (k, v) in TEX_COMMAND_SPEC.items() {
            commands.insert(k.to_string(), v.clone());
        }

        commands.insert(
            "tylaxop".to_string(),
            CommandSpecItem::Cmd(CmdShape {
                args: ArgShape::Right {
                    pattern: ArgPattern::FixedLenTerm { len: 1 },
                },
                alias: None,
            }),
        );
        commands.insert(
            "footnote".to_string(),
            CommandSpecItem::Cmd(CmdShape {
                args: ArgShape::Right {
                    pattern: ArgPattern::Glob {
                        pattern: GlobStr::from("{,b}t"),
                    },
                },
                alias: None,
            }),
        );
        commands.insert(
            "pagebreak".to_string(),
            CommandSpecItem::Cmd(CmdShape {
                args: ArgShape::Right {
                    pattern: ArgPattern::Glob {
                        pattern: GlobStr::from("{,b}"),
                    },
                },
                alias: None,
            }),
        );
        commands.insert(
            "alignat".to_string(),
            CommandSpecItem::Env(mitex_spec::EnvShape {
                args: ArgPattern::FixedLenTerm { len: 1 },
                ctx_feature: mitex_spec::ContextFeature::None,
                alias: None,
            }),
        );
        commands.insert(
            "alignat*".to_string(),
            CommandSpecItem::Env(mitex_spec::EnvShape {
                args: ArgPattern::FixedLenTerm { len: 1 },
                ctx_feature: mitex_spec::ContextFeature::None,
                alias: None,
            }),
        );
        commands.insert(
            "alignedat".to_string(),
            CommandSpecItem::Env(mitex_spec::EnvShape {
                args: ArgPattern::Glob {
                    pattern: GlobStr::from("{,b}t"),
                },
                ctx_feature: mitex_spec::ContextFeature::None,
                alias: None,
            }),
        );

        CommandSpec::new(commands)
    };
}

/// Conversion mode (text vs math)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ConversionMode {
    #[default]
    Text,
    Math,
}

/// Current environment context
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum EnvironmentContext {
    #[default]
    None,
    Document,
    Bibliography,
    Figure,
    Table,
    Tabular,
    Itemize,
    Enumerate,
    Description,
    Equation,
    Align,
    Matrix,
    Cases,
    TikZ,
    Verbatim,
    Theorem(String), // Theorem-like environment with name
}

/// Macro definition
#[derive(Debug, Clone)]
pub struct MacroDef {
    pub name: String,
    pub num_args: usize,
    pub default_arg: Option<String>,
    pub replacement: String,
}

/// Pending operator state (for operatorname*)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingOperator {
    pub is_limits: bool,
}

/// Pending citation state for commands whose arguments are emitted as following siblings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingCitation {
    pub mode: CitationMode,
    pub optional_args: Vec<String>,
    pub current_optional_raw: String,
    pub collecting_optional: bool,
}

/// Pending reference state for commands whose label argument is emitted as a following curly group.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingReference {
    pub ref_type: ReferenceType,
}

/// Shape of a siunitx command, used to format its collected arguments.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SiunitxKind {
    /// `\SI{value}{unit}` / `\qty{value}{unit}` → `value "unit"`.
    NumberUnit,
    /// `\si{unit}` / `\unit{unit}` → just the unit.
    UnitOnly,
    /// `\num{value}` → just the number.
    NumberOnly,
    /// `\ang{degrees}` → `value°`.
    Angle,
}

/// Pending siunitx state; mitex has no argument pattern, so groups arrive as siblings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingSiunitx {
    pub kind: SiunitxKind,
    pub needed: usize,
    pub args: Vec<String>,
    /// Nesting depth while skipping a leading optional siunitx configuration.
    pub optional_bracket_depth: usize,
}

/// Conversion state maintained during AST traversal
#[derive(Debug, Default)]
pub struct ConversionState {
    /// Current conversion mode
    pub mode: ConversionMode,
    /// Stack of environment contexts
    pub env_stack: Vec<EnvironmentContext>,
    /// Indentation level (for lists)
    pub indent: usize,
    /// Collected labels for the current element
    pub pending_label: Option<String>,
    /// Pending operator state
    pub pending_op: Option<PendingOperator>,
    /// Pending citation state
    pub pending_citation: Option<PendingCitation>,
    /// Pending reference state
    pub pending_reference: Option<PendingReference>,
    /// Suppress the next raw whitespace token after emitting a spacing-aware token.
    pub suppress_next_space: bool,
    /// User-defined macros
    pub macros: HashMap<String, MacroDef>,
    /// Whether we're in preamble
    pub in_preamble: bool,
    /// Document metadata
    pub title: Option<String>,
    pub author: Option<String>,
    pub date: Option<String>,
    pub document_class: Option<String>,
    /// Collected structured warnings
    pub structured_warnings: Vec<ConversionWarning>,
    /// Legacy string warnings (for compatibility)
    pub warnings: Vec<String>,
    /// Counter for theorems, equations, etc.
    pub counters: HashMap<String, u32>,
    /// Acronym definitions (key -> AcronymDef)
    pub acronyms: HashMap<String, AcronymDef>,
    /// Glossary definitions (key -> GlossaryDef)
    pub glossary: HashMap<String, GlossaryDef>,
    /// Set of acronyms that have been used (for first-use tracking)
    pub used_acronyms: HashSet<String>,
    /// Conversion options
    pub options: L2TOptions,
}

/// Per-document citation bookkeeping: the backends the walk saw, and the
/// citations deferred until the backend is known. Kept on `LatexConverter`,
/// not the re-exported `ConversionState`, whose fields are all `pub`.
#[derive(Debug, Default, Clone)]
pub(crate) struct CitationSession {
    /// A manual `thebibliography` environment was rendered in this document.
    pub(crate) saw_manual_bib: bool,
    /// An external bibliography command was seen (`\bibliography`, `\addbibresource`, ...).
    pub(crate) saw_external_bib: bool,
    /// Citations deferred during the walk; index N is the marker `TylaxCite{N}`.
    pub(crate) pending: Vec<CiteGroup>,
}

/// One argument of an environment's `\begin{..}` header.
pub(crate) struct EnvHeaderArg {
    /// `true` for a bracketed `[..]` slot, `false` for a braced `{..}` one.
    pub(crate) optional: bool,
    pub(crate) content: String,
}

/// Parse the argument slots of an environment header, in source order.
///
/// Slots come from the environment's signature in the command spec
/// (`EnvShape`), so mixed, repeated and out-of-order optional/required slots
/// all parse; converters read the result instead of guessing at a leading
/// bracket. mitex attaches the bound slots to the `\begin` marker, so they are
/// collected from there rather than from the environment's children.
pub(crate) fn env_header_args(node: &SyntaxNode) -> Vec<EnvHeaderArg> {
    collect_env_header_args(node, false)
}

/// Like [`env_header_args`], but keeps nested `{...}` groups inside each
/// slot (for column specs such as `*{2}{|c}` and `p{3cm}|p{2cm}`).
pub(crate) fn env_header_args_with_braces(node: &SyntaxNode) -> Vec<EnvHeaderArg> {
    collect_env_header_args(node, true)
}

fn collect_env_header_args(node: &SyntaxNode, preserve_inner_braces: bool) -> Vec<EnvHeaderArg> {
    let mut args = Vec::new();
    for child in node.children() {
        if child.kind() != SyntaxKind::ItemBegin {
            continue;
        }
        for slot in child.children() {
            if slot.kind() != SyntaxKind::ClauseArgument {
                continue;
            }
            let optional = slot
                .children()
                .any(|item| item.kind() == SyntaxKind::ItemBracket);
            let braced = slot
                .children()
                .any(|item| item.kind() == SyntaxKind::ItemCurly);
            if optional || braced {
                let content = if preserve_inner_braces {
                    extract_arg_content_with_braces(&slot)
                } else {
                    extract_arg_content(&slot)
                };
                args.push(EnvHeaderArg { optional, content });
            }
        }
    }
    args
}

/// A starred sectioning command whose title group has not been reached yet,
/// and which form is waiting.
///
/// mitex's argument patterns know only term/bracket/paren kinds, so the `*` is
/// bound as the title, and a greedy `RangeLenTerm` is worse still. The star is
/// treated as a modifier and the title taken from the next group (issue #45).
#[derive(Debug, Clone, Copy)]
pub(crate) enum PendingSection {
    /// `\section*`..`\paragraph*`, `\chapter*`: unnumbered heading at this 0-based depth.
    Heading { level: u8 },
    /// `\part*`: the centred part block, without its "Part N" line or a part number.
    Part,
    /// `\subparagraph*`: run-in italics, which carry no number either way.
    Subparagraph,
}

impl CitationSession {
    /// Decide the backend from recorded events; `Mixed` is only knowable after the walk.
    pub(crate) fn backend(&self) -> BibBackend {
        match (self.saw_manual_bib, self.saw_external_bib) {
            (true, true) => BibBackend::Mixed,
            (true, false) => BibBackend::Manual,
            (false, true) => BibBackend::External,
            (false, false) => BibBackend::None,
        }
    }
}

impl ConversionState {
    /// Add a structured warning
    pub fn add_warning(&mut self, warning: ConversionWarning) {
        self.structured_warnings.push(warning);
    }

    /// Take all structured warnings
    pub fn take_structured_warnings(&mut self) -> Vec<ConversionWarning> {
        std::mem::take(&mut self.structured_warnings)
    }
}

impl ConversionState {
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether a list context is already open (used to indent only nested lists).
    fn has_list_ancestor(&self) -> bool {
        self.env_stack.iter().any(|e| {
            matches!(
                e,
                EnvironmentContext::Itemize | EnvironmentContext::Enumerate
            )
        })
    }

    /// Push a new environment onto the stack
    pub fn push_env(&mut self, env: EnvironmentContext) {
        if matches!(
            env,
            EnvironmentContext::Itemize | EnvironmentContext::Enumerate
        ) && self.has_list_ancestor()
        {
            self.indent += 2;
        }
        self.env_stack.push(env);
    }

    /// Pop the current environment from the stack
    pub fn pop_env(&mut self) -> Option<EnvironmentContext> {
        let env = self.env_stack.pop();
        if let Some(ref e) = env {
            if matches!(
                e,
                EnvironmentContext::Itemize | EnvironmentContext::Enumerate
            ) && self.has_list_ancestor()
            {
                self.indent = self.indent.saturating_sub(2);
            }
        }
        env
    }

    /// Get current environment
    pub fn current_env(&self) -> &EnvironmentContext {
        self.env_stack.last().unwrap_or(&EnvironmentContext::None)
    }

    /// Check if we're in a specific environment type anywhere in the stack
    pub fn is_inside(&self, env: &EnvironmentContext) -> bool {
        self.env_stack
            .iter()
            .any(|e| std::mem::discriminant(e) == std::mem::discriminant(env))
    }

    /// Get next counter value
    pub fn next_counter(&mut self, name: &str) -> u32 {
        let counter = self.counters.entry(name.to_string()).or_insert(0);
        *counter += 1;
        *counter
    }

    /// Register an acronym definition
    pub fn register_acronym(&mut self, key: &str, short: &str, long: &str) {
        self.acronyms
            .insert(key.to_string(), AcronymDef::new(short, long));
    }

    /// Register a glossary entry
    pub fn register_glossary(&mut self, key: &str, name: &str, description: &str) {
        self.glossary
            .insert(key.to_string(), GlossaryDef::new(name, description));
    }

    /// Get acronym and mark as used, returns (text, is_first_use)
    pub fn use_acronym(&mut self, key: &str) -> Option<(String, bool)> {
        if let Some(acr) = self.acronyms.get(key) {
            let is_first = !self.used_acronyms.contains(key);
            self.used_acronyms.insert(key.to_string());
            let text = if is_first {
                acr.full() // First use: "Long Form (SF)"
            } else {
                acr.short.clone() // Subsequent use: "SF"
            };
            Some((text, is_first))
        } else {
            None
        }
    }

    /// Get acronym short form only
    pub fn get_acronym_short(&self, key: &str) -> Option<String> {
        self.acronyms.get(key).map(|a| a.short.clone())
    }

    /// Get acronym long form only
    pub fn get_acronym_long(&self, key: &str) -> Option<String> {
        self.acronyms.get(key).map(|a| a.long.clone())
    }

    /// Get acronym full form
    pub fn get_acronym_full(&self, key: &str) -> Option<String> {
        self.acronyms.get(key).map(|a| a.full())
    }

    /// Get glossary entry name
    pub fn get_glossary_name(&self, key: &str) -> Option<String> {
        self.glossary.get(key).map(|g| g.name.clone())
    }
}

/// Escape `\` and `"` for a Typst `#set document(...)` string literal.
fn escape_document_string(text: &str) -> String {
    text.replace('\\', "\\\\").replace('"', "\\\"")
}

/// Text of a `#set document(...)` string when falling back to converted
/// Typst markup (`self.state.title` / `self.state.author`): strip Typst
/// markup escapes (`\@`, `\/`) that are not valid string escapes, then escape
/// `\` and `"`.
fn metadata_string(text: &str) -> String {
    escape_document_string(&text.replace("\\@", "@").replace("\\/", "/"))
}

/// Escape Typst markup syntax characters in literal text emitted inside an
/// embedded math content block (`#text[...]`, `#strong[...]`, `#emph[...]`).
pub(crate) fn push_escaped_typst_text(text: &str, output: &mut String) {
    for c in text.chars() {
        match c {
            '/' if output.ends_with('/') => {
                output.push('\\');
                output.push('/');
            }
            '[' | ']' | '@' | '`' | '<' | '>' | '#' | '*' | '_' | '$' => {
                output.push('\\');
                output.push(c);
            }
            _ => output.push(c),
        }
    }
}

/// Byte range of trailing parenthesized scripts (`_(...)` / `^(...)`) just
/// emitted at the end of the active output buffer, so a following `'` moves
/// onto the script's base in O(1) without rescanning `output`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TrailingScript {
    pub(crate) start: usize,
    pub(crate) end: usize,
}

/// The main AST-based converter
pub struct LatexConverter {
    pub(crate) state: ConversionState,
    pub(crate) spec: CommandSpec,
    /// Citation bookkeeping for the document being converted (see `CitationSession`).
    pub(crate) citations: CitationSession,
    /// Half-collected siunitx arguments, carried across sibling nodes.
    pub(crate) siunitx_arg_collector: Option<PendingSiunitx>,
    /// A starred sectioning command whose title has not been reached yet.
    pub(crate) pending_section: Option<PendingSection>,
    /// A bibliography command whose following `{...}` sibling argument must be discarded.
    ///
    /// MiTeX leaves the braces of `\bibliography{refs}` as a sibling element; without consuming
    /// it the file name is emitted as body text even though the command itself is dropped.
    pub(crate) discard_next_curly_arg: bool,

    /// Repairs the math cleanup applied to `_`/`^` attachments.
    pub(crate) attachment_repairs: AttachmentRepairs,
    /// Start offsets of the delimiters that do not pair within their sequence
    /// of siblings in the tree being visited (see [`unpaired_delimiters`]).
    pub(crate) unpaired_delimiters: HashSet<u32>,
    /// Byte range of trailing `_(...)`/`^(...)` scripts at the end of `output`.
    pub(crate) trailing_script: Option<TrailingScript>,
    /// `(output_len, source_end)` of the immediately preceding text-mode
    /// `TokenApostrophe`, so only genuinely adjacent `''` tokens merge into `”`
    /// (and ligature breakers like `'{}'`, `\text{a'}'`, or `\mbox{a'}'` do not).
    pub(crate) last_text_apostrophe: Option<(usize, u32)>,
    /// Whether we are converting an embedded math content block (`#text[...]`,
    /// `#strong[...]`, `#emph[...]`), where Typst markup syntax chars must be escaped.
    pub(crate) in_math_text_block: bool,
    /// Incremental Typst auto-linked URL state for `TokenSlash` in prose mode.
    pub(crate) prose_url: ProseUrlTracker,
    /// Whether conversion is currently inside standalone math fragment mode (`convert_math`).
    pub(crate) in_math_fragment: bool,
    /// Pending `\tag*{...}` awaiting its braced argument because `mitex` tokenized `*` separately.
    pub(crate) pending_tag_star: bool,
    /// Collected Typst numbering expressions for per-row `\tag` / `\tag*` overrides.
    pub(crate) pending_math_tags: Vec<String>,
    /// Converter-side counter, list, theorem, and dynamic page synchronization state.
    pub(crate) counter_sync: CounterSyncState,
}

/// A `ClauseArgument` is a *required* argument iff it does not carry an
/// optional-bracket payload. This covers both braced (`{...}`) and unbraced
/// single-token forms (`\frac 12`, `\frac\alpha\beta`, `\hat x`).
///
/// Two signals indicate a *non*-required (optional `[...]`) clause:
///   - the clause has an `ItemBracket` child (well-formed `[...]`)
///   - or the clause's first token is `[`, which happens when mitex parses a
///     command from the merged spec where the user wrote `[` without a matching
///     `]` consumable within the argument boundary (e.g. `\citep[see]{a}` - the
///     `[see]` is not part of the required-arg slot in mitex's spec, so the
///     parser emits a `ClauseArgument` containing only the bare `[` token).
///     We must reject this case, or downstream code mistakes `"["` for the
///     real required argument and the citation handler in `markup.rs` is
///     bypassed.
pub(crate) fn is_required_clause(child: &SyntaxNode) -> bool {
    child.kind() == SyntaxKind::ClauseArgument
        && !child
            .children()
            .any(|c| c.kind() == SyntaxKind::ItemBracket)
        && !matches!(
            child.first_token().map(|t| t.kind()),
            Some(SyntaxKind::TokenLBracket)
        )
}

/// Trim math output, dropping line breaks at its end.
///
/// A trailing `\\` draws nothing in LaTeX, but its Typst `\` would escape the
/// closing `$`: `$a\\$` gave `$a \$`.
pub(crate) fn strip_trailing_line_breaks(math: &str) -> &str {
    let mut math = math.trim();
    while ends_with_unescaped_backslash(math) {
        math = math[..math.len() - 1].trim_end();
    }
    math
}

/// Whether a prime can attach directly to `base` in Typst math rather than to
/// a binary operator, delimiter, or unescaped line-break backslash.
fn can_attach_prime(base: &str) -> bool {
    if base.is_empty() || ends_with_unescaped_backslash(base) {
        return false;
    }
    let last = base.chars().next_back().unwrap();
    let prefix = &base[..base.len() - last.len_utf8()];
    if ends_with_unescaped_backslash(prefix) {
        return true;
    }
    !matches!(
        last,
        '+' | '-'
            | '='
            | '<'
            | '>'
            | ','
            | ';'
            | '&'
            | ':'
            | '('
            | '['
            | '{'
            | '^'
            | '_'
            | '/'
            | '*'
    )
}

/// Trim a converted argument, keeping the space after a trailing `\` line break.
///
/// Without that space the `\` would escape whatever closes the argument, so
/// `\hl{\\}` would give `#highlight[\]`.
fn trim_converted_arg(output: &str) -> String {
    let trimmed = output.trim();
    if ends_with_unescaped_backslash(trimmed) {
        format!("{trimmed} ")
    } else {
        trimmed.to_string()
    }
}

fn slash_is_between_mathy(elem: SyntaxElement) -> bool {
    let Some(prev) = nearest_non_trivia_sibling(&elem, false) else {
        return false;
    };
    let Some(next) = nearest_non_trivia_sibling(&elem, true) else {
        return false;
    };

    elements_form_math_slash(&prev, &next)
}

fn nearest_non_trivia_sibling(elem: &SyntaxElement, next: bool) -> Option<SyntaxElement> {
    let mut sibling = if next {
        elem.next_sibling_or_token()
    } else {
        elem.prev_sibling_or_token()
    };

    while let Some(current) = sibling {
        if !matches!(
            current.kind(),
            SyntaxKind::TokenWhiteSpace | SyntaxKind::TokenLineBreak | SyntaxKind::TokenComment
        ) {
            return Some(current);
        }
        sibling = if next {
            current.next_sibling_or_token()
        } else {
            current.prev_sibling_or_token()
        };
    }

    None
}

fn element_is_mathy(elem: &SyntaxElement) -> bool {
    match elem.kind() {
        SyntaxKind::ItemLR | SyntaxKind::ItemAttachComponent => true,
        SyntaxKind::ItemCmd => {
            let Some(node) = elem.as_node() else {
                return false;
            };
            let Some(cmd) = CmdItem::cast(node.clone()) else {
                return false;
            };
            let Some(name) = cmd.name_tok() else {
                return false;
            };
            command_is_math_like(name.text().trim_start_matches('\\'))
        }
        _ => false,
    }
}

/// Glue a lone identifier/number to a following `(`/`[` (`f (x)` -> `f(x)`),
/// but keep the space after a multi-letter token: `tilde (b)` (relation `~` on
/// a group, from `\sim (b)`) must not collapse to the accent call `tilde(b)`
/// (issue #34).
fn glue_lone_identifier_calls(input: &str) -> String {
    let chars: Vec<char> = input.chars().collect();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        // <ident-char> <whitespace-run> `(`/`[`
        if c.is_whitespace() && i > 0 && chars[i - 1].is_ascii_alphanumeric() {
            let mut after_space = i;
            while chars
                .get(after_space)
                .is_some_and(|next| next.is_whitespace())
            {
                after_space += 1;
            }
            // Lone token: the char before it is absent or non-alphanumeric.
            let is_lone = i < 2 || !chars[i - 2].is_ascii_alphanumeric();
            if is_lone && matches!(chars.get(after_space), Some('(') | Some('[')) {
                i = after_space; // drop the space
                continue;
            }
        }
        out.push(c);
        i += 1;
    }
    out
}

/// Split `s` on top-level occurrences of `sep`, respecting nesting of `()`,
/// `[]`, `{}`, strings, and escapes so a separator inside e.g. `frac(a, b)`
/// or `"["` is left alone.
fn split_top_level(s: &str, sep: char) -> Vec<String> {
    let mut parts = Vec::new();
    let mut start = 0usize;
    scan_brackets(s, |offset, ch, depth| {
        if ch == sep && depth == 0 {
            parts.push(s[start..offset].trim().to_string());
            start = offset + ch.len_utf8();
        }
        true
    });
    parts.push(s[start..].trim().to_string());
    parts
}

/// Split `s` at the first top-level comma outside brackets, strings, and escapes.
fn split_first_top_level_comma(s: &str) -> Option<(&str, &str)> {
    let mut split_at = None;
    scan_brackets(s, |offset, ch, depth| {
        if ch == ',' && depth == 0 {
            split_at = Some(offset);
            false
        } else {
            true
        }
    });
    split_at.map(|idx| (s[..idx].trim(), s[idx + 1..].trim_start()))
}

/// Write a plain text-mode word. LaTeX's opening quote ligatures become quote
/// characters, since a backtick opens raw text in Typst.
fn push_text_word(text: &str, output: &mut String) {
    if !text.contains('`') {
        output.push_str(text);
        return;
    }
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '`' {
            if chars.peek() == Some(&'`') {
                chars.next();
                output.push('\u{201C}');
            } else {
                output.push('\u{2018}');
            }
        } else {
            output.push(ch);
        }
    }
}

/// Escape commas at the top level of a `cases` row. Inside a row that already
/// has explicit `&` columns, a comma is literal content, not another column or
/// row separator. Nested function/group/string commas remain untouched.
fn escape_top_level_case_commas(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut copied = 0usize;
    scan_brackets(s, |offset, ch, depth| {
        if ch == ',' && depth == 0 {
            let prefix = &s[copied..offset];
            out.push_str(prefix);
            if ends_with_unescaped_backslash(prefix) {
                out.push(' ');
            }
            out.push_str("\\,");
            copied = offset + 1;
        }
        true
    });
    out.push_str(&s[copied..]);
    out
}

/// If `s` is exactly a single call `name(...)` — the paren matching the opening
/// one is the final character — return the inner argument text; else `None`.
fn strip_call<'a>(s: &'a str, name: &str) -> Option<&'a str> {
    let tail = s.strip_prefix(name)?;
    if !tail.starts_with('(') {
        return None;
    }
    // Reject `name(a)(b)`: the first '(' must stay open until the final ')'.
    let mut close = None;
    scan_brackets(tail, |offset, ch, depth| {
        let closes_call = depth == 1 && matches!(ch, ')' | ']' | '}');
        if closes_call {
            close = Some(offset);
        }
        !closes_call
    });
    if close == Some(tail.len() - 1) && tail.ends_with(')') {
        Some(&tail[1..tail.len() - 1])
    } else {
        None
    }
}

/// Render the operand between a matched pair of sized vertical delimiters.
///
/// A delimiterless matrix becomes a determinant (or a norm matrix) when it is
/// enclosed by bars. Every other operand uses Typst's scalar `abs`/`norm`
/// function. Top-level commas need grouping because Typst parses them as
/// function argument separators.
fn render_sized_delimiter_operand(operand: &str, function: &str, matrix_delim: &str) -> String {
    let operand = operand.trim();
    if let Some(inner) = strip_call(operand, "mat") {
        let inner = inner.trim();
        if let Some(content) = inner
            .strip_prefix("delim: #none,")
            .or_else(|| inner.strip_prefix("delim: #none ,"))
        {
            return format!("mat(delim: \"{}\", {})", matrix_delim, content.trim());
        }
    }

    let operand = if operand.is_empty() { "zws" } else { operand };
    format!("{}({})", function, protect_top_level_comma(operand))
}

fn fallback_for_following<'a>(fallback: &'a str, following: &str) -> &'a str {
    if following.starts_with('\'') {
        fallback.trim_end()
    } else {
        fallback
    }
}

fn replace_unmatched_marker(input: &str, marker: &str, fallback: &str) -> String {
    let mut output = String::with_capacity(input.len());
    let mut remaining = input;
    while let Some(pos) = remaining.find(marker) {
        output.push_str(&remaining[..pos]);
        let after = &remaining[pos + marker.len()..];
        output.push_str(fallback_for_following(fallback, after));
        remaining = after;
    }
    output.push_str(remaining);
    output
}

/// Pair the markers emitted for `\big`-style vertical delimiters, after
/// rendering, where a delimiterless matrix is still distinguishable from a
/// scalar operand. An unmatched marker is a legal one-sided delimiter.
fn resolve_sized_delimiter_pair(
    input: &str,
    marker: &str,
    function: &str,
    fallback: &str,
    matrix_delim: &str,
) -> String {
    // Adjacent equal bars are ambiguous without a delimiter tree; keep the tokens.
    if markers_are_adjacent(input, marker) {
        return replace_unmatched_marker(input, marker, fallback);
    }

    let mut scanner = BracketScanner::default();
    let mut output = String::with_capacity(input.len());
    let mut remaining = input;

    while let Some(open) = remaining.find(marker) {
        let prefix = &remaining[..open];
        scanner.advance_math_stream(prefix);
        output.push_str(prefix);
        let after_open = &remaining[open + marker.len()..];

        // A blank line cannot occur inside one math expression, so these are not a pair.
        let inside_call = scanner.depth() > 0;
        let close = after_open.find(marker).filter(|&offset| {
            !contains_paragraph_break(&after_open[..offset])
                && is_one_operand(&after_open[..offset], inside_call)
        });

        let Some(close) = close else {
            let emitted = fallback_for_following(fallback, after_open);
            scanner.advance_math_stream(emitted);
            output.push_str(emitted);
            // Keep scanning: a later pair in a following paragraph still resolves.
            remaining = after_open;
            continue;
        };

        let rendered = render_sized_delimiter_operand(&after_open[..close], function, matrix_delim);
        scanner.advance_math_stream(&rendered);
        output.push_str(&rendered);
        remaining = &after_open[close + marker.len()..];
    }

    output.push_str(remaining);
    output
}

/// Whether two bars around `text` can enclose it: it is balanced, and does not
/// cross a cell or row (`&`, `;`). Inside a call a bare `,` separates
/// arguments too. Otherwise the bars belong to different cells or arguments,
/// as in `\frac{a\big|_b}{c\big|_d}`.
fn is_one_operand(text: &str, inside_call: bool) -> bool {
    let separators: &[char] = if inside_call {
        &['&', ';', ',']
    } else {
        &['&', ';']
    };
    brackets_balanced(text, separators)
}

/// Repairs the math cleanup applied to `_`/`^` attachments, so the converter
/// can report what it actually changed.
///
/// Counted at the point of repair rather than predicted from the tree: whether
/// Typst needs a base cannot be decided from the LaTeX shape. `^{2}` needs one,
/// but `\left\langle ^{2}\right.` renders as `lr(chevron.l^(2))`, where the
/// delimiter serves as the base and nothing is inserted. Only the rewrite
/// itself knows.
///
/// Interior mutability is needed because the rewrites run inside
/// `postprocess_math` / `cleanup_math_spacing`, public `&self` methods whose
/// signatures are fixed for 0.3.x, while the report is emitted by the
/// `&mut self` finalizer.
///
/// ATOMICS, not `Cell`: `LatexConverter` is public, so its auto traits are part
/// of the API. A `Cell` here would silently take away its `Sync` impl and break
/// any downstream `Arc<LatexConverter>` or `T: Sync` bound. `Relaxed` is enough
/// -- these are independent tallies that order nothing else.
#[derive(Debug, Default)]
pub(crate) struct AttachmentRepairs {
    empty_bases: AtomicUsize,
    nested_collapsed: AtomicUsize,
}

impl AttachmentRepairs {
    /// An empty `zws` base was inserted before a script Typst would reject.
    pub(crate) fn note_empty_base(&self) {
        self.empty_bases.fetch_add(1, AtomicOrdering::Relaxed);
    }

    /// A `_(_(X))` wrapper was flattened to `_(X)`, losing one level of
    /// lowering: a downgrade, not a neutral cleanup.
    fn note_nested_collapsed(&self) {
        self.nested_collapsed.fetch_add(1, AtomicOrdering::Relaxed);
    }

    /// Read and clear both counters.
    fn take(&self) -> (usize, usize) {
        (
            self.empty_bases.swap(0, AtomicOrdering::Relaxed),
            self.nested_collapsed.swap(0, AtomicOrdering::Relaxed),
        )
    }
}

/// Split a math word into Typst atoms, separated by spaces.
///
/// Adjacent letters in TeX math are distinct symbols multiplied together, so
/// `AB` has to become `A B` or Typst reads one variable named `AB`. A NUMBER is
/// not a product of its digits, though: splitting it gives `1 2 0`, which
/// renders as three separate numerals. Digits therefore stay in one run, and a
/// `.` between digits stays with them so `0.008` survives as one literal.
fn push_math_atoms(text: &str, output: &mut String) {
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i].is_ascii_digit() {
            let start = i;
            // A `.` only continues the run when a digit follows it, so a
            // sentence-ending `1.` keeps the period as its own atom.
            while i < chars.len()
                && (chars[i].is_ascii_digit()
                    || (chars[i] == '.' && chars.get(i + 1).is_some_and(char::is_ascii_digit)))
            {
                i += 1;
            }
            output.extend(&chars[start..i]);
        } else {
            output.push(chars[i]);
            i += 1;
        }
        output.push(' ');
    }
}

/// Whether `input` has a blank line (spaces or CRLF allowed between the breaks).
fn contains_paragraph_break(input: &str) -> bool {
    let mut after_line_break = false;

    for c in input.chars() {
        if c == '\n' {
            if after_line_break {
                return true;
            }
            after_line_break = true;
        } else if after_line_break && !c.is_whitespace() {
            after_line_break = false;
        }
    }

    false
}

/// Whether two occurrences of `marker` have only whitespace between them.
fn markers_are_adjacent(input: &str, marker: &str) -> bool {
    let mut remaining = input;
    while let Some(start) = remaining.find(marker) {
        let after_marker = &remaining[start + marker.len()..];
        if after_marker.trim_start().starts_with(marker) {
            return true;
        }
        remaining = after_marker;
    }
    false
}

/// Protect complete TikZ environments before macro expansion and AST parsing.
///
/// MiTeX represents an environment semantically: its `SyntaxNode::text()`
/// omits delimiters such as the braces in `\begin{tikzpicture}`, node option
/// brackets, and coordinate parentheses. Passing that reconstructed text to
/// the TikZ parser loses the first command in the picture. TikZ is its own
/// language, so preserve each complete source block verbatim, convert it with
/// the dedicated parser, and restore the rendered CeTZ after document output
/// has been built.
fn shield_tikz_blocks(
    input: &str,
    protected: &[(usize, usize)],
) -> (String, Vec<(String, String)>) {
    const BEGIN: &str = r"\begin{tikzpicture}";
    const END: &str = r"\end{tikzpicture}";

    let mut out = String::with_capacity(input.len());
    let mut rendered_blocks = Vec::new();
    let mut cursor = 0;

    // `protected` holds lstlisting/minted bodies; verbatim and `\verb` are shielded upstream.
    while let Some(begin) = find_uncommented_latex_command(input, BEGIN, cursor, protected) {
        let content_start = begin + BEGIN.len();
        let Some(end) = find_uncommented_latex_command(input, END, content_start, protected) else {
            // Leave an unterminated environment to the normal diagnostics.
            break;
        };
        let block_end = end + END.len();
        // Private-use delimiters cannot collide with prose yet survive MiTeX as text.
        let marker = format!("\u{E010}TylaxTikzBlock{}X\u{E011}", rendered_blocks.len());

        out.push_str(&input[cursor..begin]);
        out.push_str(&marker);
        rendered_blocks.push((
            marker,
            format!(
                "\n// TikZ converted to CeTZ\n{}\n",
                crate::tikz::convert_tikz_to_cetz(&input[begin..block_end])
            ),
        ));
        cursor = block_end;
    }

    out.push_str(&input[cursor..]);
    (out, rendered_blocks)
}

/// Find `needle` after `from`, skipping comments and `protected` ranges.
fn find_uncommented_latex_command(
    input: &str,
    needle: &str,
    from: usize,
    protected: &[(usize, usize)],
) -> Option<usize> {
    let mut search_from = from;
    while let Some(relative) = input[search_from..].find(needle) {
        let position = search_from + relative;
        if !is_latex_comment_position(input, position)
            && !is_position_protected(position, protected)
        {
            return Some(position);
        }
        search_from = position + needle.len();
    }
    None
}

/// Whether `position` falls within any `[start, end)` protected range.
fn is_position_protected(position: usize, protected: &[(usize, usize)]) -> bool {
    protected
        .iter()
        .any(|&(start, end)| position >= start && position < end)
}

/// Environments whose body is literal source, markered before MiTeX. `alltt` is excluded.
const TRUE_VERBATIM_ENVS: [&str; 4] = ["verbatim", "verbatim*", "Verbatim", "Verbatim*"];

/// Result of [`shield_verbatim_regions`].
struct VerbatimShield {
    /// Source with verbatim regions and listing bodies replaced by opaque markers.
    source: String,
    /// Marker → literal restorations to splice back after the document builds.
    restorations: super::lexical::LiteralStore,
    /// Byte ranges of shielded `lstlisting`/`minted` blocks, skipped by the TikZ scan.
    tikz_skip_ranges: Vec<(usize, usize)>,
}

/// Shield verbatim-like source regions before any LaTeX interpretation.
///
/// A single left-to-right lexical scan recognizes real command tokens, `%` line
/// comments, and inline `\verb`, so a `\begin{verbatim}` shown inside a comment
/// (or a `\verb` span) is never mistaken for a real environment, and a `%` that
/// is itself inside verbatim stays literal.
fn shield_verbatim_regions(input: &str, whole_environments: bool) -> VerbatimShield {
    let mut out = String::with_capacity(input.len());
    let mut restorations = super::lexical::LiteralStore::new(input, "TylaxVerbatim");
    let mut skip_ranges = Vec::new();
    let mut i = 0;
    let n = input.len();

    while i < n {
        let rest = &input[i..];
        let b = rest.as_bytes()[0];

        // `%` line comment: copy through end of line; `\%` is consumed by the backslash branch.
        if b == b'%' {
            let line_end = rest.find('\n').map(|r| i + r + 1).unwrap_or(n);
            out.push_str(&input[i..line_end]);
            i = line_end;
            continue;
        }

        if b == b'\\' {
            if let Some(verb) = super::lexical::inline_verb(rest, 0) {
                if whole_environments {
                    out.push_str(&restorations.protect(typst_raw_inline(verb.content)));
                } else {
                    out.push_str(&rest[..verb.end]);
                }
                i += verb.end;
                continue;
            }
            if let Some(env) = super::lexical::literal_env(rest, 0) {
                if let Some(consumed) = env.end {
                    let start = out.len();
                    if whole_environments && TRUE_VERBATIM_ENVS.contains(&env.name) {
                        out.push_str(&restorations.protect(typst_raw_block(&rest[env.body])));
                    } else {
                        // Header and end share the same bounded lexical parse.
                        // Shield before macro expansion in both document and math APIs.
                        let marker = restorations.protect(
                            super::lexical::literal_content(&rest[env.body.clone()]).to_string(),
                        );
                        out.push_str(&rest[..env.body.start]);
                        out.push_str(&marker);
                        out.push_str(&rest[env.body.end..consumed]);
                        skip_ranges.push((start, out.len()));
                    }
                    i += consumed;
                    continue;
                }
            }
            // Copy the backslash with its next char, so a following `%` or `{` is not reread.
            out.push('\\');
            i += 1;
            if i < n {
                let l = input[i..].chars().next().unwrap().len_utf8();
                out.push_str(&input[i..i + l]);
                i += l;
            }
            continue;
        }

        let l = rest.chars().next().unwrap().len_utf8();
        out.push_str(&input[i..i + l]);
        i += l;
    }

    VerbatimShield {
        source: out,
        restorations,
        tikz_skip_ranges: skip_ranges,
    }
}

/// Use the shared tag grammar when detecting the document preamble boundary.
fn match_env_tag(s: &str, keyword: &str, env: &str) -> Option<usize> {
    super::lexical::parse_env_tag(s, 0, keyword)
        .filter(|tag| tag.name == env)
        .map(|tag| tag.end)
}

/// Longest run of consecutive backticks in `s`, used to size a raw fence.
fn max_backtick_run(s: &str) -> usize {
    let mut max = 0usize;
    let mut cur = 0usize;
    for c in s.chars() {
        if c == '`' {
            cur += 1;
            max = max.max(cur);
        } else {
            cur = 0;
        }
    }
    max
}

/// Render literal text as a fenced Typst raw block; the fence grows past any backtick run.
fn typst_raw_block(body: &str) -> String {
    let body = super::lexical::literal_content(body);
    let fence = "`".repeat(max_backtick_run(body).max(2) + 1);
    format!("\n{fence}\n{body}\n{fence}\n")
}

/// Render literal text as inline Typst raw, growing the fence past any backtick run.
fn typst_raw_inline(content: &str) -> String {
    let ticks = max_backtick_run(content) + 1;
    let fence = "`".repeat(ticks);
    if ticks == 1 {
        format!("{fence}{content}{fence}")
    } else {
        // A multi-backtick raw span trims one edge space, so the guards keep backticks apart.
        format!("{fence} {content} {fence}")
    }
}

/// Whether `position` sits after a real LaTeX comment marker on its line.
fn is_latex_comment_position(input: &str, position: usize) -> bool {
    let line_start = input[..position].rfind('\n').map_or(0, |index| index + 1);
    let mut preceding_backslashes = 0usize;

    for character in input[line_start..position].chars() {
        match character {
            '\\' => preceding_backslashes += 1,
            '%' if preceding_backslashes & 1 == 0 => return true,
            _ => preceding_backslashes = 0,
        }
    }
    false
}

/// Split converted math at its Typst line breaks: a `\` before a space or the
/// end. Before anything else it is an escape, as in `\(`.
fn split_line_breaks(body: &str) -> Vec<String> {
    let mut rows = Vec::new();
    let mut row = String::new();
    let mut chars = body.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\\' {
            row.push(c);
            continue;
        }
        match chars.peek() {
            Some(next) if !next.is_whitespace() => {
                row.push(c);
                row.push(*next);
                chars.next();
            }
            _ => rows.push(std::mem::take(&mut row).trim().to_string()),
        }
    }
    rows.push(row.trim().to_string());
    rows
}

/// String fallback that turns an already-converted `\left\{ ... \right.` body
/// into `cases(...)` arguments, for shapes the AST path (see math.rs
/// `classify_lr_cases_environment`) doesn't catch: `atop(a, b)`, a bare
/// expression, or a leftover `mat(...)`. In a `mat` or `atop` row without an
/// explicit `&`, a top-level comma separated columns, so it becomes `&`;
/// anywhere else a comma is content, and is escaped.
fn body_to_cases(body: &str) -> String {
    let body = body.trim();

    let (rows, commas_are_columns) = if let Some(inner) = strip_call(body, "mat") {
        // Drop known delimiterless leading named arguments (`delim: #none`, `align`,
        // `augment`, `gap`) which `cases` does not take. If `mat` carries a visible
        // intrinsic delimiter (e.g. `bmatrix`/`pmatrix`/`Bmatrix`), keep `mat(...)`
        // whole inside `cases(...)` instead of stripping its delimiters or body.
        let mut inner = inner.trim();
        let mut has_visible_delim = false;
        while let Some((raw_name, rest)) = inner.split_once(':') {
            let name = raw_name.trim();
            if !matches!(name, "delim" | "align" | "augment" | "gap") {
                break;
            }
            let Some((value, tail)) = split_first_top_level_comma(rest.trim_start()) else {
                break;
            };
            if name == "delim" && value != "#none" {
                has_visible_delim = true;
                break;
            }
            inner = tail;
        }
        if has_visible_delim {
            return format!("cases({})", body);
        }
        (split_top_level(inner, ';'), true)
    } else if let Some(inner) = strip_call(body, "atop") {
        (split_top_level(inner, ','), true)
    } else {
        // aligned / plain body: rows are separated by Typst line breaks `\`.
        (split_line_breaks(body), false)
    };

    let cells: Vec<String> = rows
        .iter()
        .map(|r| r.trim_start_matches('&').trim())
        .filter(|r| !r.is_empty())
        .map(|r| {
            if r.contains('&') {
                escape_top_level_case_commas(r)
            } else if !commas_are_columns {
                // `\left\{ a, b \right.`: a comma column dropped the comma.
                protect_top_level_comma(r)
            } else {
                split_top_level(r, ',')
                    .into_iter()
                    .filter(|c| !c.is_empty())
                    .collect::<Vec<_>>()
                    .join(" & ")
            }
        })
        .collect();

    format!("cases({})", cells.join(", "))
}

/// The verbatim source text of a syntax element (node or token).
fn element_source_text(el: &SyntaxElement) -> String {
    match el {
        SyntaxElement::Node(n) => n.text().to_string(),
        SyntaxElement::Token(t) => t.text().to_string(),
    }
}

/// Whether `el` is a command with exactly `name` (without its leading slash).
pub(super) fn is_command_named(el: &SyntaxElement, name: &str) -> bool {
    let Some(node) = el.as_node() else {
        return false;
    };
    CmdItem::cast(node.clone())
        .and_then(|cmd| cmd.name_tok())
        .is_some_and(|token| token.text().trim_start_matches('\\') == name)
}

/// Whether `s` is a TeX dimension (`6pt`, `-1.5em`, `0.5 ex`) or a length
/// command (`\baselineskip`). Used to drop the optional row-spacing arg of `\\`
/// (`\\[6pt]`) instead of leaking it into a matrix/aligned body (issue #41).
/// Conservative: needs a numeric factor + known unit, or a control sequence;
/// any other bracket group is left untouched.
fn is_tex_dimension(s: &str) -> bool {
    let s = s.trim();
    if s.is_empty() {
        return false;
    }
    // A control sequence may be a user length (\baselineskip); can't resolve
    // without macro expansion, so accept it.
    if s.starts_with('\\') {
        return true;
    }
    let bytes = s.as_bytes();
    let mut i = 0;
    if bytes[i] == b'+' || bytes[i] == b'-' {
        i += 1;
    }
    let num_start = i;
    let mut saw_digit = false;
    let mut saw_decimal_point = false;
    while i < bytes.len() {
        if bytes[i].is_ascii_digit() {
            saw_digit = true;
            i += 1;
        } else if bytes[i] == b'.' && !saw_decimal_point {
            saw_decimal_point = true;
            i += 1;
        } else {
            break;
        }
    }
    if i == num_start || !saw_digit {
        return false; // no numeric factor -> not a dimension
    }
    while i < bytes.len() && bytes[i] == b' ' {
        i += 1;
    }
    // TeX accepts an optional `true` modifier (e.g. `1truept`).
    let unit = s[i..]
        .strip_prefix("true")
        .map(str::trim_start)
        .unwrap_or(&s[i..]);
    // Elastic glue units are valid too; long forms precede `fil` for correct
    // suffix matching.
    const UNITS: [&str; 16] = [
        "filll", "fill", "fil", "pt", "pc", "mm", "cm", "in", "ex", "em", "bp", "dd", "cc", "sp",
        "mu", "nd",
    ];
    UNITS.iter().any(|u| {
        let Some(after_unit) = unit.strip_prefix(u) else {
            return false;
        };
        after_unit.is_empty()
            || after_unit.starts_with('\\')
            || after_unit.chars().next().is_some_and(char::is_whitespace)
    })
}

fn command_is_math_like(name: &str) -> bool {
    let base_name = name.strip_suffix('*').unwrap_or(name);

    if let Some(CommandSpecItem::Cmd(shape)) = TEX_COMMAND_SPEC.get(name) {
        if shape.alias.is_some() {
            return true;
        }
    }

    if EXTENDED_SYMBOLS.contains_key(name) || EXTENDED_SYMBOLS.contains_key(base_name) {
        return true;
    }

    matches!(
        base_name,
        "abs"
            | "absolutevalue"
            | "bar"
            | "binom"
            | "bm"
            | "boldsymbol"
            | "bra"
            | "braket"
            | "cfrac"
            | "dfrac"
            | "dyad"
            | "ev"
            | "expval"
            | "expectationvalue"
            | "flatfrac"
            | "frac"
            | "hat"
            | "innerproduct"
            | "ip"
            | "ket"
            | "ketbra"
            | "matrixel"
            | "matrixelement"
            | "matrixquantity"
            | "mathbb"
            | "mathbf"
            | "mathcal"
            | "mathfrak"
            | "mathit"
            | "mathop"
            | "mathrm"
            | "mathsf"
            | "mathtt"
            | "mel"
            | "norm"
            | "op"
            | "outerproduct"
            | "overbrace"
            | "overleftarrow"
            | "overleftrightarrow"
            | "overline"
            | "overrightarrow"
            | "overset"
            | "qty"
            | "sqrt"
            | "stackrel"
            | "tilde"
            | "tfrac"
            | "underbrace"
            | "underset"
            | "vec"
            | "widehat"
            | "widetilde"
    )
}

fn elements_form_math_slash(prev: &SyntaxElement, next: &SyntaxElement) -> bool {
    let prev_mathy = element_is_mathy(prev);
    let next_mathy = element_is_mathy(next);
    let prev_word = prev.kind() == SyntaxKind::TokenWord;
    let next_word = next.kind() == SyntaxKind::TokenWord;

    (prev_mathy && (next_mathy || next_word)) || (prev_word && next_mathy)
}

fn advance_typst_url_char(brackets: &mut Vec<u8>, c: char) -> bool {
    match c {
        '0'..='9'
        | 'a'..='z'
        | 'A'..='Z'
        | '!'
        | '#'
        | '$'
        | '%'
        | '&'
        | '*'
        | '+'
        | ','
        | '-'
        | '.'
        | '/'
        | ':'
        | ';'
        | '='
        | '?'
        | '@'
        | '_'
        | '~'
        | '\'' => true,
        '[' => {
            brackets.push(b'[');
            true
        }
        '(' => {
            brackets.push(b'(');
            true
        }
        ']' => brackets.pop() == Some(b'['),
        ')' => brackets.pop() == Some(b'('),
        _ => false,
    }
}

#[derive(Debug)]
struct ActiveUrlBuffer {
    output_addr: usize,
    scanned_len: usize,
    active_brackets: Option<Vec<u8>>,
}

/// Incremental tracker for Typst auto-linked `http://` / `https://` URLs in
/// live `output` buffers, mirroring `typst_syntax::link_prefix` so `TokenSlash`
/// and URL punctuation checks run in amortized O(1) time per buffer without
/// leaking state across temporary or reused `String` buffers.
#[derive(Debug, Default)]
pub(crate) struct ProseUrlTracker {
    frames: Vec<ActiveUrlBuffer>,
}

impl ProseUrlTracker {
    pub(crate) fn enter_buffer(&mut self, output: &String) -> bool {
        let addr = (output as *const String) as usize;
        if self
            .frames
            .last()
            .is_some_and(|frame| frame.output_addr == addr)
        {
            return false;
        }
        self.frames.push(ActiveUrlBuffer {
            output_addr: addr,
            scanned_len: 0,
            active_brackets: None,
        });
        true
    }

    pub(crate) fn exit_buffer(&mut self, pushed: bool) {
        if pushed {
            self.frames.pop();
        }
    }

    pub(crate) fn clear(&mut self) {
        self.frames.clear();
    }

    pub(crate) fn on_output_truncated(&mut self, output: &String, new_len: usize) {
        let addr = (output as *const String) as usize;
        if let Some(frame) = self.frames.last_mut() {
            if frame.output_addr == addr && new_len < frame.scanned_len {
                frame.scanned_len = 0;
                frame.active_brackets = None;
            }
        }
    }

    pub(crate) fn note_non_url_tail(&mut self, output: &String) {
        let addr = (output as *const String) as usize;
        if let Some(frame) = self.frames.last_mut() {
            if frame.output_addr == addr {
                frame.active_brackets = None;
                frame.scanned_len = output.len();
            }
        }
    }

    fn advance_from(active_brackets: &mut Option<Vec<u8>>, output: &str, start: usize) {
        let mut pos = start;
        while pos < output.len() {
            if let Some(brackets) = active_brackets.as_mut() {
                let mut ended_at = None;
                for (rel, ch) in output[pos..].char_indices() {
                    if !advance_typst_url_char(brackets, ch) {
                        ended_at = Some(pos + rel + ch.len_utf8());
                        break;
                    }
                }
                if let Some(next_pos) = ended_at {
                    *active_brackets = None;
                    pos = next_pos;
                } else {
                    break;
                }
            } else if let Some(rel) = output[pos..].find("http") {
                let idx = pos + rel;
                let rem = &output[idx..];
                if rem.starts_with("http://") {
                    *active_brackets = Some(Vec::new());
                    pos = idx + 7;
                } else if rem.starts_with("https://") {
                    *active_brackets = Some(Vec::new());
                    pos = idx + 8;
                } else {
                    pos = idx + 4;
                }
            } else {
                break;
            }
        }
    }

    fn sync_frame(frame: &mut ActiveUrlBuffer, output: &str) {
        if output.len() < frame.scanned_len || !output.is_char_boundary(frame.scanned_len) {
            frame.active_brackets = None;
            frame.scanned_len = 0;
        }
        if frame.active_brackets.is_some() {
            Self::advance_from(&mut frame.active_brackets, output, frame.scanned_len);
        } else {
            let mut search_from = frame.scanned_len.saturating_sub(7);
            while search_from > 0 && !output.is_char_boundary(search_from) {
                search_from -= 1;
            }
            Self::advance_from(&mut frame.active_brackets, output, search_from);
        }
        frame.scanned_len = output.len();
    }

    pub(crate) fn push_prose_slash(&mut self, output: &mut String) {
        let addr = (output as *const String) as usize;
        if let Some(frame) = self.frames.last_mut().filter(|f| f.output_addr == addr) {
            Self::sync_frame(frame, output);
            if frame.active_brackets.is_some() {
                output.push('/');
            } else if output.ends_with("http:/") || output.ends_with("https:/") {
                output.push('/');
                frame.active_brackets = Some(Vec::new());
            } else {
                output.push_str("\\/");
            }
            frame.scanned_len = output.len();
            return;
        }

        let mut active_brackets = None;
        Self::advance_from(&mut active_brackets, output, 0);
        if active_brackets.is_some() || output.ends_with("http:/") || output.ends_with("https:/") {
            output.push('/');
        } else {
            output.push_str("\\/");
        }
    }

    /// Whether `output` currently ends inside an active Typst `http://` or `https://` URL.
    pub(crate) fn is_active(&mut self, output: &String) -> bool {
        let addr = (output as *const String) as usize;
        if let Some(frame) = self.frames.last_mut().filter(|f| f.output_addr == addr) {
            Self::sync_frame(frame, output);
            return frame.active_brackets.is_some();
        }

        let mut active_brackets = None;
        Self::advance_from(&mut active_brackets, output, 0);
        active_brackets.is_some()
    }

    /// Whether `s` currently ends inside an active Typst `http://` or `https://`
    /// auto-link, where an immediately following `*` or `_` would be absorbed
    /// into the link target instead of closing strong/emphasis markup.
    pub(crate) fn ends_in_url(s: &str) -> bool {
        let mut active_brackets = None;
        Self::advance_from(&mut active_brackets, s, 0);
        active_brackets.is_some()
    }
}

/// Length of a balanced Typst `http://` or `https://` auto-linked URL prefix
/// starting at the beginning of `s`, if any.
pub(crate) fn balanced_typst_url_prefix_len(s: &str) -> Option<usize> {
    let scheme_len = if s.starts_with("http://") {
        7
    } else if s.starts_with("https://") {
        8
    } else {
        return None;
    };

    let mut brackets = Vec::new();
    let mut end = scheme_len;
    for (rel, ch) in s[scheme_len..].char_indices() {
        if !advance_typst_url_char(&mut brackets, ch) {
            break;
        }
        end = scheme_len + rel + ch.len_utf8();
    }
    if brackets.is_empty() {
        Some(end)
    } else {
        None
    }
}

/// Escape unmatched `[` and `]` outside math (`$...$`), raw backtick spans,
/// and balanced Typst `http://` / `https://` auto-links so the string is safe
/// inside a Typst `[...]` content block.
pub(crate) fn escape_unmatched_content_brackets(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut i = 0;
    let mut in_math = false;
    let mut raw_ticks: Option<usize> = None;
    let mut open_stack: Vec<usize> = Vec::new();
    let mut escape_positions: Vec<usize> = Vec::new();

    while i < bytes.len() {
        if let Some(tick_len) = raw_ticks {
            if bytes[i] == b'`' {
                let start = i;
                while i < bytes.len() && bytes[i] == b'`' {
                    i += 1;
                }
                if i - start == tick_len {
                    raw_ticks = None;
                }
                continue;
            }
            i += s[i..].chars().next().map_or(1, char::len_utf8);
            continue;
        }

        if bytes[i] == b'\\' {
            i += 1;
            if i < bytes.len() {
                i += s[i..].chars().next().map_or(1, char::len_utf8);
            }
            continue;
        }

        if bytes[i] == b'$' {
            in_math = !in_math;
            i += 1;
            continue;
        }

        if in_math {
            i += s[i..].chars().next().map_or(1, char::len_utf8);
            continue;
        }

        if bytes[i] == b'`' {
            let start = i;
            while i < bytes.len() && bytes[i] == b'`' {
                i += 1;
            }
            raw_ticks = Some(i - start);
            continue;
        }

        if let Some(url_len) = balanced_typst_url_prefix_len(&s[i..]) {
            if url_len > 0 {
                i += url_len;
                continue;
            }
        }

        if bytes[i] == b'[' {
            open_stack.push(i);
        } else if bytes[i] == b']' && open_stack.pop().is_none() {
            escape_positions.push(i);
        }
        i += s[i..].chars().next().map_or(1, char::len_utf8);
    }

    escape_positions.extend(open_stack);
    if escape_positions.is_empty() {
        return s.to_string();
    }
    escape_positions.sort_unstable();

    let mut out = String::with_capacity(s.len() + escape_positions.len());
    let mut last = 0;
    for pos in escape_positions {
        out.push_str(&s[last..pos]);
        out.push('\\');
        out.push(bytes[pos] as char);
        last = pos + 1;
    }
    out.push_str(&s[last..]);
    out
}

/// Emit Typst bold markup (`*...*`), switching to `#strong[...];` when
/// `content` ends inside an active Typst auto-link so the closing `*` is
/// not absorbed into the URL target.
pub(crate) fn emit_typst_strong(content: &str, output: &mut String) {
    if ProseUrlTracker::ends_in_url(content) {
        let safe = escape_unmatched_content_brackets(content);
        let _ = write!(output, "#strong[{}];", safe);
    } else {
        let _ = write!(output, "*{}*", content);
    }
}

/// Emit Typst emphasis markup (`_..._`), switching to `#emph[...];` when
/// `content` ends inside an active Typst auto-link so the closing `_` is
/// not absorbed into the URL target.
pub(crate) fn emit_typst_emph(content: &str, output: &mut String) {
    if ProseUrlTracker::ends_in_url(content) || content.contains("#metadata(") {
        let safe = escape_unmatched_content_brackets(content);
        let _ = write!(output, "#emph[{}];", safe);
    } else {
        let _ = write!(output, "_{}_", content);
    }
}

impl LatexConverter {
    /// Create a new converter with default options
    pub fn new() -> Self {
        Self {
            state: ConversionState::new(),
            spec: MERGED_SPEC.clone(),
            citations: CitationSession::default(),
            siunitx_arg_collector: None,
            pending_section: None,
            discard_next_curly_arg: false,
            attachment_repairs: AttachmentRepairs::default(),
            unpaired_delimiters: HashSet::new(),
            trailing_script: None,
            last_text_apostrophe: None,
            in_math_text_block: false,
            prose_url: ProseUrlTracker::default(),
            in_math_fragment: false,
            pending_tag_star: false,
            pending_math_tags: Vec::new(),
            counter_sync: CounterSyncState::new(),
        }
    }

    /// Create a new converter with custom options
    pub fn with_options(options: L2TOptions) -> Self {
        let mut state = ConversionState::new();
        state.options = options;
        Self {
            state,
            spec: MERGED_SPEC.clone(),
            citations: CitationSession::default(),
            siunitx_arg_collector: None,
            pending_section: None,
            discard_next_curly_arg: false,
            attachment_repairs: AttachmentRepairs::default(),
            unpaired_delimiters: HashSet::new(),
            trailing_script: None,
            last_text_apostrophe: None,
            in_math_text_block: false,
            prose_url: ProseUrlTracker::default(),
            in_math_fragment: false,
            pending_tag_star: false,
            pending_math_tags: Vec::new(),
            counter_sync: CounterSyncState::new(),
        }
    }

    /// Visit a freshly parsed tree, with its unpaired delimiters marked.
    pub(crate) fn visit_tree(&mut self, tree: &SyntaxNode, output: &mut String) {
        let previous = std::mem::replace(
            &mut self.unpaired_delimiters,
            super::delimiters::unpaired_delimiters(tree),
        );
        let previous_trailing_script = self.trailing_script.take();
        let previous_text_apostrophe = self.last_text_apostrophe.take();
        self.visit_node(tree, output);
        self.unpaired_delimiters = previous;
        self.trailing_script = previous_trailing_script;
        self.last_text_apostrophe = previous_text_apostrophe;
    }

    /// Whether `elem` is a delimiter in math that must be escaped because it
    /// does not pair within its sequence.
    pub(crate) fn is_unpaired_delimiter(&self, elem: &SyntaxElement) -> bool {
        matches!(self.state.mode, ConversionMode::Math)
            && self
                .unpaired_delimiters
                .contains(&u32::from(elem.text_range().start()))
    }

    /// Get a reference to the current options
    pub fn options(&self) -> &L2TOptions {
        &self.state.options
    }

    /// Get a mutable reference to the current options
    pub fn options_mut(&mut self) -> &mut L2TOptions {
        &mut self.state.options
    }

    /// Preprocess input with optional macro expansion
    ///
    /// If `expand_macros` is enabled in options, this will:
    /// 1. Tokenize the input
    /// 2. Expand all macro definitions and invocations
    /// 3. Collect any warnings from the expansion process
    /// 4. Return the expanded string
    ///
    /// Otherwise, returns the input unchanged.
    fn preprocess_expansion(&mut self, input: &str, math_mode: bool) -> String {
        if self.state.options.expand_macros {
            let expansion =
                crate::core::latex2typst::engine::expand_latex_for_converter(input, math_mode);

            // Convert structured engine warnings to conversion warnings (type-safe!)
            for engine_warning in expansion.warnings {
                let warning = Self::convert_engine_warning(&engine_warning);
                // Keep legacy string warning for compatibility
                self.state.warnings.push(engine_warning.message());
                self.state.structured_warnings.push(warning);
            }

            self.counter_sync.ops = expansion.ops;
            expansion.source
        } else {
            input.to_string()
        }
    }

    /// Convert a structured engine warning to a conversion warning.
    ///
    /// This is a type-safe mapping - no string parsing required!
    fn convert_engine_warning(warning: &EngineWarning) -> ConversionWarning {
        match warning {
            EngineWarning::DepthExceeded { max_depth } => ConversionWarning::new(
                WarningKind::MacroLoop,
                format!(
                    "Macro expansion depth exceeded maximum ({}). Possible infinite recursion.",
                    max_depth
                ),
            ),
            EngineWarning::TokenLimitExceeded { max_tokens } => ConversionWarning::new(
                WarningKind::MacroLoop,
                format!(
                    "Macro expansion produced too many tokens (exceeded {}). Possible infinite loop or exponential expansion.",
                    max_tokens
                ),
            ),
            EngineWarning::ArgumentParsingFailed {
            macro_name,
            error_kind,
        } => {
            let kind = match error_kind {
                ArgumentErrorType::RunawayArgument => WarningKind::RunawayArgument,
                ArgumentErrorType::PatternMismatch => WarningKind::PatternMismatch,
                ArgumentErrorType::Other(_) => WarningKind::ParseError,
            };
            ConversionWarning::new(
                kind,
                format!(
                    "Macro '\\{}' argument parsing failed: {}",
                    macro_name, error_kind
                ),
            )
            .with_location(format!("\\{}", macro_name))
        }
            EngineWarning::LaTeX3Skipped { token_count } => ConversionWarning::new(
                WarningKind::LaTeX3Skipped,
                format!(
                    "LaTeX3 block (\\ExplSyntaxOn ... \\ExplSyntaxOff) skipped ({} tokens). \
                        LaTeX3/expl3 syntax is not supported.",
                    token_count
                ),
            ),
            EngineWarning::UnsupportedPrimitive { name } => ConversionWarning::new(
                WarningKind::UnsupportedPrimitive,
                format!(
                    "Unsupported TeX primitive '\\{}' encountered. \
                        This may produce incorrect output.",
                    name
                ),
            )
            .with_location(format!("\\{}", name)),
            EngineWarning::LetTargetNotFound { name, target } => ConversionWarning::new(
                WarningKind::UnsupportedMacro,
                format!(
                    "\\let\\{}\\{}: target '\\{}' not found. \
                        Built-in LaTeX commands cannot be copied with \\let.",
                    name, target, target
                ),
            )
            .with_location(format!("\\let\\{}\\{}", name, target)),
        }
    }

    /// Check if input contains a real `\begin{document}` that is not commented out.
    ///
    /// Reuses the verbatim lexer's boundary rules: [`match_env_tag`] accepts the
    /// TeX-ignorable separators (whitespace and `%` comments) that may sit between
    /// the `\begin` control word and its `{document}` argument, so `\begin {document}`
    /// and `\begin% c\n{document}` are recognized. A `\begin` that is itself after a
    /// `%` comment on its line is ignored via [`is_latex_comment_position`] (which
    /// is escaped-`\%`-aware). Verbatim examples of `\begin{document}` are already
    /// replaced by markers before this runs, so any remaining match is real.
    fn has_real_begin_document(input: &str) -> bool {
        let mut from = 0;
        while let Some(rel) = input[from..].find(r"\begin") {
            let pos = from + rel;
            if match_env_tag(&input[pos..], r"\begin", "document").is_some()
                && !is_latex_comment_position(input, pos)
            {
                return true;
            }
            from = pos + r"\begin".len();
        }
        false
    }

    /// Reset all per-conversion state before a new top-level conversion.
    ///
    /// A converter may be reused across documents, so every input-derived field
    /// must start clean or macros, counters, citations and warnings leak into
    /// the next one. Replacing the whole `ConversionState` (rather than
    /// clearing fields individually) keeps a reused converter identical to a
    /// fresh one and resets future fields automatically.
    fn reset_conversion_state(&mut self) {
        self.state = ConversionState {
            options: self.state.options.clone(),
            ..ConversionState::default()
        };
        // Citation bookkeeping is per-document, so the reuse invariant covers it too.
        self.citations = CitationSession::default();
        self.siunitx_arg_collector = None;
        self.pending_section = None;
        self.discard_next_curly_arg = false;
        self.attachment_repairs.take();
        self.trailing_script = None;
        self.last_text_apostrophe = None;
        self.in_math_text_block = false;
        self.prose_url.clear();
        self.in_math_fragment = false;
        self.pending_tag_star = false;
        self.pending_math_tags.clear();
        self.counter_sync.reset();
    }

    fn collect_synthetic_ref_labels(&mut self) {
        for raw_key in self.counter_sync.ops.iter_ref_anchor_keys() {
            let trimmed = raw_key.trim();
            if !trimmed.is_empty() {
                self.counter_sync
                    .synthetic_ref_labels
                    .insert(sanitize_label(trimmed));
            }
        }
    }

    pub(crate) fn convert_fragment(&mut self, frag: super::engine::ops::FragmentId) -> String {
        let frag_latex = self.counter_sync.ops.fragment(frag).to_string();
        if frag_latex.is_empty() {
            return String::new();
        }
        let previous_trailing_script = self.trailing_script.take();
        let previous_text_apostrophe = self.last_text_apostrophe.take();
        let mut output = String::with_capacity(frag_latex.len().max(32));
        let restored = if matches!(self.state.mode, ConversionMode::Math) {
            let wrapped = format!("${frag_latex}$");
            let parsed = parse_latex(&wrapped, self.spec.clone());
            let prev_unpaired = std::mem::replace(
                &mut self.unpaired_delimiters,
                super::delimiters::unpaired_delimiters(&parsed.tree),
            );
            if let Some(formula_node) = parsed
                .tree
                .children()
                .find(|n| n.kind() == SyntaxKind::ItemFormula)
            {
                self.visit_node(&formula_node, &mut output);
            } else {
                self.visit_node(&parsed.tree, &mut output);
            }
            self.unpaired_delimiters = prev_unpaired;
            parsed.restore_literals(output)
        } else {
            let parsed = parse_latex(&frag_latex, self.spec.clone());
            self.visit_tree(&parsed.tree, &mut output);
            parsed.restore_literals(output)
        };
        self.trailing_script = previous_trailing_script;
        self.last_text_apostrophe = previous_text_apostrophe;
        trim_converted_arg(&restored)
    }

    /// Convert a complete LaTeX document to Typst
    pub fn convert_document(&mut self, input: &str) -> String {
        // A reused converter must start each document identical to a fresh one.
        self.reset_conversion_state();
        self.counter_sync.in_document_mode = true;

        // Shield verbatim and `\verb` first; lstlisting/minted stay for MiTeX.
        let verbatim = shield_verbatim_regions(input, true);

        // Enter preamble mode only for a real `\begin{document}`, read from shielded source.
        self.state.in_preamble = Self::has_real_begin_document(&verbatim.source);

        // Preserve raw TikZ before expansion: its punctuation is unrecoverable afterwards.
        let (tikz_protected_input, rendered_tikz_blocks) =
            shield_tikz_blocks(&verbatim.source, &verbatim.tikz_skip_ranges);

        // Preprocess: protect zero-argument commands that MiTeX would otherwise lose.
        let protected_input = protect_zero_arg_commands(&tikz_protected_input);

        // Optionally expand macros using the SOTA token-based engine
        // This correctly handles nested braces and complex macro arguments
        let expanded_input = self.preprocess_expansion(&protected_input, false);
        self.collect_synthetic_ref_labels();

        // Parse with mitex-parser
        let parsed = parse_latex(&expanded_input, self.spec.clone());

        // Convert AST to Typst with pre-allocated buffer
        let estimated_size = (expanded_input.len() as f64 * 1.5) as usize;
        let mut output = String::with_capacity(estimated_size.max(1024));

        // Walk the tree
        self.visit_tree(&parsed.tree, &mut output);

        // Pair the sized-delimiter sentinels only; full `postprocess_math` would corrupt prose.
        let output = strip_math_tag_sentinels(
            &self
                .resolve_sized_delimiter_pairs(&output)
                .replace(NONUMBER_SENTINEL, "")
                .replace(INNER_BREAK_SENTINEL, " \\ "),
        );

        // Report the backend, then resolve the markers; both before `build_document`.
        self.finalize_bibliography_diagnostics();
        let output = self.resolve_citations(&output);
        self.warn_attachment_repairs();

        // Build final document with preamble
        let mut result = parsed.restore_literals(self.build_document(output));

        // Restore TikZ only after cleanup: the markers travel as inert text.
        for (marker, rendered) in rendered_tikz_blocks {
            result = result.replace(&marker, &rendered);
        }

        // Restore shielded verbatim after TikZ, so literal bodies never re-enter a scan.
        result = verbatim.restorations.restore(result);

        // Restore protected commands
        restore_protected_commands(&result)
    }

    /// Convert an inline LaTeX fragment (such as a TikZ node label) to Typst
    /// without document preamble or TikZ re-entry.
    pub(crate) fn convert_inline_latex_fragment(input: &str) -> String {
        if input.trim().is_empty() {
            return String::new();
        }

        let mut converter = Self::with_options(L2TOptions {
            preamble: PreambleMode::None,
            expand_macros: false,
            ..L2TOptions::default()
        });
        converter.reset_conversion_state();
        converter.state.in_preamble = false;
        converter.state.push_env(EnvironmentContext::TikZ);

        let verbatim = shield_verbatim_regions(input, true);
        let protected_input = protect_zero_arg_commands(&verbatim.source);
        let parsed = parse_latex(&protected_input, converter.spec.clone());

        let mut output = String::with_capacity((protected_input.len() * 3 / 2).max(64));
        converter.visit_tree(&parsed.tree, &mut output);

        let output = strip_math_tag_sentinels(
            &converter
                .resolve_sized_delimiter_pairs(&output)
                .replace(NONUMBER_SENTINEL, "")
                .replace(INNER_BREAK_SENTINEL, " \\ "),
        );
        let output = converter.resolve_citations(&output);
        let cleaned = clean_whitespace(&output);
        let restored = parsed.restore_literals(cleaned);
        let restored = verbatim.restorations.restore(restored);
        restore_protected_commands(&restored).trim().to_string()
    }

    /// Whether `output` is currently in plain prose inside an active Typst
    /// `http://` or `https://` URL, where characters valid in `link_prefix`
    /// (`@`, `*`, `_`, `#`, `$`) must stay unescaped to avoid truncating the link.
    pub(crate) fn in_prose_url(&mut self, output: &String) -> bool {
        matches!(self.state.mode, ConversionMode::Text)
            && !self.in_math_text_block
            && self.prose_url.is_active(output)
    }

    /// Convert math-only LaTeX to Typst
    pub fn convert_math(&mut self, input: &str) -> String {
        // A math fragment has no bibliography, but the markers must still be resolved.
        self.reset_conversion_state();
        self.in_math_fragment = true;
        self.state.mode = ConversionMode::Math;
        self.state.in_preamble = false;

        // Optionally expand macros with math mode enabled
        let verbatim = shield_verbatim_regions(input, false);
        let expanded_input = self.preprocess_expansion(&verbatim.source, true);

        // Parse
        let parsed = parse_latex(&expanded_input, self.spec.clone());

        // Convert with pre-allocated buffer
        let mut output = String::with_capacity(expanded_input.len().max(256));
        self.visit_tree(&parsed.tree, &mut output);

        // Resolve citation markers BEFORE math cleanup, so `#cite(...)` is post-processed.
        let output = self.resolve_citations(&output);

        // Post-process
        let output = strip_math_tag_sentinels(
            &self
                .postprocess_math(output)
                .replace(NONUMBER_SENTINEL, "")
                .replace(INNER_BREAK_SENTINEL, " \\ "),
        );
        self.warn_attachment_repairs();
        verbatim
            .restorations
            .restore(parsed.restore_literals(output))
    }

    /// Report the repairs the math cleanup applied to `_`/`^` attachments.
    ///
    /// Reported separately because they are different events. Inserting an
    /// empty base changes nothing semantically -- it satisfies a Typst rule
    /// that LaTeX does not have -- while flattening a nested script loses a
    /// level of lowering. Neither says the source is invalid: TeX supplies an
    /// empty atom, so `$^{2}$` compiles under pdfTeX. They say what the
    /// converter changed, which for OCR input is usually a base that went
    /// missing upstream.
    fn warn_attachment_repairs(&mut self) {
        let (empty_bases, nested_collapsed) = self.attachment_repairs.take();

        if empty_bases > 0 {
            self.warn_repair(format!(
                "{empty_bases} subscript/superscript given an empty base, \
                 which Typst requires and LaTeX does not. The source is valid \
                 either way, so check whether it lost a base upstream."
            ));
        }
        if nested_collapsed > 0 {
            self.warn_repair(format!(
                "{nested_collapsed} nested subscript/superscript flattened \
                 (`x_{{_{{y}}}}` -> `x_(y)`). Typst has no equivalent, so one \
                 level of lowering is lost."
            ));
        }
    }

    /// Record a repair notice on both warning sinks.
    fn warn_repair(&mut self, message: String) {
        self.state.warnings.push(message.clone());
        self.state
            .add_warning(ConversionWarning::new(WarningKind::ParseError, message));
    }

    /// Resolve the deferred `TylaxCite{N}` markers by bibliography backend:
    /// `Manual` becomes a label reference targeting the `thebibliography`
    /// anchors, everything else keeps `#cite(...)` — including `Mixed`, whose
    /// two backends cannot be reconciled automatically.
    fn resolve_citations(&mut self, input: &str) -> String {
        let pending = std::mem::take(&mut self.citations.pending);
        if pending.is_empty() {
            return input.to_string();
        }

        let backend = self.citations.backend();
        let mut result = input.to_string();

        for (idx, group) in pending.iter().enumerate() {
            let marker = format!("\u{E010}TylaxCite{}X\u{E011}", idx);
            let replacement = match backend {
                BibBackend::Manual => self.render_manual_citation(group),
                BibBackend::External | BibBackend::Mixed | BibBackend::None => {
                    citation_to_typst(group)
                }
            };
            result = result.replace(&marker, &replacement);
        }

        result
    }

    /// Emit the once-per-document diagnostic for the bibliography backend.
    ///
    /// Separate from `resolve_citations`, which returns early when a document
    /// has no `\cite`: an external `\bibliography{refs}` is dropped without a
    /// `#bibliography(...)` whether or not anything cites it, so the warning
    /// must depend on the backend, never on the citation count.
    fn finalize_bibliography_diagnostics(&mut self) {
        match self.citations.backend() {
            // Recognized but not reproduced: without `#bibliography(...)` any `#cite` fails.
            BibBackend::External => self.warn_bibliography_backend(
                "External bibliography (`\\bibliography`/`\\addbibresource`) is not converted: \
                 no `#bibliography(...)` is emitted, so the reference list is missing and any \
                 `#cite(...)` will fail to compile. Add a Typst `#bibliography(\"refs.bib\")` \
                 manually.",
            ),
            BibBackend::Mixed => self.warn_bibliography_backend(
                "Document mixes a manual `thebibliography` with an external bibliography; \
                 citations are kept as `#cite(...)` for the external backend, which emits no \
                 `#bibliography(...)`. Verify the intended bibliography.",
            ),
            // Manual is fully reconciled; per-citation degradations come from the renderer.
            BibBackend::Manual | BibBackend::None => {}
        }
    }

    /// Render a citation against a manual `thebibliography`; forms `@key` cannot express degrade.
    fn render_manual_citation(&mut self, group: &CiteGroup) -> String {
        let keys: Vec<String> = group
            .citations
            .iter()
            .map(|c| reference_to_typst(&Reference::new(sanitize_label(&c.key))))
            .collect();
        let mut rendered = keys.join(" ");

        // Prenote is prepended once; the postnote follows the last key.
        if let Some(prefix) = group.prefix.as_deref() {
            rendered = format!("{} {}", prefix, rendered);
        }
        if let Some(suffix) = group.suffix.as_deref() {
            rendered = format!("{} [{}]", rendered, suffix);
        }

        let has_note = group.prefix.is_some() || group.suffix.is_some();
        let non_normal = group
            .citations
            .iter()
            .any(|c| c.mode != CitationMode::Normal);
        if has_note || non_normal {
            self.warn_bibliography_backend(
                "Manual-bibliography citation degraded to a label reference: author-year \
                 form or note text cannot be recovered from `thebibliography` entries.",
            );
        }

        rendered
    }

    /// Record a bibliography-backend diagnostic on both warning sinks.
    fn warn_bibliography_backend(&mut self, message: &str) {
        self.state.warnings.push(message.to_string());
        self.state
            .add_warning(ConversionWarning::new(WarningKind::ParseError, message));
    }

    /// Visit a syntax node and convert it.
    pub fn visit_node(&mut self, node: &SyntaxNode, output: &mut String) {
        let children: Vec<SyntaxElement> = node.children_with_tokens().collect();
        self.visit_elements(&children, output);
    }

    /// Visit a sequence of elements, keeping TeX declaration scopes intact.
    ///
    /// TeX declarations are emitted by mitex with their affected expression as
    /// siblings. Wrap that suffix while visiting the current group, so the style
    /// cannot leak into its parent scope.
    pub fn visit_elements(&mut self, children: &[SyntaxElement], output: &mut String) {
        let pushed = self.prose_url.enter_buffer(output);
        self.visit_elements_inner(children, output);
        self.prose_url.exit_buffer(pushed);
    }

    fn visit_elements_inner(&mut self, children: &[SyntaxElement], output: &mut String) {
        let mut index = 0;
        while index < children.len() {
            let child = &children[index];
            let style = if matches!(self.state.mode, ConversionMode::Math) {
                if is_command_named(child, "displaystyle") {
                    Some("display")
                } else if is_command_named(child, "textstyle") {
                    Some("inline")
                } else if is_command_named(child, "cal") {
                    // Plain TeX's `\cal` is a declaration, not an
                    // argument-taking `\mathcal{...}`: it applies through the
                    // enclosing group, or the rest of an ungrouped formula.
                    Some("cal")
                } else {
                    None
                }
            } else {
                None
            };

            if let Some(style) = style {
                // An alignment cell is a TeX group, so the declaration ends at
                // the next `&` or `\\`, not at the end of the environment.
                let end = children[index + 1..]
                    .iter()
                    .position(|c| {
                        matches!(
                            c.kind(),
                            SyntaxKind::ItemNewLine | SyntaxKind::TokenAmpersand
                        ) || is_command_named(c, "cr")
                    })
                    .map_or(children.len(), |offset| index + 1 + offset);
                let mut styled_content = String::new();
                self.trailing_script = None;
                self.last_text_apostrophe = None;
                self.visit_elements(&children[index + 1..end], &mut styled_content);
                self.trailing_script = None;
                self.last_text_apostrophe = None;
                // The content is a call argument, so a top-level `,` or `;`
                // must not split it: `\displaystyle m=0,u\ne0;`.
                let styled_content = protect_top_level_comma(styled_content.trim());
                if !styled_content.is_empty() {
                    let _ = write!(output, "{}({})", style, styled_content);
                }
                index = end;
                continue;
            }

            self.visit_element(child.clone(), output);
            index += 1;
        }
    }

    /// Consume the curly sibling argument of a bibliography command whose argument was not
    /// attached by MiTeX. Whitespace/comments between the command and `{...}` are transparent.
    fn handle_pending_discard_curly_arg(&mut self, elem: &SyntaxElement) -> bool {
        if !self.discard_next_curly_arg {
            return false;
        }
        match elem.kind() {
            SyntaxKind::TokenWhiteSpace
            | SyntaxKind::TokenLineBreak
            | SyntaxKind::TokenComment
            | SyntaxKind::ItemBlockComment => true,
            SyntaxKind::ItemCurly => {
                self.discard_next_curly_arg = false;
                true
            }
            _ => {
                self.discard_next_curly_arg = false;
                false
            }
        }
    }

    fn handle_pending_citation(&mut self, elem: SyntaxElement, output: &mut String) -> bool {
        let Some(mut pending) = self.state.pending_citation.take() else {
            return false;
        };

        match elem.kind() {
            SyntaxKind::TokenWhiteSpace | SyntaxKind::TokenLineBreak
                if pending.collecting_optional =>
            {
                if !pending.current_optional_raw.ends_with(' ') {
                    pending.current_optional_raw.push(' ');
                }
                self.state.pending_citation = Some(pending);
                true
            }
            SyntaxKind::TokenWhiteSpace | SyntaxKind::TokenLineBreak => {
                self.state.pending_citation = Some(pending);
                true
            }
            SyntaxKind::TokenAsterisk => {
                self.state.pending_citation = Some(pending);
                true
            }
            SyntaxKind::TokenLBracket if !pending.collecting_optional => {
                pending.collecting_optional = true;
                pending.current_optional_raw.clear();
                self.state.pending_citation = Some(pending);
                true
            }
            SyntaxKind::TokenRBracket if pending.collecting_optional => {
                pending
                    .optional_args
                    .push(pending.current_optional_raw.trim().to_string());
                pending.current_optional_raw.clear();
                pending.collecting_optional = false;
                self.state.pending_citation = Some(pending);
                true
            }
            SyntaxKind::ItemCurly if !pending.collecting_optional => {
                if let SyntaxElement::Node(node) = elem {
                    super::markup::emit_pending_citation_from_curly(
                        &node,
                        pending,
                        &mut self.citations.pending,
                        output,
                    );
                    return true;
                }
                self.state.pending_citation = Some(pending);
                false
            }
            _ if pending.collecting_optional => {
                match &elem {
                    SyntaxElement::Node(node) => pending
                        .current_optional_raw
                        .push_str(&node.text().to_string()),
                    SyntaxElement::Token(token) => {
                        pending.current_optional_raw.push_str(token.text())
                    }
                }
                self.state.pending_citation = Some(pending);
                true
            }
            _ => {
                self.state.pending_citation = Some(pending);
                false
            }
        }
    }

    /// Take the title group following a starred sectioning command and emit
    /// the heading. TeX skips whitespace AND `%` comments before the argument
    /// it scans for, so `\section* % note\n{Title}` is `\section*{Title}`.
    fn handle_pending_section(&mut self, elem: SyntaxElement, output: &mut String) -> bool {
        let Some(pending) = self.pending_section.take() else {
            return false;
        };

        match elem.kind() {
            SyntaxKind::TokenWhiteSpace
            | SyntaxKind::TokenLineBreak
            | SyntaxKind::TokenComment
            | SyntaxKind::ItemBlockComment
            | SyntaxKind::TokenAsterisk => {
                self.pending_section = Some(pending);
                true
            }
            SyntaxKind::ItemCurly => {
                if let SyntaxElement::Node(node) = elem {
                    // Convert the title so markup inside it is translated, not copied.
                    let body: Vec<SyntaxElement> = node
                        .children_with_tokens()
                        .filter(|child| {
                            !matches!(
                                child.kind(),
                                SyntaxKind::TokenLBrace | SyntaxKind::TokenRBrace
                            )
                        })
                        .collect();
                    let mut title = String::new();
                    self.trailing_script = None;
                    self.last_text_apostrophe = None;
                    self.visit_elements(&body, &mut title);
                    self.trailing_script = None;
                    self.last_text_apostrophe = None;
                    super::counter_sync::flush_pending_heading_counter_sync(self, output);
                    super::markup::emit_starred_section(pending, title.trim(), output);
                    return true;
                }
                self.pending_section = Some(pending);
                false
            }
            // No title group follows (`\section*` alone): emit nothing rather than invent it.
            _ => false,
        }
    }

    fn handle_pending_reference(&mut self, elem: SyntaxElement, output: &mut String) -> bool {
        let Some(pending) = self.state.pending_reference.take() else {
            return false;
        };

        match elem.kind() {
            SyntaxKind::TokenWhiteSpace
            | SyntaxKind::TokenLineBreak
            | SyntaxKind::TokenAsterisk => {
                self.state.pending_reference = Some(pending);
                true
            }
            SyntaxKind::ItemCurly => {
                if let SyntaxElement::Node(node) = elem {
                    if self.counter_sync.in_document_mode && pending.ref_type == ReferenceType::Page
                    {
                        let label = sanitize_label(
                            &crate::core::latex2typst::utils::extract_curly_inner_content(&node),
                        );
                        let _ = write!(
                            output,
                            "#_tylax_pageref({})",
                            crate::features::refs::typst_label(&label)
                        );
                    } else {
                        super::markup::emit_pending_reference_from_curly(&node, pending, output);
                    }
                    return true;
                }
                self.state.pending_reference = Some(pending);
                false
            }
            _ => {
                self.state.pending_reference = Some(pending);
                false
            }
        }
    }

    /// Consume the curly-sibling arguments of a pending siunitx command.
    fn handle_pending_siunitx(&mut self, elem: SyntaxElement, output: &mut String) -> bool {
        let Some(mut pending) = self.siunitx_arg_collector.take() else {
            return false;
        };

        if pending.optional_bracket_depth > 0 {
            match elem.kind() {
                SyntaxKind::TokenLBracket => pending.optional_bracket_depth += 1,
                SyntaxKind::TokenRBracket => pending.optional_bracket_depth -= 1,
                _ => {}
            }
            self.siunitx_arg_collector = Some(pending);
            return true;
        }

        match elem.kind() {
            // Whitespace and TeX comments are transparent to argument collection.
            SyntaxKind::TokenWhiteSpace
            | SyntaxKind::TokenLineBreak
            | SyntaxKind::TokenComment
            | SyntaxKind::ItemBlockComment => {
                self.siunitx_arg_collector = Some(pending);
                true
            }
            SyntaxKind::TokenLBracket => {
                pending.optional_bracket_depth = 1;
                self.siunitx_arg_collector = Some(pending);
                true
            }
            // siunitx allows a key-value configuration; Typst has none, so skip it.
            SyntaxKind::ItemBracket => {
                self.siunitx_arg_collector = Some(pending);
                true
            }
            // mitex may wrap the same optional bracket in a `ClauseArgument`.
            SyntaxKind::ClauseArgument
                if elem.as_node().is_some_and(|node| {
                    node.children()
                        .any(|child| child.kind() == SyntaxKind::ItemBracket)
                }) =>
            {
                self.siunitx_arg_collector = Some(pending);
                true
            }
            SyntaxKind::ItemCurly => {
                if let SyntaxElement::Node(node) = &elem {
                    let raw = super::utils::extract_curly_inner_content(node);
                    pending.args.push(raw);
                    if pending.args.len() >= pending.needed {
                        super::markup::emit_siunitx(self, &pending, output);
                    } else {
                        self.siunitx_arg_collector = Some(pending);
                    }
                    return true;
                }
                // Not a node: flush what we have and let the element fall through.
                super::markup::emit_siunitx(self, &pending, output);
                false
            }
            // A non-group element means arguments are missing; flush and handle it.
            _ => {
                super::markup::emit_siunitx(self, &pending, output);
                false
            }
        }
    }

    pub(crate) fn handle_pending_footnotetext(
        &mut self,
        elem: SyntaxElement,
        output: &mut String,
    ) -> bool {
        let Some(mut pending) = self.counter_sync.pending_footnotetext.take() else {
            return false;
        };

        match elem.kind() {
            SyntaxKind::TokenWhiteSpace
            | SyntaxKind::TokenLineBreak
            | SyntaxKind::TokenComment
            | SyntaxKind::ItemBlockComment => {
                self.counter_sync.pending_footnotetext = Some(pending);
                true
            }
            SyntaxKind::ItemBracket => {
                if let SyntaxElement::Node(ref node) = elem {
                    if !matches!(
                        pending.spec,
                        super::counter_sync::PendingFootnotetextSpec::ExplicitFragment(_)
                    ) {
                        pending.spec = super::counter_sync::PendingFootnotetextSpec::RawOptional {
                            num: extract_arg_content(node).trim().to_string(),
                            is_typst_content: false,
                        };
                    }
                }
                self.counter_sync.pending_footnotetext = Some(pending);
                true
            }
            SyntaxKind::ClauseArgument
                if elem.as_node().is_some_and(|node| {
                    node.children()
                        .any(|child| child.kind() == SyntaxKind::ItemBracket)
                }) =>
            {
                if let SyntaxElement::Node(ref node) = elem {
                    if !matches!(
                        pending.spec,
                        super::counter_sync::PendingFootnotetextSpec::ExplicitFragment(_)
                    ) {
                        pending.spec = super::counter_sync::PendingFootnotetextSpec::RawOptional {
                            num: extract_arg_content(node).trim().to_string(),
                            is_typst_content: false,
                        };
                    }
                }
                self.counter_sync.pending_footnotetext = Some(pending);
                true
            }
            SyntaxKind::ItemCurly => {
                if let SyntaxElement::Node(node) = elem {
                    if self.counter_sync.footnote_depth > 0 {
                        super::markup::emit_discarded_node_side_effects(self, &node, output);
                        return true;
                    }
                    let body: Vec<SyntaxElement> = node
                        .children_with_tokens()
                        .filter(|child| {
                            !matches!(
                                child.kind(),
                                SyntaxKind::TokenLBrace | SyntaxKind::TokenRBrace
                            )
                        })
                        .collect();
                    let saved_fmt = self.counter_sync.footnote_format.clone();
                    let mut content = String::new();
                    self.trailing_script = None;
                    self.last_text_apostrophe = None;
                    self.counter_sync.footnote_depth += 1;
                    self.visit_elements(&body, &mut content);
                    self.counter_sync.footnote_depth =
                        self.counter_sync.footnote_depth.saturating_sub(1);
                    self.counter_sync.footnote_format = saved_fmt;
                    self.trailing_script = None;
                    self.last_text_apostrophe = None;
                    let trimmed = trim_converted_arg(&content);
                    super::markup::emit_footnotetext(self, pending.spec, &trimmed, output);
                    return true;
                }
                false
            }
            _ => false,
        }
    }

    /// Visit a syntax element (node or token)
    pub fn visit_element(&mut self, elem: SyntaxElement, output: &mut String) {
        let pushed = self.prose_url.enter_buffer(output);
        self.visit_element_inner(elem, output);
        self.prose_url.exit_buffer(pushed);
    }

    fn visit_element_inner(&mut self, elem: SyntaxElement, output: &mut String) {
        use SyntaxKind::*;

        if self.handle_pending_discard_curly_arg(&elem)
            || self.handle_pending_citation(elem.clone(), output)
            || self.handle_pending_reference(elem.clone(), output)
            || self.handle_pending_section(elem.clone(), output)
            || self.handle_pending_siunitx(elem.clone(), output)
            || self.handle_pending_footnotetext(elem.clone(), output)
        {
            self.counter_sync.after_top_level_list = false;
            self.trailing_script = None;
            return;
        }

        if self.state.suppress_next_space && !matches!(elem.kind(), SyntaxKind::TokenWhiteSpace) {
            self.state.suppress_next_space = false;
        }

        let preserves_trailing_script = matches!(
            elem.kind(),
            ScopeRoot
                | ItemText
                | ClauseArgument
                | ItemCurly
                | ItemAttachComponent
                | ItemCmd
                | TokenCommandSym
                | TokenApostrophe
                | TokenWhiteSpace
                | TokenLineBreak
                | TokenComment
                | ItemBlockComment
        );
        if !preserves_trailing_script {
            self.trailing_script = None;
        }

        let preserves_after_top_level_list = matches!(
            elem.kind(),
            ScopeRoot
                | ItemText
                | ItemParen
                | ClauseArgument
                | ItemCurly
                | ItemCmd
                | ItemEnv
                | TokenWhiteSpace
                | TokenLineBreak
                | TokenComment
                | ItemBlockComment
                | TokenLBrace
                | TokenRBrace
                | TokenDollar
                | TokenBeginMath
                | TokenEndMath
                | ClauseCommandName
                | ItemBegin
                | ItemEnd
                | ItemBracket
        );
        if !self.state.in_preamble && !preserves_after_top_level_list {
            self.counter_sync.after_top_level_list = false;
        }

        match elem.kind() {
            // Handle errors gracefully
            TokenError => {
                let text = match &elem {
                    SyntaxElement::Node(n) => n.text().to_string(),
                    SyntaxElement::Token(t) => t.text().to_string(),
                };
                self.state.warnings.push(format!("Parse error: {}", text));
                let _ = write!(output, "/* LaTeX Error: {} */", text.replace("*/", "* /"));
            }

            // Root - always recurse
            ScopeRoot => {
                if let SyntaxElement::Node(n) = elem {
                    self.visit_node(&n, output);
                }
            }

            // Containers - only output content after preamble
            ItemText | ItemParen | ClauseArgument => {
                if self.state.in_preamble {
                    if let SyntaxElement::Node(n) = elem {
                        let mut dummy = String::new();
                        self.trailing_script = None;
                        self.last_text_apostrophe = None;
                        self.visit_node(&n, &mut dummy);
                        self.trailing_script = None;
                        self.last_text_apostrophe = None;
                    }
                } else if let SyntaxElement::Node(n) = elem {
                    self.visit_node(&n, output);
                }
            }

            // Math formula
            ItemFormula => {
                super::math::convert_formula(self, elem, output);
                self.trailing_script = None;
            }

            // Curly group
            ItemCurly => {
                if self.state.in_preamble {
                    return;
                }
                super::math::convert_curly(self, elem, output);
            }

            // Left/Right delimiters
            ItemLR | ClauseLR => {
                super::math::convert_lr(self, elem, output);
                self.trailing_script = None;
            }

            // Attachment (subscript/superscript)
            ItemAttachComponent => {
                super::math::convert_attachment(self, elem, output);
            }

            // Command
            ItemCmd => {
                let saved = self.trailing_script.take();
                let before_len = output.len();
                let keep_after_list =
                    is_command_named(&elem, "par") || is_command_named(&elem, "tylaxop");
                super::markup::convert_command(self, elem, output);
                if self.counter_sync.after_top_level_list
                    && !keep_after_list
                    && output.len() > before_len
                {
                    self.counter_sync.after_top_level_list = false;
                }
                let has_pending = self.state.pending_op.is_some()
                    || self.state.pending_citation.is_some()
                    || self.state.pending_reference.is_some()
                    || self.pending_section.is_some()
                    || self.pending_tag_star
                    || self.siunitx_arg_collector.is_some();
                self.trailing_script = if output.len() == before_len && !has_pending {
                    saved
                } else {
                    None
                };
            }

            // Environment
            ItemEnv => {
                super::environment::convert_environment(self, elem, output);
                self.trailing_script = None;
            }

            // Plain word
            TokenWord => {
                if self.state.in_preamble {
                    return;
                }
                if let SyntaxElement::Token(t) = elem {
                    let text = t.text();
                    if matches!(self.state.mode, ConversionMode::Math) {
                        push_math_atoms(text, output);
                    } else if self.in_math_text_block {
                        push_escaped_typst_text(text, output);
                    } else {
                        push_text_word(text, output);
                    }
                }
            }

            // Whitespace
            TokenWhiteSpace => {
                if let SyntaxElement::Token(t) = elem {
                    if self.state.suppress_next_space
                        || (self.counter_sync.after_top_level_list && output.ends_with('\n'))
                    {
                        self.state.suppress_next_space = false;
                    } else {
                        output.push_str(t.text());
                    }
                }
            }

            // Line break
            TokenLineBreak => {
                if let SyntaxElement::Token(t) = elem {
                    output.push_str(t.text());
                    for _ in 0..self.state.indent {
                        output.push(' ');
                    }
                } else {
                    output.push('\n');
                }
            }

            // Newline command \\
            ItemNewLine => self.push_row_break(output),

            // Ampersand (column separator)
            TokenAmpersand => match self.state.current_env() {
                EnvironmentContext::Matrix => output.push_str("zws, "),
                EnvironmentContext::Cases => output.push_str("& "),
                EnvironmentContext::Align => output.push_str("& "),
                EnvironmentContext::Tabular | EnvironmentContext::Table => {
                    output.push_str("|||CELL|||")
                }
                _ => output.push('&'),
            },

            // Special characters
            TokenTilde => {
                if matches!(self.state.mode, ConversionMode::Math) {
                    output.push_str("space.nobreak ");
                } else {
                    output.push(' ');
                }
            }
            TokenHash => {
                if self.in_prose_url(output) {
                    output.push('#');
                } else {
                    output.push_str("\\#");
                }
            }
            TokenUnderscore => {
                if matches!(self.state.mode, ConversionMode::Math) || self.in_prose_url(output) {
                    output.push('_');
                } else {
                    output.push_str("\\_");
                }
            }
            TokenCaret => {
                if matches!(self.state.mode, ConversionMode::Math) {
                    output.push('^');
                } else {
                    output.push_str("\\^");
                }
            }
            TokenApostrophe => {
                // Typst attaches primes only to the token right before them:
                // `x '^(2)` is `x` followed by primes on an empty base.
                if matches!(self.state.mode, ConversionMode::Math) {
                    self.last_text_apostrophe = None;
                    let base = output.trim_end();
                    // Keep the space of a `\ ` line break, or `\'` becomes an escape.
                    if !ends_with_unescaped_backslash(base) {
                        let base_len = base.len();
                        output.truncate(base_len);
                        self.prose_url.on_output_truncated(output, base_len);
                    }
                    // In `j_(1)'` Typst primes the subscript, drawing "(1)′";
                    // `j'_(1)` primes the base, as LaTeX's `j_1'` does.
                    if let Some(script) = self.trailing_script {
                        if script.end == output.len()
                            && script.start < script.end
                            && output.is_char_boundary(script.start)
                        {
                            let base_end = output[..script.start].trim_end().len();
                            if base_end > 0 && can_attach_prime(&output[..base_end]) {
                                output.replace_range(base_end..script.start, "'");
                                self.prose_url.on_output_truncated(output, base_end);
                                self.trailing_script = Some(TrailingScript {
                                    start: base_end + 1,
                                    end: output.len(),
                                });
                                return;
                            }
                        }
                    }
                    self.trailing_script = None;
                    output.push('\'');
                } else if !self.in_math_text_block {
                    self.trailing_script = None;
                    let range = elem.text_range();
                    if self.in_prose_url(output) {
                        output.push('\'');
                        self.last_text_apostrophe = None;
                    } else if self.last_text_apostrophe
                        == Some((output.len(), u32::from(range.start())))
                        && output.ends_with('\'')
                    {
                        output.pop();
                        output.push('\u{201D}');
                        self.prose_url.note_non_url_tail(output);
                        self.last_text_apostrophe = None;
                    } else {
                        output.push('\'');
                        self.last_text_apostrophe = Some((output.len(), u32::from(range.end())));
                    }
                } else {
                    self.trailing_script = None;
                    self.last_text_apostrophe = None;
                    output.push('\'');
                }
            }
            // A comma in a `cases` row or a matrix cell would separate cells, and
            // a semicolon would end the row.
            TokenComma | TokenSemicolon => {
                if matches!(
                    self.state.current_env(),
                    EnvironmentContext::Cases | EnvironmentContext::Matrix
                ) {
                    let had_ws = output.ends_with(char::is_whitespace);
                    while output.ends_with(char::is_whitespace) {
                        output.pop();
                    }
                    self.prose_url.on_output_truncated(output, output.len());
                    if had_ws && ends_with_unescaped_backslash(output) {
                        // Preserve the space after a Typst forced line break `\`.
                        output.push(' ');
                    }
                    output.push('\\');
                }
                output.push_str(&elem.to_string());
            }
            TokenSlash => {
                if matches!(self.state.mode, ConversionMode::Math)
                    || (!self.in_math_text_block && slash_is_between_mathy(elem))
                {
                    while output.ends_with(char::is_whitespace) {
                        output.pop();
                    }
                    output.push_str(" slash ");
                    self.prose_url.note_non_url_tail(output);
                    self.state.suppress_next_space = true;
                } else if self.in_math_text_block {
                    push_escaped_typst_text("/", output);
                } else if output.ends_with('/') {
                    self.prose_url.push_prose_slash(output);
                } else {
                    output.push('/');
                }
            }
            TokenAsterisk => {
                if let Some(ref mut op) = self.state.pending_op {
                    op.is_limits = true;
                    return;
                }
                if matches!(self.state.mode, ConversionMode::Math) || self.in_prose_url(output) {
                    output.push('*');
                } else {
                    output.push_str("\\*");
                }
            }
            TokenAtSign => {
                if self.state.in_preamble {
                    return;
                }
                // `@` starts a reference in Typst markup, as in jane@example.com
                if matches!(self.state.mode, ConversionMode::Math) || self.in_prose_url(output) {
                    output.push('@');
                } else {
                    output.push_str("\\@");
                }
            }
            // A bare `"` would open a Typst string in math.
            TokenDitto if matches!(self.state.mode, ConversionMode::Math) => {
                output.push_str("\\\"")
            }
            TokenDitto => output.push('"'),
            // Brackets here are literal text: a real optional argument is consumed by the grammar.
            TokenLBracket | TokenRBracket if self.state.in_preamble => {}
            TokenLParen | TokenRParen | TokenLBracket | TokenRBracket => {
                let escape_bracket = self.in_math_text_block
                    && matches!(self.state.mode, ConversionMode::Text)
                    && matches!(elem.kind(), TokenLBracket | TokenRBracket);
                if self.is_unpaired_delimiter(&elem) || escape_bracket {
                    output.push('\\');
                }
                output.push_str(&elem.to_string());
            }

            // Ignore these
            TokenLBrace | TokenRBrace | TokenDollar | TokenBeginMath | TokenEndMath
            | TokenComment | ItemBlockComment | ClauseCommandName | ItemBegin | ItemEnd
            | ItemBracket => {}

            // Command symbol
            TokenCommandSym => {
                let saved = self.trailing_script.take();
                let before_len = output.len();
                super::markup::convert_command_sym(self, elem, output);
                self.trailing_script = if output.len() == before_len {
                    saved
                } else {
                    None
                };
            }

            // Typst code passthrough
            ItemTypstCode => {
                if let SyntaxElement::Node(n) = elem {
                    output.push_str(&n.text().to_string());
                }
            }
        }
    }

    // ============================================================
    // Argument extraction helpers
    // ============================================================

    /// Get a required argument from a command (raw text, strips braces)
    pub fn get_required_arg(&self, cmd: &CmdItem, index: usize) -> Option<String> {
        let mut required_count = 0;
        for child in cmd.syntax().children() {
            if is_required_clause(&child) {
                if required_count == index {
                    return Some(extract_arg_content(&child));
                }
                required_count += 1;
            }
        }
        None
    }

    /// `get_required_arg` with the edge spaces kept, for a text argument.
    pub fn get_required_text_arg(&self, cmd: &CmdItem, index: usize) -> Option<String> {
        cmd.syntax()
            .children()
            .filter(is_required_clause)
            .nth(index)
            .map(|child| extract_arg_content_untrimmed(&child))
    }

    /// Get a required argument preserving inner braces
    pub fn get_required_arg_with_braces(&self, cmd: &CmdItem, index: usize) -> Option<String> {
        let mut required_count = 0;
        for child in cmd.syntax().children() {
            if is_required_clause(&child) {
                if required_count == index {
                    return Some(extract_arg_content_with_braces(&child));
                }
                required_count += 1;
            }
        }
        None
    }

    /// Get an optional argument from a command
    pub fn get_optional_arg(&self, cmd: &CmdItem, index: usize) -> Option<String> {
        let mut optional_count = 0;
        for child in cmd.syntax().children() {
            if child.kind() == SyntaxKind::ClauseArgument {
                let is_bracket = child
                    .children()
                    .any(|c| c.kind() == SyntaxKind::ItemBracket);
                if is_bracket {
                    if optional_count == index {
                        return Some(extract_arg_content(&child));
                    }
                    optional_count += 1;
                }
            }
        }
        None
    }

    /// Get an optional argument preserving inner braces (for typed `\tylaxop{...}` handle detection).
    pub fn get_optional_arg_with_braces(&self, cmd: &CmdItem, index: usize) -> Option<String> {
        let mut optional_count = 0;
        for child in cmd.syntax().children() {
            if child.kind() == SyntaxKind::ClauseArgument {
                let is_bracket = child
                    .children()
                    .any(|c| c.kind() == SyntaxKind::ItemBracket);
                if is_bracket {
                    if optional_count == index {
                        return Some(extract_arg_content_with_braces(&child));
                    }
                    optional_count += 1;
                }
            }
        }
        None
    }

    /// Recursively convert an optional `[...]` argument (bracket-clause analogue
    /// of [`Self::convert_required_arg`]). Unlike [`Self::get_optional_arg`],
    /// which returns raw brace-stripped text and mangles `\textbf{X}` into
    /// `\textbfX`, this handles embedded math/commands — e.g. `\item[$O(n)$]`.
    pub fn convert_optional_arg(&mut self, cmd: &CmdItem, index: usize) -> Option<String> {
        let mut optional_count = 0;
        for child in cmd.syntax().children() {
            if child.kind() != SyntaxKind::ClauseArgument {
                continue;
            }
            let Some(bracket) = child
                .children()
                .find(|c| c.kind() == SyntaxKind::ItemBracket)
            else {
                continue;
            };
            if optional_count == index {
                let mut output = String::new();
                let content: Vec<_> = bracket
                    .children_with_tokens()
                    .filter(|element| {
                        !matches!(
                            element.kind(),
                            SyntaxKind::TokenLBracket | SyntaxKind::TokenRBracket
                        )
                    })
                    .collect();
                let previous_trailing_script = self.trailing_script.take();
                let previous_text_apostrophe = self.last_text_apostrophe.take();
                self.visit_elements(&content, &mut output);
                self.trailing_script = previous_trailing_script;
                self.last_text_apostrophe = previous_text_apostrophe;
                return Some(trim_converted_arg(&output));
            }
            optional_count += 1;
        }
        None
    }

    /// Convert a required argument - recursively processes the content.
    ///
    /// Handles both braced (`{...}`) and unbraced single-token arguments. Empty
    /// groups are padded with a zero-width space by `visit_element`, keeping the
    /// surrounding Typst construct valid (e.g. `frac(zws, zws)` instead of the
    /// invalid `frac(,)`).
    pub fn convert_required_arg(&mut self, cmd: &CmdItem, index: usize) -> Option<String> {
        let mut required_count = 0;
        for child in cmd.syntax().children() {
            if is_required_clause(&child) {
                if required_count == index {
                    let mut output = String::new();
                    let content: Vec<_> = child
                        .children_with_tokens()
                        .filter(|element| {
                            !matches!(
                                element.kind(),
                                SyntaxKind::TokenLBrace
                                    | SyntaxKind::TokenRBrace
                                    | SyntaxKind::TokenLBracket
                                    | SyntaxKind::TokenRBracket
                            )
                        })
                        .collect();
                    let previous_trailing_script = self.trailing_script.take();
                    let previous_text_apostrophe = self.last_text_apostrophe.take();
                    self.visit_elements(&content, &mut output);
                    self.trailing_script = previous_trailing_script;
                    self.last_text_apostrophe = previous_text_apostrophe;
                    return Some(trim_converted_arg(&output));
                }
                required_count += 1;
            }
        }
        None
    }

    /// Convert a required argument as MATH content whatever the surrounding
    /// mode: accents and roots always take a math expression. On the document
    /// path `\overrightarrow{PC}` would otherwise emit `arrow(PC)`, a single
    /// Typst variable that fails to compile, not `arrow(P C)` (issue #35).
    /// The result is a function argument, so a top-level comma is escaped:
    /// `\frac{a , b}{c}` gave `frac(a, b, c)`.
    pub fn convert_required_math_arg(&mut self, cmd: &CmdItem, index: usize) -> Option<String> {
        self.convert_required_math_content(cmd, index)
            .map(|arg| protect_top_level_comma(&arg))
    }

    /// [`Self::convert_required_math_arg`] for content emitted outside a call.
    pub fn convert_required_math_content(&mut self, cmd: &CmdItem, index: usize) -> Option<String> {
        let previous_mode = self.state.mode;
        self.state.mode = ConversionMode::Math;
        let converted = self.convert_required_arg(cmd, index);
        self.state.mode = previous_mode;
        converted
    }

    /// Get a required argument from a command and convert it to Typst
    pub fn get_converted_required_arg(&mut self, cmd: &CmdItem, index: usize) -> Option<String> {
        let raw_text = self.get_required_arg_with_braces(cmd, index)?;
        if self.counter_sync.ops.contains_handle_in(&raw_text) {
            return self.convert_required_arg(cmd, index);
        }
        Some(convert_caption_text(&raw_text))
    }

    /// Get optional argument from an environment
    pub fn get_env_optional_arg(&self, node: &SyntaxNode) -> Option<String> {
        env_header_args(node)
            .into_iter()
            .find(|arg| arg.optional)
            .map(|arg| arg.content)
    }

    /// The n-th OPTIONAL argument of the environment header, in source order.
    ///
    /// `\begin{minipage}[pos][height][inner-pos]{width}` has three, so a single
    /// "the optional argument" accessor cannot describe it.
    pub fn get_env_optional_arg_at(&self, node: &SyntaxNode, index: usize) -> Option<String> {
        env_header_args(node)
            .into_iter()
            .filter(|arg| arg.optional)
            .nth(index)
            .map(|arg| arg.content)
    }

    /// Get a required argument from an environment
    pub fn get_env_required_arg(&self, node: &SyntaxNode, index: usize) -> Option<String> {
        env_header_args(node)
            .into_iter()
            .filter(|arg| !arg.optional)
            .nth(index)
            .map(|arg| arg.content)
    }

    /// Extract raw op-stripped argument for metadata (title, author, date).
    pub(crate) fn extract_metadata_raw(&self, cmd: &CmdItem) -> Option<String> {
        self.get_required_arg_with_braces(cmd, 0)
            .map(|raw| self.counter_sync.ops.strip_handles_in_str(&raw))
    }

    /// Extract and convert argument for metadata (title, author, date)
    pub fn extract_metadata_arg(&mut self, cmd: &CmdItem) -> Option<String> {
        let raw = self.extract_metadata_raw(cmd)?;
        let mut fnsym = 0usize;
        let (rendered, _) = super::utils::convert_metadata_text(&raw, &mut fnsym);
        Some(rendered.trim().to_string())
    }

    /// Extract inner content of a curly/bracket node, skipping its braces
    pub fn extract_curly_inner_content(&self, node: &SyntaxNode) -> String {
        extract_curly_inner_content(node)
    }

    // ============================================================
    // Math post-processing
    // ============================================================

    /// Write a `\\` (or plain TeX's `\cr`) row break for the current environment.
    pub(crate) fn push_row_break(&self, output: &mut String) {
        match self.state.current_env() {
            EnvironmentContext::Matrix => output.push_str("zws ;"),
            EnvironmentContext::Cases => output.push_str(", "),
            EnvironmentContext::Align | EnvironmentContext::Equation => {
                output.push_str(" \\ ");
            }
            EnvironmentContext::Tabular => output.push_str("|||ROW|||"),
            _ => output.push_str("\\ "),
        }
    }

    /// Post-process math output without stripping trailing line breaks.
    pub(crate) fn postprocess_math_raw(&self, input: String) -> String {
        let mut result = input;

        result = self.fix_operatorname(&result);
        result = self.fix_blackboard_bold(&result);
        result = self.fix_empty_accent_args(&result);

        result = self.fix_symbol_spacing(&result);

        while result.contains("  ") {
            result = result.replace("  ", " ");
        }

        result = result.replace(" ,", ",");
        result = result.replace("( ", "(");
        result = result.replace(" )", ")");
        result = result.replace(" ^", "^");
        result = result.replace(" _", "_");

        result = self.resolve_sized_delimiter_pairs(&result);

        // Rewrite `\left\{ ... \right.` (`lr({ ... )`) into Typst `cases(...)`.
        result = self.fix_left_brace_cases(&result);

        // Repair base-less `_`/`^` attachments now that spacing is canonical
        // (`(_(` and leading `^(` are literal). Typst rejects these otherwise.
        self.fix_baseless_attachment(&result)
    }

    /// Post-process math output
    pub fn postprocess_math(&self, input: String) -> String {
        let result = self.postprocess_math_raw(input);
        strip_trailing_line_breaks(&result).to_string()
    }

    /// Clean up math spacing without stripping trailing line breaks.
    pub(crate) fn cleanup_math_spacing_raw(&self, input: &str) -> String {
        let mut result = input.to_string();

        while result.contains("  ") {
            result = result.replace("  ", " ");
        }

        result = result.replace(" ,", ",");
        result = result.replace("( ", "(");
        result = result.replace(" )", ")");
        // Only glue a lone identifier/number to a following `(`/`[` (function
        // application like `f (x)` -> `f(x)`). We must NOT strip the space after
        // a multi-letter symbol name: in Typst math `tilde (b)` (relation `~`
        // on a group) and `tilde(b)` (the `tilde` accent call) mean different
        // things, so the space in front of `(` is significant there (issue #34).
        result = glue_lone_identifier_calls(&result);
        result = result.replace(" ^", "^");
        result = result.replace(" _", "_");

        result = self.resolve_sized_delimiter_pairs(&result);

        // Rewrite `\left\{ ... \right.` and repair base-less `_`/`^` attachments
        // (see `postprocess_math`); the inline `$...$` path flows through here.
        result = self.fix_left_brace_cases(&result);
        self.fix_baseless_attachment(&result)
    }

    /// Clean up math spacing
    pub fn cleanup_math_spacing(&self, input: &str) -> String {
        let result = self.cleanup_math_spacing_raw(input);
        strip_trailing_line_breaks(&result).to_string()
    }

    /// Turn matched `\big|`/`\big\|` pairs into `abs(...)`/`norm(...)`. Only
    /// sized delimiters carry markers, so ordinary bars are untouched and a
    /// delimiterless matrix stays a determinant.
    fn resolve_sized_delimiter_pairs(&self, input: &str) -> String {
        let single = resolve_sized_delimiter_pair(input, SIZED_BAR_SENTINEL, "abs", "bar.v ", "|");
        resolve_sized_delimiter_pair(
            &single,
            SIZED_DOUBLE_BAR_SENTINEL,
            "norm",
            "bar.v.double ",
            "‖",
        )
    }

    /// Fix missing spaces before Typst symbol names.
    ///
    /// When a non-letter character (digit, `/`, `)`, `]`, etc.) is immediately followed
    /// by a Typst symbol name (e.g., `angle.l`, `pi`, `theta`), insert a space.
    pub fn fix_symbol_spacing(&self, input: &str) -> String {
        // Common Typst symbol prefixes that need space separation
        // These are symbols that often appear after expressions without spaces
        static SYMBOL_PREFIXES: &[&str] = &[
            "chevron.l",
            "chevron.r",
            "floor.l",
            "floor.r",
            "ceil.l",
            "ceil.r",
            "bracket.l",
            "bracket.r",
            "paren.l",
            "paren.r",
            "alpha",
            "beta",
            "gamma",
            "delta",
            "epsilon",
            "zeta",
            "eta",
            "theta",
            "iota",
            "kappa",
            "lambda",
            "mu",
            "nu",
            "xi",
            "omicron",
            "pi",
            "rho",
            "sigma",
            "tau",
            "upsilon",
            "phi",
            "chi",
            "psi",
            "omega",
            "Alpha",
            "Beta",
            "Gamma",
            "Delta",
            "Epsilon",
            "Zeta",
            "Eta",
            "Theta",
            "Iota",
            "Kappa",
            "Lambda",
            "Mu",
            "Nu",
            "Xi",
            "Omicron",
            "Pi",
            "Rho",
            "Sigma",
            "Tau",
            "Upsilon",
            "Phi",
            "Chi",
            "Psi",
            "Omega",
            "infty",
            "infinity",
            "partial",
            "nabla",
            "forall",
            "exists",
            "emptyset",
            "nothing",
            "dots",
            "cdots",
            "ldots",
            "vdots",
            "ddots",
        ];

        let mut result = input.to_string();

        for symbol in SYMBOL_PREFIXES {
            // Pattern: non-letter/non-space followed by symbol
            // We need to find cases like "2angle.r" or ")pi"
            let mut i = 0;
            while i < result.len() {
                if let Some(pos) = result[i..].find(symbol) {
                    let abs_pos = i + pos;
                    if abs_pos > 0 {
                        // `abs_pos` is a byte offset: after a `†` it is not a char index.
                        let prev_char = result[..abs_pos].chars().next_back().unwrap_or(' ');
                        // Insert space if previous char is not a letter, space, or opening paren/bracket
                        if !prev_char.is_alphabetic()
                            && prev_char != ' '
                            && prev_char != '('
                            && prev_char != '['
                            && prev_char != '{'
                            && prev_char != '\n'
                            && prev_char != '\t'
                        {
                            // Check that we're not in the middle of a word
                            // e.g., don't change "tangent" when looking for "angle"
                            let after_symbol = abs_pos + symbol.len();
                            let next_char = result[after_symbol..].chars().next();
                            let is_word_boundary =
                                next_char.is_none_or(|c| !c.is_alphanumeric() && c != '.');

                            if is_word_boundary {
                                result.insert(abs_pos, ' ');
                                i = abs_pos + symbol.len() + 2; // Skip past inserted space and symbol
                                continue;
                            }
                        }
                    }
                    i = abs_pos + 1;
                } else {
                    break;
                }
            }
        }

        result
    }

    /// Fix operatorname() patterns
    pub fn fix_operatorname(&self, input: &str) -> String {
        let mut result = input.to_string();

        while let Some(start) = result.find("operatorname(") {
            let after = &result[start + 13..];
            if let Some(end) = self.find_matching_paren(after) {
                let content = &after[..end];
                let clean_content: String =
                    content.chars().filter(|c| !c.is_whitespace()).collect();
                let replacement = format!("op(\"{}\")", clean_content);
                let total_end = start + 13 + end + 1;
                result = format!(
                    "{}{}{}",
                    &result[..start],
                    replacement,
                    &result[total_end..]
                );
            } else {
                break;
            }
        }

        result
    }

    /// Fix bb() (blackboard bold)
    pub fn fix_blackboard_bold(&self, input: &str) -> String {
        let mut result = input.to_string();
        // Byte cursor into `result`. We must advance past every match we
        // process, otherwise a `bb(...)` that rewrites to itself (any letter
        // other than the special number sets, or an empty `bb()`) would be
        // re-found at the same position on the next `find`, looping forever.
        let mut search_from = 0;

        while let Some(rel) = result[search_from..].find("bb(") {
            let start = search_from + rel;
            let after = &result[start + 3..];
            if let Some(end) = self.find_matching_paren(after) {
                let content = &after[..end];
                let clean_content: String =
                    content.chars().filter(|c| !c.is_whitespace()).collect();

                let replacement = match clean_content.as_str() {
                    "E" => "EE".to_string(),
                    "P" => "PP".to_string(),
                    "R" => "RR".to_string(),
                    "N" => "NN".to_string(),
                    "Z" => "ZZ".to_string(),
                    "Q" => "QQ".to_string(),
                    "C" => "CC".to_string(),
                    // Keep the spaces: `bb(A B)` is two letters, `bb(AB)` a variable.
                    _ => format!("bb({})", content.trim()),
                };

                let total_end = start + 3 + end + 1;
                result = format!(
                    "{}{}{}",
                    &result[..start],
                    replacement,
                    &result[total_end..]
                );
                // Resume scanning after the text we just wrote. Guarantees the
                // cursor strictly advances even when the replacement still
                // begins with `bb(`.
                search_from = start + replacement.len();
            } else {
                break;
            }
        }

        result
    }

    /// Repair base-less `_`/`^` attachments that Typst rejects (from OCR-style
    /// input like `V_{_{M-ABF}}` or a `^{a,b}` fragment), in two passes:
    /// collapse a pure double attachment `_(_(X))` -> `_(X)`, then insert an
    /// empty base `""` before any attachment still lacking one.
    pub fn fix_baseless_attachment(&self, input: &str) -> String {
        let collapsed = self.collapse_double_attachment(input);
        self.insert_empty_attachment_base(&collapsed)
    }

    /// Collapse `_(_(X))` -> `_(X)` and `^(^(X))` -> `^(X)` when the inner
    /// attachment is the outer group's only content (a pure wrapper).
    fn collapse_double_attachment(&self, input: &str) -> String {
        let mut result = input.to_string();
        for op in ['_', '^'] {
            // e.g. "_(_(" — an attachment whose content starts with the same
            // base-less attachment.
            let pat = format!("{op}({op}(");
            let mut from = 0;
            let mut scan_pos = 0;
            let mut in_string = false;
            let mut escaped = false;
            while let Some(rel) = result[from..].find(&pat) {
                let start = from + rel; // outer op
                for c in result[scan_pos..start].chars() {
                    if std::mem::take(&mut escaped) {
                        continue;
                    }
                    match c {
                        '\\' => escaped = true,
                        '"' => in_string = !in_string,
                        _ => {}
                    }
                }
                scan_pos = start;
                if in_string {
                    from = start + 2;
                    continue;
                }
                let outer_open = start + 1; // outer '('
                let inner_open = start + 3; // inner '('
                let outer_end = self.find_matching_paren(&result[outer_open + 1..]);
                let inner_end = self.find_matching_paren(&result[inner_open + 1..]);
                if let (Some(o), Some(i)) = (outer_end, inner_end) {
                    let outer_close = outer_open + 1 + o;
                    let inner_close = inner_open + 1 + i;
                    // Pure wrapper: the inner group's ')' is immediately
                    // followed by the outer ')'.
                    if inner_close + 1 == outer_close {
                        self.attachment_repairs.note_nested_collapsed();
                        let inner_content = result[inner_open + 1..inner_close].to_string();
                        let replacement = format!("{op}({inner_content})");
                        result = format!(
                            "{}{}{}",
                            &result[..start],
                            replacement,
                            &result[outer_close + 1..]
                        );
                        from = start + replacement.len();
                        continue;
                    }
                }
                from = start + 2;
            }
        }
        result
    }

    /// Insert an empty base `zws` before a `_(`/`^(` attachment that has no base:
    /// at the start of the string, or right after an unescaped opening
    /// delimiter or argument separator (`\left[ ^{2}K` gave `[^(2)K`). These
    /// are positions where Typst would otherwise report an unexpected `_`/`^`.
    /// `zws` is also how `{}_a` converts, so T -> L -> T reads it back the same.
    fn insert_empty_attachment_base(&self, input: &str) -> String {
        let mut out = String::with_capacity(input.len() + 4);
        // The last non-space character, and whether a backslash escaped it.
        let mut last_nonspace: Option<(char, bool)> = None;
        let mut escaped = false;
        let mut in_string = false;
        let mut chars = input.chars().peekable();
        while let Some(c) = chars.next() {
            if in_string {
                out.push(c);
                if !escaped && c == '"' {
                    in_string = false;
                    last_nonspace = Some(('"', false));
                }
                escaped = c == '\\' && !escaped;
                continue;
            }
            if !escaped && c == '"' {
                in_string = true;
                out.push(c);
                last_nonspace = Some(('"', false));
                continue;
            }
            if (c == '_' || c == '^')
                && !escaped
                && chars.peek() == Some(&'(')
                && matches!(
                    last_nonspace,
                    None | Some(('(' | '[' | '{' | ',' | ';' | '&', false))
                )
            {
                self.attachment_repairs.note_empty_base();
                out.push_str("zws");
                last_nonspace = Some(('s', false));
            }
            out.push(c);
            if !c.is_whitespace() {
                last_nonspace = Some((c, escaped));
            }
            escaped = c == '\\' && !escaped;
        }
        out
    }

    /// Rewrite a `\left\{ ... \right.` piecewise idiom into `cases(...)`. The
    /// converter emits it as `lr({ ... )` with a null right delimiter, so the
    /// `{` never closes and Typst reports "unclosed delimiter". Detect exactly
    /// that shape (an `lr(` whose content opens with an unmatched `{`) and
    /// rewrite it; a balanced `lr({ ... })` (a genuine set) is left alone.
    pub fn fix_left_brace_cases(&self, input: &str) -> String {
        let mut result = input.to_string();
        let mut from = 0;
        while let Some(rel) = result[from..].find("lr(") {
            let lr_start = from + rel;
            let open_paren = lr_start + 2; // the '(' of `lr(`
            let Some(close_rel) = self.find_matching_paren(&result[open_paren + 1..]) else {
                from = lr_start + 3;
                continue;
            };
            let lr_close = open_paren + 1 + close_rel; // the matching ')'
            let inner = &result[open_paren + 1..lr_close];
            let inner_trim = inner.trim_start();
            // Null right delimiter <=> the leading '{' has no matching '}'.
            if let Some(body) = inner_trim.strip_prefix('{') {
                if has_more_open_braces(inner) {
                    let cases = body_to_cases(body.trim());
                    result = format!(
                        "{}{}{}",
                        &result[..lr_start],
                        cases,
                        &result[lr_close + 1..]
                    );
                    from = lr_start + cases.len();
                    continue;
                }
            }
            from = lr_start + 3;
        }
        result
    }

    /// Fix empty accent/function patterns
    pub fn fix_empty_accent_args(&self, input: &str) -> String {
        let mut result = input.to_string();

        let accents = [
            "hat",
            "tilde",
            "bar",
            "vec",
            "dot",
            "ddot",
            "acute",
            "grave",
            "breve",
            "check",
            "overline",
            "underline",
            "widehat",
            "widetilde",
            "sqrt",
            "cancel",
            "bold",
            "italic",
            "cal",
            "frak",
            "bb",
            "mono",
            "sans",
        ];

        for accent in accents {
            let pattern = format!("{}()", accent);
            while let Some(pos) = result.find(&pattern) {
                let after = &result[pos + pattern.len()..];
                if let Some(first_char) = after.chars().next() {
                    if first_char.is_alphanumeric() {
                        let arg_end = self.find_simple_arg_end(after);
                        let arg = &after[..arg_end];
                        let replacement = format!("{}({})", accent, arg.trim());
                        let total = pos + pattern.len() + arg_end;
                        result = format!("{}{}{}", &result[..pos], replacement, &result[total..]);
                        continue;
                    }
                }
                break;
            }
        }

        result
    }

    /// Find matching closing parenthesis
    pub fn find_matching_paren(&self, s: &str) -> Option<usize> {
        let mut depth = 1usize;
        let mut escaped = false;
        let mut in_string = false;
        for (i, c) in s.char_indices() {
            if std::mem::take(&mut escaped) {
                continue;
            }
            match c {
                // `\(` and `\)` are content, and strings like `delim: "("` are literal.
                '\\' => escaped = true,
                '"' => in_string = !in_string,
                _ if in_string => {}
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        return Some(i);
                    }
                }
                _ => {}
            }
        }
        None
    }

    /// Find the end of a simple argument
    pub fn find_simple_arg_end(&self, s: &str) -> usize {
        let mut pos = 0;
        for c in s.chars() {
            if c.is_alphanumeric() || c == '_' {
                pos += c.len_utf8();
            } else {
                break;
            }
        }
        if pos == 0 {
            1
        } else {
            pos
        }
    }

    /// Check if a term is simple enough for slash notation
    pub fn is_simple_term(&self, s: &str) -> bool {
        let s = s.trim();
        if s.is_empty() {
            return false;
        }

        if s.len() == 1 {
            let c = s.chars().next().unwrap();
            return c.is_alphanumeric();
        }

        if s.len() <= 3 && s.chars().all(|c| c.is_alphanumeric()) {
            return true;
        }

        let simple_symbols = [
            "alpha", "beta", "gamma", "delta", "epsilon", "zeta", "eta", "theta", "iota", "kappa",
            "lambda", "mu", "nu", "xi", "pi", "rho", "sigma", "tau", "upsilon", "phi", "chi",
            "psi", "omega", "Alpha", "Beta", "Gamma", "Delta", "Epsilon", "Zeta", "Eta", "Theta",
            "Iota", "Kappa", "Lambda", "Mu", "Nu", "Xi", "Pi", "Rho", "Sigma", "Tau", "Upsilon",
            "Phi", "Chi", "Psi", "Omega",
        ];

        if simple_symbols.contains(&s) {
            return true;
        }

        if s.contains('_') || s.contains('^') {
            let parts: Vec<&str> = s.split(['_', '^']).collect();
            if parts.len() == 2
                && parts[0].len() <= 2
                && parts[0].chars().all(|c| c.is_alphanumeric())
                && parts[1].len() <= 2
                && parts[1]
                    .chars()
                    .all(|c| c.is_alphanumeric() || c == '(' || c == ')')
            {
                return true;
            }
        }

        false
    }

    // ============================================================
    // Document building
    // ============================================================

    /// Build the final Typst document
    pub fn build_document(&self, content: String) -> String {
        let mut doc = String::new();

        let fallback_title = || {
            self.state
                .title
                .clone()
                .map(|t| (t.clone(), metadata_string(&t)))
        };
        let fallback_author = || {
            self.state
                .author
                .clone()
                .map(|a| (a.clone(), metadata_string(&a)))
        };
        let (resolved_title, resolved_author, resolved_date) =
            if self.counter_sync.metadata_title_raw.is_some()
                || self.counter_sync.metadata_author_raw.is_some()
                || self.counter_sync.metadata_date_raw.is_some()
            {
                let mut fnsym = 0usize;
                let title = self.counter_sync.metadata_title_raw.as_deref().map(|raw| {
                    let (rendered, plain) = super::utils::convert_metadata_text(raw, &mut fnsym);
                    (
                        rendered.trim().to_string(),
                        escape_document_string(plain.trim()),
                    )
                });
                let author = self.counter_sync.metadata_author_raw.as_deref().map(|raw| {
                    let (rendered, plain) = super::utils::convert_metadata_text(raw, &mut fnsym);
                    (
                        rendered.trim().to_string(),
                        escape_document_string(plain.trim()),
                    )
                });
                let date = self.counter_sync.metadata_date_raw.as_deref().map(|raw| {
                    let (rendered, _) = super::utils::convert_metadata_text(raw, &mut fnsym);
                    rendered.trim().to_string()
                });
                (
                    title.or_else(fallback_title),
                    author.or_else(fallback_author),
                    date.or_else(|| self.state.date.clone()),
                )
            } else {
                (fallback_title(), fallback_author(), self.state.date.clone())
            };

        // Document metadata
        if resolved_title.is_some() || resolved_author.is_some() {
            doc.push_str("#set document(\n");
            if let Some((_, ref doc_str)) = resolved_title {
                let _ = writeln!(doc, "  title: \"{}\",", doc_str);
            }
            if let Some((_, ref doc_str)) = resolved_author {
                let _ = writeln!(doc, "  author: \"{}\",", doc_str);
            }
            doc.push_str(")\n\n");
        }

        // Style preamble (page / heading / math.equation, plus
        // class-specific imports). Controlled by L2TOptions.preamble.
        match &self.options().preamble {
            PreambleMode::Default => {
                doc.push_str(&default_style_preamble(
                    self.state.document_class.as_deref(),
                ));
            }
            PreambleMode::None => {}
            PreambleMode::Custom(text) => {
                doc.push_str(text.as_str());
                if !text.ends_with("\n\n") {
                    doc.push_str(if text.ends_with('\n') { "\n" } else { "\n\n" });
                }
            }
        }

        // Clean up content before deciding conditional document helpers
        let cleaned_content = clean_whitespace(&content);

        let needs_ref_page = cleaned_content.contains("tylax-ref-page");
        let needs_pageref =
            cleaned_content.contains("_tylax_pageref(") || doc.contains("_tylax_pageref(");
        let needs_fmt_p = needs_pageref
            || needs_ref_page
            || cleaned_content.contains("_tylax_fmt_p(")
            || doc.contains("_tylax_fmt_p(");
        let needs_fmt_v = needs_fmt_p
            || needs_ref_page
            || cleaned_content.contains("_tylax_fmt_v(")
            || doc.contains("_tylax_fmt_v(");
        let needs_p = needs_fmt_p
            || needs_ref_page
            || cleaned_content.contains("_tylax_p(")
            || doc.contains("_tylax_p(");

        if needs_p {
            doc.push_str(
                "#let _tylax_p(loc) = counter(page).at(loc).first() + state(\"_tylax_poff\", 0).at(loc)\n\n",
            );
        }
        if needs_fmt_v {
            doc.push_str(
                "#let _tylax_fmt_v(v, fmt) = {\n  \
                   if fmt == none or fmt == \"1\" {\n    \
                     if v < 0 { \"-\" + str(-v) } else { str(v) }\n  \
                   } else if type(fmt) == function {\n    \
                     fmt(v)\n  \
                   } else if v > 0 {\n    \
                     numbering(fmt, v)\n  \
                   } else { \"\" }\n\
                 }\n\n",
            );
        }
        if needs_fmt_p {
            doc.push_str(
                "#let _tylax_fmt_p(loc) = {\n  \
                   let p = _tylax_p(loc)\n  \
                   let pfmt = state(\"_tylax_pfmt\", none).at(loc)\n  \
                   let pfmt = if pfmt != none { pfmt } else { loc.page-numbering() }\n  \
                   _tylax_fmt_v(p, pfmt)\n\
                 }\n\n",
            );
        }
        if needs_pageref {
            doc.push_str(
                "#let _tylax_pageref(lbl) = context {\n  \
                   let m = query(lbl)\n  \
                   if m.len() > 0 {\n    \
                     let loc = m.first().location()\n    \
                     let same = query(<_tylax_pm>).filter(e => e.location().page() == loc.page())\n    \
                     let loc = if same.len() > 0 { same.last().location() } else { loc }\n    \
                     _tylax_fmt_p(loc)\n  \
                   } else { \"??\" }\n\
                 }\n\n",
            );
        }

        let needs_ref_hook = doc.contains("tylax-eq-bare")
            || cleaned_content.contains("tylax-eq-bare")
            || cleaned_content.contains("tylax-ref");
        if needs_ref_hook {
            let ref_page_branch = if needs_ref_page {
                "      if \"tylax-ref-page\" in el.value {\n        \
                         let fmt = el.value.at(\"tylax-ref-page\")\n        \
                         let val = if fmt == \"auto\" { _tylax_fmt_p(el.location()) } else { _tylax_fmt_v(_tylax_p(el.location()), fmt) }\n        \
                         let sup = it.supplement\n        \
                         return if sup == auto or sup == none { link(el.location(), val) } else { link(el.location(), [#sup #val]) }\n      \
                       }\n"
            } else {
                ""
            };
            doc.push_str(&format!(
                "#show ref: it => {{\n  \
                   let el = it.element\n  \
                   if el != none {{\n    \
                     if el.func() == metadata and type(el.value) == dictionary {{\n      \
                       if \"tylax-ref\" in el.value {{\n        \
                         let val = el.value.at(\"tylax-ref\")\n        \
                         let sup = it.supplement\n        \
                         return if sup == auto or sup == none {{ link(el.location(), val) }} else {{ link(el.location(), [#sup #val]) }}\n      \
                       }}\n\
                 {ref_page_branch}    \
                     }}\n    \
                     if el.func() == math.equation and el.numbering != none and type(el.numbering) == function {{\n      \
                       let rendered = numbering(el.numbering, ..counter(math.equation).at(el.location()))\n      \
                       if type(rendered) == content and rendered.func() == [].func() {{\n        \
                         let meta = rendered.children.find(c => c.func() == metadata and type(c.value) == dictionary and \"tylax-eq-bare\" in c.value)\n        \
                         if meta != none {{\n          \
                           let bare = meta.value.at(\"tylax-eq-bare\")\n          \
                           let sup = if it.supplement == auto {{ el.supplement }} else {{ it.supplement }}\n          \
                           return if sup == none {{ link(el.location(), bare) }} else {{ link(el.location(), [#sup #bare]) }}\n        \
                         }}\n      \
                       }}\n    \
                     }}\n  \
                   }}\n  \
                   it\n\
                 }}\n\n"
            ));
        }

        if cleaned_content.contains("#_tylax_align[") {
            doc.push_str(
                "#let _tylax_align_ap = $&$.body\n\
                 #let _tylax_unwrap_eq(body) = {\n  \
                   if body.func() == math.equation { return _tylax_unwrap_eq(body.body) }\n  \
                   if body.func() == [].func() {\n    \
                     let non_space = body.children.filter(c => c != [ ])\n    \
                     if non_space.len() == 1 and non_space.first().func() == math.equation {\n      \
                       return _tylax_unwrap_eq(non_space.first().body)\n    \
                     }\n  \
                   }\n  \
                   body\n\
                 }\n\
                 #let _tylax_align_cols(inner) = {\n  \
                   let children = if inner.func() == [].func() { inner.children } else { (inner,) }\n  \
                   let cols = ()\n  \
                   let cur = ()\n  \
                   for ch in children {\n    \
                     if ch == _tylax_align_ap {\n      \
                       cols.push(if cur.len() > 0 { cur.join() } else { [] })\n      \
                       cur = ()\n    \
                     } else {\n      \
                       cur.push(ch)\n    \
                     }\n  \
                   }\n  \
                   cols.push(if cur.len() > 0 { cur.join() } else { [] })\n  \
                   cols\n\
                 }\n\
                 #let _tylax_align(body) = context {\n  \
                   let raw = if body.func() == [].func() { body.children } else { (body,) }\n  \
                   let eqs = raw.filter(c => c.func() == math.equation)\n  \
                   let row_cols = eqs.map(eq => _tylax_align_cols(_tylax_unwrap_eq(eq.body)))\n  \
                   let ncols = calc.max(0, ..row_cols.map(r => r.len()))\n  \
                   let widths = range(ncols).map(ci => {\n    \
                     calc.max(0pt, ..row_cols.map(r => {\n      \
                       if ci < r.len() { measure($display(#r.at(ci))$).width } else { 0pt }\n    \
                     }))\n  \
                   })\n  \
                   show math.equation.where(block: true): it => {\n    \
                     let inner = _tylax_unwrap_eq(it.body)\n    \
                     let children = if inner.func() == [].func() { inner.children } else { (inner,) }\n    \
                     if children.any(c => c == linebreak()) { return it }\n    \
                     let cols = _tylax_align_cols(inner)\n    \
                     let grid_cols = ()\n    \
                     let grid_align = ()\n    \
                     let grid_cells = ()\n    \
                     for ci in range(ncols) {\n      \
                       if ci > 0 and calc.rem(ci, 2) == 0 {\n        \
                         grid_cols.push(2em)\n        \
                         grid_align.push(left + horizon)\n        \
                         grid_cells.push([])\n      \
                       } else if ci > 0 {\n        \
                         grid_cols.push(0.25em)\n        \
                         grid_align.push(left + horizon)\n        \
                         grid_cells.push([])\n      \
                       }\n      \
                       grid_cols.push(widths.at(ci, default: 0pt))\n      \
                       grid_align.push((if calc.rem(ci, 2) == 0 { right } else { left }) + horizon)\n      \
                       grid_cells.push(if ci < cols.len() { $display(#cols.at(ci))$ } else { [] })\n    \
                     }\n    \
                     let row_math = grid(columns: grid_cols, align: grid_align, ..grid_cells)\n    \
                     let num = if it.numbering != none { box(numbering(it.numbering, ..counter(math.equation).at(it.location()))) } else { none }\n    \
                     block(width: 100%, grid(\n      \
                       columns: (1fr, auto, 1fr),\n      \
                       align: (left, center + horizon, right + horizon),\n      \
                       [],\n      \
                       row_math,\n      \
                       num,\n    \
                     ))\n  \
                   }\n  \
                   body\n\
                 }\n\n",
            );
        }

        if self.counter_sync.has_nested_enumerate {
            doc.push_str(&super::counter_sync::format_latex_enum_numbering(0));
            doc.push_str("\n\n");
        }

        if cleaned_content.contains("_tylax_div(") {
            doc.push_str(
                "#let _tylax_div(a, b) = {\n  \
                   if b == 0 { 0 } else {\n    \
                     let q = calc.quo(a, b)\n    \
                     let r = calc.rem(a, b)\n    \
                     if calc.abs(r) + calc.abs(r) >= calc.abs(b) {\n      \
                       if (a >= 0) == (b >= 0) { q + 1 } else { q - 1 }\n    \
                     } else { q }\n  \
                   }\n\
                 }\n\n",
            );
        }

        // Title block
        if resolved_title.is_some() || resolved_author.is_some() {
            doc.push_str("#align(center)[\n");
            if let Some((ref title, _)) = resolved_title {
                let _ = writeln!(doc, "  #text(size: 2em, weight: \"bold\")[{}]", title);
            }
            if let Some((ref author, _)) = resolved_author {
                let _ = write!(doc, "  \n  #text(size: 1.2em)[{}]\n", author);
            }
            if let Some(ref date) = resolved_date {
                if date == "\\today" {
                    doc.push_str("  \n  #datetime.today().display()\n");
                } else {
                    let _ = write!(doc, "  \n  {}\n", date);
                }
            }
            doc.push_str("]\n\n");
        }

        doc.push_str(&cleaned_content);

        // Add warnings as comments
        if !self.state.warnings.is_empty() {
            doc.push_str("\n\n// Conversion warnings:\n");
            for warning in &self.state.warnings {
                let _ = writeln!(doc, "// - {}", warning);
            }
        }

        clean_whitespace(&doc)
    }

    // ============================================================
    // Helper methods for submodules
    // ============================================================

    /// Process SI unit string
    pub fn process_si_unit(&self, input: &str) -> String {
        // Map whole `\macro` names: `\m`/`\s` are prefixes of `\micro`/`\second` (issue #40).
        let chars: Vec<char> = input.chars().collect();
        let mut result = String::new();
        let mut i = 0;
        while i < chars.len() {
            let c = chars[i];
            if c == '\\' {
                let name_start = i + 1;
                let mut j = name_start;
                while j < chars.len() && chars[j].is_ascii_alphabetic() {
                    j += 1;
                }
                let name: String = chars[name_start..j].iter().collect();
                if name.is_empty() {
                    // Lone backslash (e.g. an escaped symbol): keep it verbatim.
                    result.push('\\');
                    i += 1;
                    continue;
                }
                let full: String = chars[i..j].iter().collect(); // includes '\'
                match name.as_str() {
                    "per" => result.push('/'),
                    "squared" => result.push('²'),
                    "cubed" => result.push('³'),
                    _ => {
                        if let Some(val) = crate::siunitx::SI_PREFIXES
                            .get(full.as_str())
                            .or_else(|| crate::siunitx::SI_UNITS.get(full.as_str()))
                        {
                            result.push_str(val);
                        } else {
                            // Unknown unit macro: keep the bare name rather than dropping it.
                            result.push_str(&name);
                        }
                    }
                }
                i = j;
            } else if c.is_whitespace() {
                // Unit strings carry no significant whitespace: `\metre \per \second` is `m/s`.
                i += 1;
            } else {
                result.push(c);
                i += 1;
            }
        }
        result
    }

    /// Extract raw content from a verbatim-like environment
    pub fn extract_env_raw_content(&self, node: &SyntaxNode) -> String {
        let mut content = String::new();

        for child in node.children_with_tokens() {
            match child.kind() {
                SyntaxKind::ItemBegin | SyntaxKind::ItemEnd => continue,
                _ => {
                    if let SyntaxElement::Token(t) = child {
                        content.push_str(t.text());
                    } else if let SyntaxElement::Node(n) = child {
                        content.push_str(&n.text().to_string());
                    }
                }
            }
        }

        content
    }

    /// Visit environment content (excluding begin/end)
    pub fn visit_env_content(&mut self, node: &SyntaxNode, output: &mut String) {
        let children: Vec<SyntaxElement> = node.children_with_tokens().collect();
        let mut content = Vec::with_capacity(children.len());
        let mut i = 0;
        // Header argument slots are bound by the environment signature, so this is body.
        while i < children.len() {
            let child = &children[i];
            match child.kind() {
                SyntaxKind::ItemBegin | SyntaxKind::ItemEnd => {
                    i += 1;
                }
                SyntaxKind::ItemNewLine => {
                    content.push(child.clone());
                    // Drop the optional row-spacing arg of `\\` (`\\[6pt]`),
                    // else it leaks into the row as a stray cell (issue #41).
                    // mitex emits it as sibling `[`/body/`]` tokens or one
                    // `ItemBracket`; `skip_optional_row_spacing` handles both.
                    i = self.skip_optional_row_spacing(&children, i + 1);
                }
                _ => {
                    content.push(child.clone());
                    i += 1;
                }
            }
        }
        // A bracket that does not pair within its matrix cell or `cases` row
        // is escaped by `unpaired_delimiters`: `{ ( } & { ) }` gave `mat((, ))`.
        self.visit_elements(&content, output);
    }

    /// Index past an optional `[<dimension>]` group at `start`, else `start`.
    /// Only a dimension-like body ([`is_tex_dimension`]) is consumed, so real
    /// bracketed row content survives. `%` comments are trivia like whitespace,
    /// so `\\% note<newline>[6pt]` is `\\[6pt]` (issue #41).
    fn skip_optional_row_spacing(&self, children: &[SyntaxElement], start: usize) -> usize {
        let mut j = start;
        while j < children.len()
            && (matches!(
                children[j].kind(),
                SyntaxKind::TokenWhiteSpace | SyntaxKind::TokenLineBreak | SyntaxKind::TokenComment
            ) || is_command_named(&children[j], "par"))
        {
            j += 1;
        }
        if j >= children.len() {
            return start;
        }

        if children[j].kind() == SyntaxKind::ItemBracket {
            let raw = element_source_text(&children[j]);
            let is_dimension = raw
                .strip_prefix('[')
                .and_then(|body| body.strip_suffix(']'))
                .is_some_and(is_tex_dimension);
            return if is_dimension { j + 1 } else { start };
        }

        if children[j].kind() != SyntaxKind::TokenLBracket {
            return start;
        }
        let mut k = j + 1;
        let mut body = String::new();
        let mut closed = false;
        while k < children.len() {
            if children[k].kind() == SyntaxKind::TokenRBracket {
                closed = true;
                break;
            }
            body.push_str(&element_source_text(&children[k]));
            k += 1;
        }
        if closed && is_tex_dimension(body.trim()) {
            k + 1 // consume through the closing ']'
        } else {
            start
        }
    }

    // ============================================================
    // Diagnostic conversion methods
    // ============================================================

    /// Convert a complete LaTeX document to Typst with full diagnostics
    ///
    /// Returns both the converted output and any warnings generated during conversion.
    pub fn convert_document_with_diagnostics(&mut self, input: &str) -> ConversionResult {
        let output = self.convert_document(input);
        let warnings = self.state.take_structured_warnings();
        ConversionResult::with_warnings(output, warnings)
    }

    /// Convert math-only LaTeX to Typst with full diagnostics
    ///
    /// Returns both the converted output and any warnings generated during conversion.
    pub fn convert_math_with_diagnostics(&mut self, input: &str) -> ConversionResult {
        let output = self.convert_math(input);
        let warnings = self.state.take_structured_warnings();
        ConversionResult::with_warnings(output, warnings)
    }
}

impl Default for LatexConverter {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn direct_visit_node_does_not_leak_prose_url_across_reused_buffers() {
        let mut conv = LatexConverter::new();
        conv.state.in_preamble = false;

        let url_parsed = parse_latex("https://www.youtube.com/@creator", conv.spec.clone());
        let plain_parsed = parse_latex("abcdefghwww.youtube.com/@creator//tail", conv.spec.clone());

        for _ in 0..80 {
            let mut url_out = String::with_capacity(64);
            conv.visit_node(&url_parsed.tree, &mut url_out);
            assert_eq!(url_out.trim(), "https://www.youtube.com/@creator");
            drop(url_out);

            let mut plain_out = String::with_capacity(64);
            conv.visit_node(&plain_parsed.tree, &mut plain_out);
            assert_eq!(
                plain_out.trim(),
                r"abcdefghwww.youtube.com/\@creator/\/tail"
            );
            assert!(!plain_out.contains("@creator//tail"), "{plain_out}");
        }
    }
}
