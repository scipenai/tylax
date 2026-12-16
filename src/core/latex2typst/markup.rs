//! Markup and command handling for LaTeX to Typst conversion
//!
//! This module handles LaTeX commands like \section, \textbf, \cite, etc.

use mitex_parser::syntax::{CmdItem, SyntaxElement, SyntaxKind, SyntaxNode};
use rowan::ast::AstNode;
use std::fmt::Write;

use crate::data::colors::parse_color_expression;
use crate::data::constants::{CodeBlockOptions, LANGUAGE_MAP};
use crate::data::extended_symbols::EXTENDED_SYMBOLS;
use crate::data::maps::TEX_COMMAND_SPEC;
use crate::data::shorthands::apply_shorthand;
use crate::data::symbols::{
    BIBLATEX_COMMANDS, CHAR_COMMANDS, GREEK_LETTERS, LETTER_COMMANDS, MISC_SYMBOLS, NAME_COMMANDS,
    TEXT_FORMAT_COMMANDS,
};
use mitex_spec::CommandSpecItem;

use super::context::{
    ConversionMode, EnvironmentContext, LatexConverter, MacroDef, PendingCitation, PendingOperator,
    PendingReference, PendingSection, PendingSiunitx, SiunitxKind, SIZED_BAR_SENTINEL,
    SIZED_DOUBLE_BAR_SENTINEL,
};
use super::utils::{protect_top_level_comma, sanitize_label, to_roman_numeral};
use super::{ConversionWarning, WarningKind};
use crate::features::images::ImageAttributes;
use crate::features::refs::{
    citation_mode_from_latex_command, label_to_typst, reference_to_typst,
    reference_to_typst_without_supplement, reference_type_from_latex_command, typst_label,
    Citation, CitationMode, CiteGroup, Reference, ReferenceType,
};

fn has_split_optional_citation_start(cmd: &CmdItem) -> bool {
    cmd.syntax().children().any(|child| {
        child.kind() == mitex_parser::syntax::SyntaxKind::ClauseArgument
            && matches!(
                child.first_token().map(|tok| tok.kind()),
                Some(mitex_parser::syntax::SyntaxKind::TokenLBracket)
            )
    })
}

fn optional_args_to_prefix_suffix(optional_args: &[String]) -> (Option<String>, Option<String>) {
    let cleaned: Vec<String> = optional_args
        .iter()
        .map(|value| {
            value
                .trim()
                .trim_start_matches('[')
                .trim_end_matches(']')
                .trim()
                .to_string()
        })
        .filter(|value| !value.is_empty())
        .collect();

    match cleaned.as_slice() {
        [] => (None, None),
        [only] => (None, Some(only.clone())),
        [prefix, suffix, ..] => (Some(prefix.clone()), Some(suffix.clone())),
    }
}

fn normalize_operator_name_text(text: &str) -> Option<String> {
    let trimmed = text
        .trim()
        .trim_start_matches('{')
        .trim_end_matches('}')
        .trim();

    if trimmed.is_empty() {
        return None;
    }

    let normalized = join_operator_name_words(trimmed);

    if normalized
        .chars()
        .all(|c| c == ' ' || is_operator_name_space(c))
    {
        return None;
    }

    if normalized.chars().all(|c| {
        c.is_alphanumeric() || c == '.' || c == '\'' || c == ' ' || is_operator_name_space(c)
    }) {
        Some(normalized)
    } else {
        None
    }
}

/// Converted `\operatorname` content as one name. Letters arrive spaced apart
/// (`a r g thin m a x`), so a whole word `thin` is the spacing `\,`; it stays as
/// its Unicode space, which T → L turns back into `\,`.
fn join_operator_name_words(text: &str) -> String {
    text.split_whitespace()
        .filter_map(|word| match word {
            "space" => Some(" "),
            "thin" => Some("\u{2009}"),
            "med" => Some("\u{205F}"),
            "thick" => Some("\u{2004}"),
            "quad" | "wide" => None,
            _ => Some(word),
        })
        .collect()
}

/// The Unicode spaces for `\,`, `\:` and `\;` in an operator name.
fn is_operator_name_space(c: char) -> bool {
    matches!(c, '\u{2009}' | '\u{205F}' | '\u{2004}')
}

/// Typst for `\operatorname` with raw argument `raw`, converted to `content`.
/// A plain name becomes a string, `op("sn")`. Anything else stays math,
/// `op(bb(chi))`: quoting converted math showed its Typst source as text.
pub(crate) fn operator_name_call(raw: &str, content: &str) -> String {
    let mut plain = raw.to_string();
    for spacing in [r"\,", r"\;", r"\:", r"\>", r"\!", r"\ ", r"\_"] {
        plain = plain.replace(spacing, "");
    }
    let name = if plain.contains(['\\', '_', '^', '{', '}', '$']) {
        extract_wrapped_operator_name(content)
    } else {
        // Explicit operator commands opt into operator-name recovery.
        Some(
            extract_explicit_operator_name(content)
                .unwrap_or_else(|| join_operator_name_words(content)),
        )
    };
    match name {
        // The name goes in a string, where math's `\_` is not a valid escape, and a
        // space is written as an escape so that it shows: `op("arg\u{2009}max")`.
        Some(name) => {
            let mut quoted = String::new();
            for c in name.replace("\\_", "_").chars() {
                if is_operator_name_space(c) {
                    let _ = write!(quoted, "\\u{{{:X}}}", c as u32);
                } else {
                    quoted.push(c);
                }
            }
            format!("op(\"{}\")", quoted)
        }
        None => format!("op({})", protect_top_level_comma(content)),
    }
}

fn extract_wrapped_operator_name(arg: &str) -> Option<String> {
    let trimmed = arg.trim();

    if let Some(name) = trimmed
        .strip_prefix("op(\"")
        .and_then(|rest| rest.strip_suffix("\")"))
    {
        return normalize_operator_name_text(name);
    }

    if let Some(inner) = trimmed
        .strip_prefix("upright(")
        .and_then(|rest| rest.strip_suffix(')'))
    {
        return normalize_operator_name_text(inner);
    }

    if let Some(inner) = trimmed
        .strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
    {
        return normalize_operator_name_text(inner);
    }

    if let Some(inner) = trimmed
        .strip_prefix("#text[")
        .and_then(|rest| rest.strip_suffix(']'))
    {
        return normalize_operator_name_text(inner);
    }

    None
}

/// Codex symbols with a `.not` variant, checked against the Typst compiler.
const NEGATABLE_SYMBOLS: &[&str] = &[
    "approx",
    "arrow",
    "arrow.l",
    "arrow.l.double",
    "arrow.l.r",
    "arrow.l.r.double",
    "arrow.r",
    "arrow.r.double",
    "asymp",
    "backslash",
    "divides",
    "eq",
    "eq.triple",
    "equiv",
    "exists",
    "forces",
    "gt",
    "gt.eq",
    "gt.tilde",
    "gt.tri",
    "gt.tri.eq",
    "in",
    "in.rev",
    "lt",
    "lt.eq",
    "lt.tilde",
    "lt.tri",
    "lt.tri.eq",
    "parallel",
    "prec",
    "prec.eq",
    "subset",
    "subset.eq",
    "subset.sq",
    "subset.sq.eq",
    "succ",
    "succ.eq",
    "supset",
    "supset.eq",
    "supset.sq",
    "supset.sq.eq",
    "tack.r",
    "tilde",
    "tilde.eq",
    "tilde.equiv",
];

/// Whether raw LaTeX text contains an unescaped `$` or `\(` math shift.
fn contains_math_shift(raw: &str) -> bool {
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                if chars.peek() == Some(&'(') {
                    return true;
                }
                chars.next();
            }
            '$' => return true,
            _ => {}
        }
    }
    false
}

/// Whether `s` is a single `$...$` inline Typst equation with no unescaped
/// inner `$` delimiters.
fn is_single_inline_typst_math(s: &str) -> bool {
    if s.len() <= 2 || !s.starts_with('$') || !s.ends_with('$') {
        return false;
    }
    let mut escaped = false;
    let mut count = 0usize;
    for (idx, ch) in s.char_indices() {
        if std::mem::take(&mut escaped) {
            continue;
        }
        if ch == '\\' {
            escaped = true;
            continue;
        }
        if ch == '$' {
            count += 1;
            if idx > 0 && idx + 1 < s.len() {
                return false;
            }
        }
    }
    count == 2
}

/// Format the argument of `\rlap` / `\llap` in math mode.
///
/// Standard LaTeX writes `\rlap{$x$}` or `\rlap{hi $x$}` as a horizontal box,
/// whereas KaTeX allows bare math (`\rlap{1}`, `D\llap{/}`). Returns
/// `(rendered_arg, is_bare_equation)`.
fn format_lap_arg(conv: &mut LatexConverter, cmd: &CmdItem) -> (String, bool) {
    let raw = conv
        .get_required_arg_with_braces(cmd, 0)
        .unwrap_or_default();
    if contains_math_shift(&raw) {
        let text = convert_text_arg(conv, cmd, 0);
        if is_single_inline_typst_math(&text) {
            return (text, true);
        }
        return (format!("[{text}]"), false);
    }
    let content = conv
        .convert_required_math_content(cmd, 0)
        .unwrap_or_default();
    let inner = super::context::strip_trailing_line_breaks(&content);
    (format!("${inner}$"), true)
}

/// A required argument of a text command inside math, converted as text.
fn convert_text_arg(conv: &mut LatexConverter, cmd: &CmdItem, index: usize) -> String {
    let previous_mode = conv.state.mode;
    let previous_block = conv.in_math_text_block;
    conv.state.mode = ConversionMode::Text;
    conv.in_math_text_block = true;
    conv.state.push_env(EnvironmentContext::None);
    let content = conv.convert_required_arg(cmd, index).unwrap_or_default();
    conv.state.pop_env();
    conv.state.mode = previous_mode;
    conv.in_math_text_block = previous_block;
    content
}

/// `\text` content as a Typst string literal, or `None` when it holds inline math
/// or a command that a string cannot express. Braces only group, and LaTeX's text
/// escapes (`\%`, `\_`, …) become their character.
fn latex_text_to_typst_string(raw: &str) -> Option<String> {
    let mut text = String::new();
    let mut chars = raw.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            // TeX sets a run of spaces, newlines included, as one space.
            _ if ch.is_whitespace() => {
                if !text.ends_with(' ') {
                    text.push(' ');
                }
            }
            '$' => return None,
            '%' => {
                for c in chars.by_ref() {
                    if c == '\n' {
                        break;
                    }
                }
                while matches!(chars.peek(), Some(' ' | '\t')) {
                    chars.next();
                }
            }
            '{' | '}' => {}
            '~' => text.push(' '),
            '\\' => match chars.next()? {
                escaped @ ('%' | '&' | '#' | '_' | '{' | '}' | '$') => text.push(escaped),
                ' ' => text.push(' '),
                _ => return None,
            },
            other => text.push(other),
        }
    }
    let escaped = text.replace('\\', "\\\\").replace('"', "\\\"");
    Some(format!("\"{escaped}\""))
}

fn extract_plain_operator_name_from_raw(raw_arg: &str) -> Option<String> {
    let trimmed = raw_arg.trim();
    if trimmed.is_empty() {
        return None;
    }

    if !trimmed.contains('\\') {
        return normalize_operator_name_text(trimmed);
    }

    if let Some(rest) = trimmed.strip_prefix(r"\rm") {
        let rest = rest.trim();
        if !rest.is_empty() && !rest.contains('\\') {
            return normalize_operator_name_text(rest);
        }
    }

    None
}

fn extract_operator_like_name(raw_arg: &str, converted_arg: &str) -> Option<String> {
    if let Some(name) = extract_wrapped_operator_name(converted_arg) {
        return Some(name);
    }

    if let Some(name) = extract_plain_operator_name_from_raw(raw_arg) {
        return Some(name);
    }

    None
}

fn extract_explicit_operator_name(converted_arg: &str) -> Option<String> {
    extract_wrapped_operator_name(converted_arg)
        .or_else(|| normalize_operator_name_text(converted_arg))
}

fn emit_citation_group(
    keys: &str,
    mode: CitationMode,
    prefix: Option<String>,
    suffix: Option<String>,
    pending_cites: &mut Vec<CiteGroup>,
    output: &mut String,
) {
    let mut group = CiteGroup::new();
    group.prefix = prefix.filter(|value| !value.trim().is_empty());
    group.suffix = suffix.filter(|value| !value.trim().is_empty());
    for key in keys.split(',') {
        let key = key.trim();
        if !key.is_empty() {
            group.push(Citation::with_mode(key.to_string(), mode));
        }
    }
    if !group.citations.is_empty() {
        // The bibliography backend is only known after the whole walk, so emit
        // an inert marker and resolve it in `resolve_citations`. The
        // `X\u{E011}` terminator keeps `Cite1` from prefixing `Cite11`.
        let idx = pending_cites.len();
        pending_cites.push(group);
        let _ = write!(output, "\u{E010}TylaxCite{}X\u{E011}", idx);
    }
}

pub fn emit_pending_citation_from_curly(
    node: &mitex_parser::syntax::SyntaxNode,
    pending: PendingCitation,
    pending_cites: &mut Vec<CiteGroup>,
    output: &mut String,
) {
    let keys = crate::core::latex2typst::utils::extract_curly_inner_content(node);
    let (prefix, suffix) = optional_args_to_prefix_suffix(&pending.optional_args);
    emit_citation_group(&keys, pending.mode, prefix, suffix, pending_cites, output);
}

pub fn emit_pending_reference_from_curly(
    node: &mitex_parser::syntax::SyntaxNode,
    pending: PendingReference,
    output: &mut String,
) {
    let label = sanitize_label(&crate::core::latex2typst::utils::extract_curly_inner_content(node));
    let reference = Reference {
        target: label,
        ref_type: pending.ref_type,
    };
    output.push_str(&reference_to_typst(&reference));
}

fn push_typst_special_cmd_char(
    conv: &mut LatexConverter,
    cmd_name: &str,
    output: &mut String,
) -> bool {
    if !matches!(cmd_name, "$" | "#" | "_" | "*" | "@") {
        return false;
    }
    let keep_raw = (cmd_name == "*" && matches!(conv.state.mode, ConversionMode::Math))
        || conv.in_prose_url(output);
    if keep_raw {
        output.push_str(cmd_name);
    } else {
        output.push('\\');
        output.push_str(cmd_name);
    }
    true
}

/// Convert a command symbol (e.g., \alpha, \beta, or special chars like \$, \%)
pub fn convert_command_sym(conv: &mut LatexConverter, elem: SyntaxElement, output: &mut String) {
    if let SyntaxElement::Token(t) = elem {
        let text = t.text();

        // Skip \begin and \end - these are handled by environment conversion
        if text == "\\begin" || text == "\\end" {
            return;
        }

        // Get the character(s) after backslash
        let cmd_name = &text[1..];

        if cmd_name.is_empty() {
            return;
        }

        // Skip in preamble for most symbols (but not escape chars)
        let is_escape_char = matches!(
            cmd_name,
            "$" | "%" | "&" | "#" | "_" | "{" | "}" | "~" | "@" | "*"
        );
        if conv.state.in_preamble && !is_escape_char {
            return;
        }

        if push_typst_special_cmd_char(conv, cmd_name, output) {
            return;
        }

        // Handle remaining special character escapes that need proper handling for Typst
        match cmd_name {
            // Characters safe to output directly
            "%" => {
                output.push('%');
                return;
            }
            "&" => {
                output.push('&');
                return;
            }
            "{" | "}" => {
                if conv.is_unpaired_delimiter(&SyntaxElement::Token(t.clone())) {
                    output.push('\\');
                }
                output.push_str(cmd_name);
                return;
            }
            "~" => {
                output.push('~');
                return;
            }
            " " => {
                if matches!(conv.state.mode, ConversionMode::Math) {
                    output.push_str(" space ");
                } else {
                    output.push(' ');
                }
                return;
            }
            _ => {}
        }

        // Handle special options
        if cmd_name == "infty" && conv.state.options.infty_to_oo {
            output.push_str("oo");
            output.push(' ');
            return;
        }

        // Try symbol maps
        if let Some(typst) = lookup_symbol(cmd_name) {
            output.push_str(typst);
            output.push(' ');
        } else {
            // Pass through unknown symbols
            if matches!(conv.state.mode, ConversionMode::Math) {
                warn_unknown_math_command(conv, cmd_name);
            }
            output.push_str(cmd_name);
            output.push(' ');
        }
    }
}

/// Warn once per name that an unknown math command passed through as a bare
/// identifier. Typst knows no such name, so the output compiles only if the
/// user defines it.
fn warn_unknown_math_command(conv: &mut LatexConverter, name: &str) {
    let message = format!("unknown command \\{name} in math, passed through as `{name}`");
    if conv.state.warnings.contains(&message) {
        return;
    }
    conv.state.warnings.push(message.clone());
    conv.state.add_warning(ConversionWarning::new(
        WarningKind::UnsupportedMacro,
        message,
    ));
}

/// The delimiter after `\big` and its kin, as written.
///
/// The parser takes the delimiter as the command's argument. A `[` or `]`
/// there is the bracket itself, so the usual argument getters, which skip
/// optional `[…]` arguments and strip brackets, would lose it.
fn sized_delimiter_arg(cmd: &CmdItem) -> Option<String> {
    let text = sized_delimiter_clause(cmd)?.text().to_string();
    let text = text.trim();
    let text = text
        .strip_prefix('{')
        .and_then(|inner| inner.strip_suffix('}'))
        .unwrap_or(text);
    Some(text.trim().to_string())
}

/// The delimiter token or command that `\big` and its kin take, unwrapping a
/// single-element `{...}` group such as `\bigl{\lbrace}`.
pub(super) fn sized_delimiter_token(cmd: &CmdItem) -> Option<SyntaxElement> {
    let first = sized_delimiter_clause(cmd)?
        .children_with_tokens()
        .find(|child| child.kind() != SyntaxKind::TokenWhiteSpace)?;
    if first.kind() == SyntaxKind::ItemCurly {
        if let Some(group) = first.as_node() {
            let mut significant = group.children_with_tokens().filter(|child| {
                !matches!(
                    child.kind(),
                    SyntaxKind::TokenLBrace
                        | SyntaxKind::TokenRBrace
                        | SyntaxKind::TokenWhiteSpace
                        | SyntaxKind::TokenLineBreak
                )
            });
            if let (Some(inner), None) = (significant.next(), significant.next()) {
                return Some(inner);
            }
        }
    }
    Some(first)
}

/// The argument clause that holds the delimiter of `\big` and its kin.
fn sized_delimiter_clause(cmd: &CmdItem) -> Option<SyntaxNode> {
    cmd.syntax()
        .children()
        .find(|child| child.kind() == SyntaxKind::ClauseArgument)
}

/// Whether the node is the base of a `_` or `^` script. The slash form of a
/// fraction would give that script to the denominator alone (`a/b^(2)`), and a
/// group without `lr` would give it to its last item.
pub(super) fn is_script_base(node: &SyntaxNode) -> bool {
    // A base parses as `ItemAttachComponent[ ClauseArgument[ node ], marker, script ]`.
    let Some(argument) = node.parent() else {
        return false;
    };
    let Some(attach) = argument.parent() else {
        return false;
    };
    argument.kind() == SyntaxKind::ClauseArgument
        && attach.kind() == SyntaxKind::ItemAttachComponent
        && attach.first_child().as_ref() == Some(&argument)
}

/// In math, end a name or an embedded call with a space: a following letter,
/// digit or group would extend the name, and a following `(…)` or `[…]` would
/// give the call more arguments.
fn space_in_math(conv: &LatexConverter, output: &mut String) {
    if matches!(conv.state.mode, ConversionMode::Math) {
        output.push(' ');
    }
}

/// Look up a symbol in various symbol tables
fn lookup_symbol(name: &str) -> Option<&'static str> {
    // First check TEX_COMMAND_SPEC for aliases - these give proper Typst symbol names
    if let Some(CommandSpecItem::Cmd(shape)) = TEX_COMMAND_SPEC.get(name) {
        if let Some(ref alias) = shape.alias {
            // Return static string - we leak a bit here but it's acceptable
            return Some(Box::leak(alias.clone().into_boxed_str()));
        }
    }

    // Check extended symbols
    if let Some(typst) = EXTENDED_SYMBOLS.get(name) {
        return Some(*typst);
    }

    let key = format!("\\{}", name);

    // Check misc symbols
    if let Some(typst) = MISC_SYMBOLS.get(key.as_str()) {
        return Some(*typst);
    }

    // Check char commands (e.g., \textquoteleft)
    if let Some(typst) = CHAR_COMMANDS.get(key.as_str()) {
        return Some(*typst);
    }

    // Check Greek letters
    if let Some(typst) = GREEK_LETTERS.get(key.as_str()) {
        return Some(*typst);
    }

    // Check letter commands (e.g., \i, \j)
    if let Some(typst) = LETTER_COMMANDS.get(key.as_str()) {
        return Some(*typst);
    }

    // Check biblatex commands
    if let Some(typst) = BIBLATEX_COMMANDS.get(key.as_str()) {
        return Some(*typst);
    }

    // Check name commands (e.g., \LaTeX, \TeX)
    if let Some(typst) = NAME_COMMANDS.get(key.as_str()) {
        return Some(*typst);
    }

    None
}

/// Convert a LaTeX command
pub fn convert_command(conv: &mut LatexConverter, elem: SyntaxElement, output: &mut String) {
    let node = match &elem {
        SyntaxElement::Node(n) => n.clone(),
        _ => return,
    };

    let cmd = match CmdItem::cast(node.clone()) {
        Some(c) => c,
        None => return,
    };

    let cmd_name = cmd.name_tok().map(|t| t.text().to_string());
    let cmd_str = cmd_name.as_deref().unwrap_or("");

    // Skip empty commands
    if cmd_str.is_empty() {
        return;
    }

    // Remove leading backslash for matching
    let base_name = cmd_str.trim_start_matches('\\');
    if base_name.is_empty() || base_name == " " {
        if !conv.state.in_preamble {
            let has_space = base_name == " "
                || cmd.syntax().children_with_tokens().skip(1).any(|e| {
                    matches!(
                        e.kind(),
                        SyntaxKind::TokenWhiteSpace | SyntaxKind::TokenLineBreak
                    )
                })
                || cmd.syntax().next_sibling_or_token().is_some_and(|e| {
                    matches!(
                        e.kind(),
                        SyntaxKind::TokenWhiteSpace | SyntaxKind::TokenLineBreak
                    )
                });
            if has_space {
                if matches!(conv.state.mode, ConversionMode::Math) {
                    output.push_str(" space ");
                } else if base_name == " " {
                    output.push(' ');
                }
            }
        }
        return;
    }

    // Handle preamble commands
    if conv.state.in_preamble {
        match base_name {
            "documentclass" => {
                // `\documentclass` is not in the spec with an arg pattern, so mitex
                // leaves `{article}` as a following `ItemCurly` sibling rather than a
                // required-argument clause. Read it from there.
                let class = conv
                    .get_required_arg(&cmd, 0)
                    .or_else(|| next_curly_sibling_content(cmd.syntax()));
                if let Some(class) = class {
                    conv.state.document_class = Some(class.trim().to_string());
                }
                return;
            }
            "title" => {
                conv.state.title = conv.extract_metadata_arg(&cmd);
                return;
            }
            "author" => {
                conv.state.author = conv.extract_metadata_arg(&cmd);
                return;
            }
            "date" => {
                conv.state.date = conv.extract_metadata_arg(&cmd);
                return;
            }
            "newcommand" | "renewcommand" | "providecommand" => {
                handle_newcommand(conv, &cmd);
                return;
            }
            "def" => {
                handle_def(conv, &cmd);
                return;
            }
            "newacronym" => {
                handle_newacronym(conv, &cmd);
                return;
            }
            "newglossaryentry" => {
                handle_newglossaryentry(conv, &cmd);
                return;
            }
            // Record the external backend (so citations keep `#cite`), then
            // drop the command. `\bibliographystyle`/`\nocite` are excluded:
            // they coexist with a manual `thebibliography`.
            "bibliography" | "addbibresource" | "bibdata" | "printbibliography" => {
                conv.citations.saw_external_bib = true;
                return;
            }
            // Preamble/setup commands to ignore
            "usepackage" | "RequirePackage" | "input" | "include" | "includeonly"
            | "bibliographystyle" | "maketitle" | "pagestyle"
            | "thispagestyle" | "pagenumbering" | "setcounter" | "addtocounter" 
            | "setlength" | "addtolength" | "newtheorem" | "theoremstyle" 
            | "allowdisplaybreaks" | "numberwithin" | "DeclareMathOperator"
            | "DeclarePairedDelimiter" | "sisetup" | "NewDocumentCommand"
            | "RenewDocumentCommand" | "ProvideDocumentCommand" | "DeclareDocumentCommand"
            // Layout and spacing
            | "geometry" | "onehalfspacing" | "doublespacing" | "singlespacing"
            | "linespread" | "baselinestretch" | "parindent" | "parskip"
            // AtBegin/AtEnd hooks
            | "makeatletter" | "makeatother" | "AtBeginDocument" | "AtEndDocument"
            // Environment definitions
            | "newenvironment" | "renewenvironment"
            // Hyperref and colors
            | "hypersetup" | "definecolor" | "colorlet"
            // Graphics
            | "graphicspath" | "DeclareGraphicsExtensions"
            // Captions and floats
            | "captionsetup" | "floatsetup"
            // Lists
            | "setlist"
            // Glossary and acronyms
            | "makeglossaries" | "printglossaries"
            // Table of contents
            | "tableofcontents" | "listoffigures" | "listoftables"
            // Citations
            | "nocite"
            // TeX primitives and conditionals
            | "newif" | "fi" | "else" | "or" 
            | "begingroup" | "endgroup" | "relax"
            // Keywords and IEEEtran specific commands
            | "IEEEkeywords" | "keywords" | "IEEEPARstart" | "IEEEpeerreviewmaketitle"
            // More preamble commands
            | "DeclareOption" | "ProcessOptions" | "ExecuteOptions"
            | "PackageWarning" | "PackageError" | "ClassWarning" | "ClassError"
            // Font and encoding setup
            | "DeclareRobustCommand" | "newrobustcmd" | "robustify"
            | "DeclareFontFamily" | "DeclareFontShape" | "DeclareSymbolFont"
            | "SetSymbolFont" | "DeclareMathSymbol" | "DeclareMathOperator*"
            // Listings and minted setup
            | "lstset" | "lstdefinestyle" | "lstdefinelanguage"
            | "usemintedstyle" | "setminted"
            // Additional formatting commands
            | "protect" | "unexpanded" | "expandafter" | "csname" | "endcsname"
            | "let" | "gdef" | "edef" | "xdef" | "futurelet"
            // Conditional flags (often used in preambles)
            | "iftrue" | "iffalse" | "ifx" | "ifnum" | "ifdim" | "ifcat" | "ifmmode" => {
                return;
            }
            _ => {}
        }
    }

    // Check for user-defined macros
    if let Some(macro_def) = conv.state.macros.get(base_name).cloned() {
        let expanded = expand_user_macro(conv, &cmd, &macro_def);
        output.push_str(&expanded);
        return;
    }

    // Plain TeX font switches take the rest of their group as the argument. In
    // math they select a math font, so convert them as the `\math..` commands.
    let base_name = match base_name {
        // `{\cos\tt}` would give `mono()`, a call with no body.
        "bf" | "it" | "rm" | "sf" | "tt" | "cal" | "displaystyle" | "textstyle"
            if matches!(conv.state.mode, ConversionMode::Math)
                && conv
                    .get_required_arg(&cmd, 0)
                    .is_none_or(|arg| arg.trim().is_empty()) =>
        {
            return;
        }
        "bf" | "it" | "rm" | "sf" | "tt" if matches!(conv.state.mode, ConversionMode::Math) => {
            match base_name {
                "bf" => "mathbf",
                "it" => "mathit",
                "rm" => "mathrm",
                "sf" => "mathsf",
                _ => "mathtt",
            }
        }
        _ => base_name,
    };

    // Handle document commands
    match base_name {
        // Section commands - Part gets special formatting with Roman numerals
        "part" => {
            // `\part*` keeps the part layout but drops the number entirely, so
            // it must not consume a part counter either.
            if takes_section_star(conv, &cmd) {
                conv.pending_section = Some(PendingSection::Part);
                return;
            }
            let title = conv
                .convert_required_arg(&cmd, 0)
                .or_else(|| conv.get_required_arg(&cmd, 0));
            let part_num = conv.state.next_counter("part");
            let roman = to_roman_numeral(part_num as usize);
            output.push_str("\n#v(2em)\n");
            output.push_str("#align(center)[\n");
            let _ = writeln!(output, "  #text(1.2em)[Part {}]", roman);
            let _ = writeln!(output, "  #v(0.5em)");
            if let Some(t) = title {
                let _ = writeln!(output, "  #text(2em, weight: \"bold\")[{}]", t);
            }
            output.push_str("]\n");
            output.push_str("#v(2em)\n\n");
        }
        "chapter" => {
            if takes_section_star(conv, &cmd) {
                conv.pending_section = Some(PendingSection::Heading { level: 0 });
                return;
            }
            let title = conv.get_required_arg(&cmd, 0).unwrap_or_default();
            output.push('\n');
            output.push_str("= ");
            output.push_str(&title);
            output.push('\n');
        }
        // Sectioning - depth relative to the document class (see section_base_level)
        "section" => {
            let base = section_base_level(conv.state.document_class.as_deref());
            convert_section(conv, &cmd, base, output);
        }
        "subsection" => {
            let base = section_base_level(conv.state.document_class.as_deref());
            convert_section(conv, &cmd, base + 1, output);
        }
        "subsubsection" => {
            let base = section_base_level(conv.state.document_class.as_deref());
            convert_section(conv, &cmd, base + 2, output);
        }
        "paragraph" => {
            let base = section_base_level(conv.state.document_class.as_deref());
            convert_section(conv, &cmd, base + 3, output);
        }
        "subparagraph" => {
            if takes_section_star(conv, &cmd) {
                conv.pending_section = Some(PendingSection::Subparagraph);
                return;
            }
            let title = conv.convert_required_arg(&cmd, 0).unwrap_or_default();
            output.push('\n');
            super::context::emit_typst_emph(&title, output);
            output.push('\n');
        }

        // Text in math. Plain text becomes a string, which is plain text in
        // math and survives as a call argument, where T -> L split `#text[a]`
        // into `#` and `\text{[a]}`. `*…*`, `_…_` and backticks are not markup
        // there, so the styled commands wrap the string in a math style.
        "textbf" | "textit" | "emph" | "texttt" | "textsf" | "text" | "textrm" | "textup"
        | "textnormal" | "mbox" | "makebox" | "hbox"
            if matches!(conv.state.mode, ConversionMode::Math) =>
        {
            let (style, wrapper) = match base_name {
                "textbf" => (Some("bold"), "#strong"),
                "textit" | "emph" => (Some("italic"), "#emph"),
                "texttt" => (Some("mono"), "#text"),
                "textsf" => (Some("sans"), "#text"),
                _ => (None, "#text"),
            };
            let arg = conv.get_required_text_arg(&cmd, 0);
            match (arg.as_deref().and_then(latex_text_to_typst_string), style) {
                (Some(string), Some(style)) => {
                    let _ = write!(output, "{style}({string}) ");
                }
                (Some(string), None) => {
                    let _ = write!(output, "{string} ");
                }
                // Text holding math or commands is converted as text and
                // embedded as markup: `\hbox{$\frac12$}` gave `#text[$\frac12$]`,
                // raw LaTeX.
                _ if style.is_some() || arg.is_some() => {
                    let content = convert_text_arg(conv, &cmd, 0);
                    let _ = write!(output, "{wrapper}[{content}] ");
                }
                _ => {}
            }
        }
        // In text, `\textsf`, `\rm` and `\sf` (math is handled above) select a
        // font family that has no portable Typst name, so keep the text
        // unstyled. A box keeps its converted content.
        "textsf" | "rm" | "sf" | "mbox" | "makebox" | "hbox" => {
            if let Some(content) = conv.convert_required_arg(&cmd, 0) {
                output.push_str(&content);
            }
        }
        "textbf" | "bf" => {
            let content = conv.convert_required_arg(&cmd, 0).unwrap_or_default();
            super::context::emit_typst_strong(&content, output);
        }
        "textit" | "it" | "emph" => {
            let content = conv.convert_required_arg(&cmd, 0).unwrap_or_default();
            super::context::emit_typst_emph(&content, output);
        }
        "texttt" | "tt" => {
            let content = conv
                .get_required_texttt_arg(&cmd, 0)
                .unwrap_or_default();
            let _ = write!(output, "`{}`", content);
        }
        "underline" => {
            // In math, `#underline[…]` takes its argument as markup; T -> L then
            // keeps the brackets, so each round trip added a pair.
            if matches!(conv.state.mode, ConversionMode::Math) {
                if let Some(arg) = conv.convert_required_math_arg(&cmd, 0) {
                    let _ = write!(output, "underline({}) ", arg);
                }
            } else {
                let content = conv.convert_required_arg(&cmd, 0).unwrap_or_default();
                let _ = write!(output, "#underline[{}]", content);
            }
        }
        "textsc" | "sc" => {
            let content = conv.convert_required_arg(&cmd, 0).unwrap_or_default();
            let _ = write!(output, "#smallcaps[{}]", content);
        }
        "textsuperscript" => {
            let content = conv.convert_required_arg(&cmd, 0).unwrap_or_default();
            let _ = write!(output, "#super[{}]", content);
        }
        "textsubscript" => {
            let content = conv.convert_required_arg(&cmd, 0).unwrap_or_default();
            let _ = write!(output, "#sub[{}]", content);
        }
        "text" | "textrm" | "textup" | "textnormal" => {
            if let Some(arg) = conv.get_required_arg(&cmd, 0) {
                if conv.in_math_text_block {
                    super::context::push_escaped_typst_text(&arg, output);
                } else {
                    output.push_str(&arg);
                }
            }
        }

        // Labels and references
        "label" => {
            let label = conv.get_required_arg(&cmd, 0).unwrap_or_default();
            let clean_label = sanitize_label(&label);
            // Inside math, a label attaches to its line via `#<..>`; keeping it
            // inline preserves per-row labels in align (issue #43).
            if conv.state.is_inside(&EnvironmentContext::Equation)
                || conv.state.is_inside(&EnvironmentContext::Align)
            {
                let _ = write!(output, "#{} ", typst_label(&clean_label));
            } else {
                output.push_str(&label_to_typst(&clean_label));
            }
        }
        "ref" | "autoref" | "cref" | "Cref" | "eqref" | "pageref" | "nameref" => {
            let ref_type = reference_type_from_latex_command(base_name).unwrap_or(ReferenceType::Basic);
            if let Some(label) = conv.get_required_arg(&cmd, 0) {
                let clean_label = sanitize_label(&label);
                let reference = Reference {
                    target: clean_label,
                    ref_type,
                };
                // Typst's `@ref` re-inserts a capitalized supplement ("Section 1"),
                // so drop a matching word the author already wrote (issue #43).
                match ref_type {
                    // `\eqref` renders "(2)", so the word before it is the
                    // author's prose: keep it and suppress Typst's supplement.
                    // The parentheses must be literal — a supplement-less
                    // `#ref` gives the bare number even under `"(1)"`.
                    ReferenceType::Equation => {
                        output.push('(');
                        output.push_str(&reference_to_typst_without_supplement(&reference));
                        output.push(')');
                    }
                    // A page reference renders as a bare number either way.
                    ReferenceType::Page => output.push_str(&reference_to_typst(&reference)),
                    _ => match classify_trailing_ref_supplement(output) {
                        Some((RefSupplement::FullWord, prefix_len)) => {
                            output.truncate(prefix_len);
                            conv.prose_url.on_output_truncated(output, output.len());
                            output.push_str(&reference_to_typst(&reference));
                        }
                        // Keep an author's abbreviation ("Eq.", "Sec.", "Fig.")
                        // and suppress Typst's full supplement, so the rendered
                        // text stays "Eq. 1" instead of "Eq. Equation 1".
                        Some((RefSupplement::Abbreviated, _)) => {
                            output.push_str(&reference_to_typst_without_supplement(&reference));
                        }
                        None => output.push_str(&reference_to_typst(&reference)),
                    },
                }
            } else {
                conv.state.pending_reference = Some(PendingReference { ref_type });
            }
        }

        // Citations - routed through shared citation semantics
        "cite" | "Cite" | "citep" | "citep*" | "citet" | "citet*" | "citeal"
        | "citealp" | "citealp*" | "citealt" | "citealt*"
        | "autocite" | "Autocite" | "textcite" | "Textcite"
        | "parencite" | "Parencite" | "footcite" | "Footcite"
        | "smartcite" | "Smartcite" | "supercite" | "fullcite"
        | "footfullcite" | "cites" | "Cites" | "textcites" | "Textcites"
        | "parencites" | "Parencites" | "autocites" | "Autocites"
        | "citeauthor" | "citeauthor*" | "citeyear" | "citeyearpar" => {
            let mode = citation_mode_from_latex_command(base_name).unwrap_or(CitationMode::Normal);
            let optional_args = [conv.get_optional_arg(&cmd, 0), conv.get_optional_arg(&cmd, 1)]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>();
            if let Some(keys) = conv.get_required_arg(&cmd, 0) {
                let (prefix, suffix) = optional_args_to_prefix_suffix(&optional_args);
                emit_citation_group(
                    &keys,
                    mode,
                    prefix,
                    suffix,
                    &mut conv.citations.pending,
                    output,
                );
            } else {
                conv.state.pending_citation = Some(PendingCitation {
                    mode,
                    optional_args,
                    current_optional_raw: String::new(),
                    collecting_optional: has_split_optional_citation_start(&cmd),
                });
            }
        }

        // URLs and hyperlinks
        "url" => {
            if let Some(url) = conv.get_required_arg(&cmd, 0) {
                let _ = write!(output, "#link(\"{}\")", url);
            }
        }
        "href" => {
            let url = conv.get_required_arg(&cmd, 0).unwrap_or_default();
            let text = conv.get_required_arg(&cmd, 1).unwrap_or_else(|| url.clone());
            let _ = write!(output, "#link(\"{}\")[{}]", url, text);
        }
        "hyperref" => {
            let previous_mode = conv.state.mode;
            conv.state.mode = ConversionMode::Text;
            let text = conv.convert_required_arg(&cmd, 0).unwrap_or_default();
            conv.state.mode = previous_mode;

            if let Some(label) = conv.get_optional_arg(&cmd, 0) {
                let clean_label = sanitize_label(&label);
                let _ = write!(output, "#link({})[{}]", typst_label(&clean_label), text);
            } else {
                output.push_str(&text);
            }
        }

        // Footnotes
        "footnote" => {
            let content = conv.convert_required_arg(&cmd, 0).unwrap_or_default();
            let _ = write!(output, "#footnote[{}]", content);
        }
        "footnotetext" => {
            let content = conv.convert_required_arg(&cmd, 0).unwrap_or_default();
            let _ = write!(output, "#footnote[{}]", content);
        }
        "footnotemark" => {
            output.push_str("#super[]");
        }

        // Graphics - use images module for proper parsing
        "includegraphics" => {
            let options = conv.get_optional_arg(&cmd, 0).unwrap_or_default();
            let path = conv.get_required_arg(&cmd, 0).unwrap_or_default();

            // Use the images module for proper parsing
            let attrs = ImageAttributes::parse(&options);
            let args = attrs.to_typst_args();

            if args.is_empty() {
                let _ = write!(output, "#image(\"{}\")", path);
            } else {
                let _ = write!(output, "#image(\"{}\", {})", path, args);
            }
        }

        // Caption
        "caption" => {
            let content = conv.get_converted_required_arg(&cmd, 0).unwrap_or_default();
            match conv.state.current_env() {
                EnvironmentContext::Figure => {
                    let _ = write!(output, "  )\n  #figure.caption[{}]\n", content);
                }
                EnvironmentContext::Table => {
                    let _ = write!(output, "  ), caption: [{}]", content);
                }
                _ => {
                    let _ = write!(output, "[{}]", content);
                }
            }
        }

        // List item
        "item" => {
            output.push('\n');
            for _ in 0..conv.state.indent {
                output.push(' ');
            }
            match conv.state.current_env() {
                EnvironmentContext::Enumerate => {
                    // Keep the `+` marker; render a custom `\item[..]` label in
                    // the body.
                    if let Some(label) = conv.convert_optional_arg(&cmd, 0) {
                        let _ = write!(output, "+ {} ", label);
                    } else {
                        output.push_str("+ ");
                    }
                    conv.state.suppress_next_space = true;
                }
                EnvironmentContext::Description => {
                    // Typst term list: `/ term: desc`. A bare `\item` needs an
                    // empty term (`/ :`) to still parse as a term list (#32).
                    if let Some(term) = conv.convert_optional_arg(&cmd, 0) {
                        let _ = write!(output, "/ {}: ", term);
                    } else {
                        output.push_str("/ : ");
                    }
                    conv.state.suppress_next_space = true;
                }
                _ => {
                    if let Some(label) = conv.convert_optional_arg(&cmd, 0) {
                        let _ = write!(output, "- {} ", label);
                    } else {
                        output.push_str("- ");
                    }
                    conv.state.suppress_next_space = true;
                }
            }
        }

        // Math operators (in math mode)
        // \operatorname and \operatorname* - handled via pending_op state machine
        "operatorname" | "operatorname*" => {
            let is_starred = base_name == "operatorname*";

            // Try to get the argument (if parsed as part of the command)
            if let Some(content) = conv.convert_required_arg(&cmd, 0) {
                let raw = conv.get_required_arg(&cmd, 0).unwrap_or_default();
                let op = operator_name_call(&raw, &content);
                // operatorname* implies limits, operatorname does not
                if is_starred {
                    let _ = write!(output, "limits({}) ", op);
                } else {
                    let _ = write!(output, "{} ", op);
                }
            } else {
                // Argument not captured, set pending state for next ItemCurly
                conv.state.pending_op = Some(PendingOperator { is_limits: is_starred });
            }
        }

        // Plain TeX infix fractions: the operands are the material before and
        // after the command within its group.
        "over" | "choose" | "atop" | "brack" | "brace" => {
            let operand = |conv: &mut LatexConverter, index| {
                let converted = conv.convert_required_math_arg(&cmd, index).unwrap_or_default();
                let trimmed = converted.trim();
                if trimmed.is_empty() {
                    "zws".to_string()
                } else {
                    trimmed.to_string()
                }
            };
            let (top, bottom) = (operand(conv, 0), operand(conv, 1));
            let _ = match base_name {
                "over" => write!(output, "frac({top}, {bottom})"),
                "choose" => write!(output, "binom({top}, {bottom})"),
                // Typst has no fraction without a rule. A one-column matrix
                // stacks the operands the same way, with matrix row spacing.
                "atop" => write!(output, "mat(delim: #none, {top}; {bottom})"),
                "brack" => write!(output, "mat(delim: \"[\", {top}; {bottom})"),
                _ => write!(output, "mat(delim: \"{{\", {top}; {bottom})"),
            };
        }
        // Typst's `scripts` is the counterpart of `limits`.
        "nolimits" => {
            if let Some(base) = conv.convert_required_math_arg(&cmd, 0) {
                if !base.trim().is_empty() {
                    let _ = write!(output, "scripts({})", base.trim());
                }
            }
        }

        // Math fractions. Numerator/denominator are math content, so render them
        // by the math rule even on the document/CLI path (issue #35): otherwise
        // `\frac{AB}{CD}` leaks `AB/CD` (uncompilable `unknown variable: AB`).
        "frac" | "dfrac" | "tfrac" | "cfrac" | "binom" | "dbinom" | "tbinom" => {
            let num = conv.convert_required_math_arg(&cmd, 0).unwrap_or_default();
            let den = conv.convert_required_math_arg(&cmd, 1).unwrap_or_default();

            // `\frac` and `\tfrac` may use slash notation
            if matches!(base_name, "frac" | "tfrac")
                && conv.state.options.frac_to_slash
                && conv.is_simple_term(&num)
                && conv.is_simple_term(&den)
                && !is_script_base(cmd.syntax())
            {
                // The space keeps a following letter out of the denominator.
                let _ = write!(output, "{}/{} ", num.trim(), den.trim());
            } else {
                let function = if base_name.ends_with("binom") { "binom" } else { "frac" };
                let call = format!("{function}({}, {})", num.trim(), den.trim());
                let _ = match base_name {
                    "dfrac" | "dbinom" => write!(output, "display({call})"),
                    "tfrac" | "tbinom" => write!(output, "inline({call})"),
                    _ => output.write_str(&call),
                };
            }
        }

        // Math roots
        "sqrt" => {
            // The index is math too: `\sqrt[\alpha]{z}` gave `root(\ alpha, z)`.
            let previous = conv.state.mode;
            conv.state.mode = ConversionMode::Math;
            let opt = conv.convert_optional_arg(&cmd, 0);
            conv.state.mode = previous;
            let content = conv.convert_required_math_arg(&cmd, 0).unwrap_or_default();
            if let Some(n) = opt {
                let n = protect_top_level_comma(&n);
                let _ = write!(output, "root({}, {})", n, content);
            } else {
                let _ = write!(output, "sqrt({})", content);
            }
        }

        // Math-only commands: their argument must render by the math rule even
        // on the markup path, or `\vec{PC}` leaks `arrow(PC)` (issue #35).
        "hat" | "widehat" | "tilde" | "widetilde" | "bar" | "overline" | "vec"
        | "overrightarrow" | "overleftarrow" | "overleftrightarrow" | "dot" | "ddot"
        | "dddot" | "ddddot" | "overbrace" | "underbrace" | "check" | "mathring"
        | "acute" | "grave" | "breve" => {
            if let Some(arg) = conv.convert_required_math_arg(&cmd, 0) {
                let accent = match base_name {
                    "widehat" => "hat",
                    "widetilde" => "tilde",
                    "bar" => "overline",
                    // Typst has no `overrightarrow`/`overleftarrow` accents; map
                    // to the directional `arrow` variants (issue #35).
                    "vec" | "overrightarrow" => "arrow",
                    "overleftarrow" => "arrow.l",
                    "overleftrightarrow" => "arrow.l.r",
                    "ddot" => "dot.double",
                    "dddot" => "dot.triple",
                    "ddddot" => "dot.quad",
                    // Typst names the háček `caron` and the ring `circle`; the
                    // generic fallback wrote `check(H)`, which does not exist.
                    "check" => "caron",
                    "mathring" => "circle",
                    other => other,
                };
                let _ = write!(output, "{accent}({arg}) ");
            }
        }
        // Equation numbering is Typst's to decide.
        "nonumber" | "notag" if matches!(conv.state.mode, ConversionMode::Math) => {}
        "cr" if matches!(conv.state.mode, ConversionMode::Math)
            || matches!(conv.state.current_env(), EnvironmentContext::Tabular) =>
        {
            conv.push_row_break(output);
        }
        "mathbf" => {
            // \mathbf{x} -> upright(bold(x)) for proper bold upright. Argument is
            // math content, so render it by the math rule on every path (issue #35).
            if let Some(content) = conv.convert_required_math_arg(&cmd, 0) {
                let _ = write!(output, "upright(bold({})) ", content);
            }
        }
        "boldsymbol" | "bm" | "pmb" => {
            // \boldsymbol, \bm and \pmb (poor man's bold) all use bold()
            if let Some(content) = conv.convert_required_math_arg(&cmd, 0) {
                let _ = write!(output, "bold({}) ", content);
            }
        }
        "mathit" | "mathnormal" => {
            if let Some(content) = conv.convert_required_math_arg(&cmd, 0) {
                let _ = write!(output, "italic({}) ", content);
            }
        }
        "mathrm" => {
            // Check for special case: \mathrm{d} -> dif (differential)
            if let Some(content) = conv.convert_required_math_arg(&cmd, 0) {
                if content.trim() == "d" || content.trim() == "dif" {
                    output.push_str("dif ");
                } else {
                    let _ = write!(output, "upright({}) ", content);
                }
            }
        }
        // `\displaystyle`/`\textstyle` are scoped by `visit_elements`. The
        // parser gives the two script-size switches the rest of their group
        // (up to `&` or `\\`) as an argument, which becomes `script(…)` or
        // `sscript(…)`.
        "scriptstyle" | "scriptscriptstyle" => {
            if let Some(content) = conv.convert_required_math_arg(&cmd, 0) {
                let trimmed = content.trim();
                if !trimmed.is_empty() {
                    let style = if base_name == "scriptstyle" { "script" } else { "sscript" };
                    let _ = write!(output, "{style}({trimmed}) ");
                }
            }
        }
        // Typst spells the circled OPERATORS with a `.o` suffix, the same forms
        // `\odot`/`\oplus`/... already map to, so `\textcircled{\cdot}` is
        // `dot.o` rather than a bare `dot`. There is no general circled-anything
        // construction, so any other content keeps the fallback: the inner
        // content alone, which at least stays faithful to what it wraps.
        "textcircled" => {
            if let Some(content) = conv.convert_required_arg(&cmd, 0) {
                let trimmed = content.trim();
                if !trimmed.is_empty() {
                    output.push_str(circled_operator(trimmed).unwrap_or(trimmed));
                    output.push(' ');
                }
            }
        }
        // amsfonts keeps `\Bbb` as an old name for `\mathbb`.
        "mathbb" | "Bbb" => {
            if let Some(content) = conv.get_required_arg(&cmd, 0) {
                let content = content.trim();
                // Only use short forms for standard number sets that Typst supports as symbols
                if ["R", "Z", "N", "C", "Q"].contains(&content) {
                    let c = content.chars().next().unwrap();
                    let _ = write!(output, "{}{} ", c, c);
                } else if let Some(content) = conv.convert_required_math_arg(&cmd, 0) {
                    // Converted, or `\mathbb{\chi}` gave `bb(\ chi)`.
                    let _ = write!(output, "bb({}) ", content);
                }
            }
        }
        "mathcal" => {
            if let Some(content) = conv.convert_required_math_arg(&cmd, 0) {
                let _ = write!(output, "cal({}) ", content);
            }
        }
        "mathfrak" => {
            if let Some(content) = conv.convert_required_math_arg(&cmd, 0) {
                let _ = write!(output, "frak({}) ", content);
            }
        }
        "mathsf" => {
            if let Some(content) = conv.convert_required_math_arg(&cmd, 0) {
                let _ = write!(output, "sans({}) ", content);
            }
        }
        "mathtt" => {
            if let Some(content) = conv.convert_required_math_arg(&cmd, 0) {
                let _ = write!(output, "mono({}) ", content);
            }
        }
        "mathscr" => {
            if let Some(content) = conv.convert_required_math_arg(&cmd, 0) {
                let _ = write!(output, "scr({}) ", content);
            }
        }
        "cancel" => {
            let content = conv.convert_required_math_arg(&cmd, 0).unwrap_or_default();
            let _ = write!(output, "cancel({})", content.trim());
        }
        // Boxed content - handle differently in math vs text mode
        // `\fbox` takes text even in math: `\fbox{$x$}` holds its own math.
        "fbox" | "framebox" if conv.state.mode == ConversionMode::Math => {
            let arg = convert_text_arg(conv, &cmd, 0);
            let _ = write!(
                output,
                "#box(stroke: 0.5pt, inset: 2pt, baseline: 20%)[{arg}] "
            );
        }
        "boxed" | "fbox" | "framebox" => {
            let arg = conv.convert_required_arg(&cmd, 0).unwrap_or_default();
            if conv.state.mode == ConversionMode::Math {
                // In math mode, wrap with $...$ for math content
                let _ = write!(
                    output,
                    "#box(stroke: 0.5pt, inset: 2pt, baseline: 20%)[$ {} $] ",
                    arg.trim()
                );
            } else {
                // In text mode, output directly without math wrapper
                let _ = write!(
                    output,
                    "#box(stroke: 0.5pt, inset: 2pt)[{}] ",
                    arg.trim()
                );
            }
        }

        // Equation tag (custom numbering)
        "tag" | "tag*" => {
            // \tag{label} - custom equation number
            // In Typst, we can simulate this with right-aligned text
            if let Some(content) = conv.convert_required_arg(&cmd, 0) {
                // Use #h(1fr) to push to the right, wrap in parentheses
                let _ = write!(output, " #h(1fr) \"({})\"", content.trim());
            }
        }

        // With no argument pattern in mitex, siunitx's braced groups arrive as
        // following siblings (issue #40), so collect them for `emit_siunitx`.
        "SI" | "si" | "qty" | "num" | "unit" | "ang" => {
            let (kind, needed) = match base_name {
                "SI" | "qty" => (SiunitxKind::NumberUnit, 2),
                "num" => (SiunitxKind::NumberOnly, 1),
                "ang" => (SiunitxKind::Angle, 1),
                // "si" | "unit"
                _ => (SiunitxKind::UnitOnly, 1),
            };
            begin_siunitx(conv, &cmd, kind, needed, output);
        }

        // =====================================================================
        // physics package commands
        // =====================================================================

        // --- Automatic bracing ---
        "pqty" => {
            // \pqty{x} → lr((x))  -- auto-sized parentheses
            if let Some(content) = conv.convert_required_math_arg(&cmd, 0) {
                let _ = write!(output, "lr(({}))", content.trim());
            }
        }
        "bqty" => {
            // \bqty{x} → lr([x])  -- auto-sized brackets
            if let Some(content) = conv.convert_required_math_arg(&cmd, 0) {
                let _ = write!(output, "lr([{}])", content.trim());
            }
        }
        "Bqty" => {
            // \Bqty{x} → lr({x})  -- auto-sized braces
            if let Some(content) = conv.convert_required_math_arg(&cmd, 0) {
                let _ = write!(output, "lr({{ {} }})", content.trim());
            }
        }
        "vqty" => {
            // \vqty{x} → abs(x)  -- auto-sized vertical bars
            if let Some(content) = conv.convert_required_math_arg(&cmd, 0) {
                let _ = write!(output, "abs({})", content.trim());
            }
        }
        "abs" | "absolutevalue" | "abs*" => {
            // \abs{x} → abs(x)   \abs*{x} → abs(x)  (star = no auto-resize, ignored in Typst)
            if let Some(content) = conv.convert_required_math_arg(&cmd, 0) {
                let _ = write!(output, "abs({})", content.trim());
            }
        }
        "norm" | "norm*" => {
            // \norm{x} → norm(x)
            if let Some(content) = conv.convert_required_math_arg(&cmd, 0) {
                let _ = write!(output, "norm({})", content.trim());
            }
        }
        "eval" | "evaluated" | "eval*" => {
            // \eval{x}_a^b → lr(x |)_a^b
            // Simplified: output the content with a right vertical bar
            if let Some(content) = conv.convert_required_math_arg(&cmd, 0) {
                let _ = write!(output, "lr(. {} bar.v)", content.trim());
            }
        }
        "order" => {
            // \order{x^2} → cal(O)(x^2)
            if let Some(content) = conv.convert_required_math_arg(&cmd, 0) {
                let _ = write!(output, "cal(O) lr(({})) ", content.trim());
            }
        }
        "comm" | "commutator" | "comm*" => {
            // \comm{A}{B} → [A, B]
            let a = conv.convert_required_math_arg(&cmd, 0).unwrap_or_default();
            let b = conv.convert_required_math_arg(&cmd, 1).unwrap_or_default();
            let _ = write!(output, "lr([{}, {}])", a.trim(), b.trim());
        }
        "acomm" | "acommutator" | "anticommutator" | "acomm*"
        | "pb" | "poissonbracket" | "pb*" => {
            // \acomm{A}{B} → {A, B}
            let a = conv.convert_required_math_arg(&cmd, 0).unwrap_or_default();
            let b = conv.convert_required_math_arg(&cmd, 1).unwrap_or_default();
            let _ = write!(output, "lr({{ {}, {} }})", a.trim(), b.trim());
        }

        // --- Vector notation ---
        "vb" | "vectorbold" => {
            // \vb{a} → bold(a)   \vb*{a} → bold(italic(a))
            if let Some(content) = conv.convert_required_math_arg(&cmd, 0) {
                let _ = write!(output, "bold({})", content.trim());
            }
        }
        "va" | "vectorarrow" => {
            // \va{a} → accent(bold(a), arrow.r)
            // Use arrow.r to match T2L's accent() recognition (arrow.r → \overrightarrow)
            if let Some(content) = conv.convert_required_math_arg(&cmd, 0) {
                let _ = write!(output, "accent(bold({}), arrow.r)", content.trim());
            }
        }
        "vu" | "vectorunit" => {
            // \vu{a} → accent(bold(a), hat)
            if let Some(content) = conv.convert_required_math_arg(&cmd, 0) {
                let _ = write!(output, "accent(bold({}), hat)", content.trim());
            }
        }

        // --- Vector calculus operators (with optional argument) ---
        "grad" | "gradient" => {
            // \grad → nabla    \grad{Ψ} → nabla Ψ
            if let Some(content) = conv.convert_required_math_arg(&cmd, 0) {
                let c = content.trim();
                if c.is_empty() {
                    output.push_str("nabla ");
                } else {
                    let _ = write!(output, "nabla {} ", c);
                }
            } else {
                output.push_str("nabla ");
            }
        }
        "divergence" => {
            // \divergence → nabla dot.op   \divergence{A} → nabla dot.op A
            if let Some(content) = conv.convert_required_math_arg(&cmd, 0) {
                let c = content.trim();
                if c.is_empty() {
                    output.push_str("nabla dot.op ");
                } else {
                    let _ = write!(output, "nabla dot.op {} ", c);
                }
            } else {
                output.push_str("nabla dot.op ");
            }
        }
        "curl" => {
            // \curl → nabla times   \curl{A} → nabla times A
            if let Some(content) = conv.convert_required_math_arg(&cmd, 0) {
                let c = content.trim();
                if c.is_empty() {
                    output.push_str("nabla times ");
                } else {
                    let _ = write!(output, "nabla times {} ", c);
                }
            } else {
                output.push_str("nabla times ");
            }
        }
        "laplacian" => {
            // \laplacian → nabla^2   \laplacian{Ψ} → nabla^2 Ψ
            if let Some(content) = conv.convert_required_math_arg(&cmd, 0) {
                let c = content.trim();
                if c.is_empty() {
                    output.push_str("nabla^2 ");
                } else {
                    let _ = write!(output, "nabla^2 {} ", c);
                }
            } else {
                output.push_str("nabla^2 ");
            }
        }

        // --- Inline fraction ---
        "flatfrac" => {
            // \flatfrac{a}{b} → a / b (inline form)
            let a = conv.convert_required_math_arg(&cmd, 0).unwrap_or_default();
            let b = conv.convert_required_math_arg(&cmd, 1).unwrap_or_default();
            let _ = write!(output, "{} / {} ", a.trim(), b.trim());
        }

        // --- Derivatives ---
        "dd" | "differential" => {
            // \dd → d (upright)
            // \dd{x} → dif x  (with argument)
            // \dd[n]{x} → dif^n x
            let opt_n = conv.get_optional_arg(&cmd, 0);
            let arg = conv.convert_required_math_arg(&cmd, 0);
            match (opt_n, arg) {
                (Some(n), Some(x)) => {
                    let _ = write!(output, "dif^{} {} ", n.trim(), x.trim());
                }
                (None, Some(x)) => {
                    let _ = write!(output, "dif {} ", x.trim());
                }
                _ => {
                    output.push_str("dif ");
                }
            }
        }
        "dv" | "derivative" | "dv*" => {
            // \dv{f}{x} → frac(dif f, dif x)
            // \dv*{f}{x} → dif f slash dif x  (inline form)
            let is_starred = base_name.ends_with('*');
            let opt_n = conv.get_optional_arg(&cmd, 0);
            let arg1 = conv.convert_required_math_arg(&cmd, 0).unwrap_or_default();
            let arg2 = conv.convert_required_math_arg(&cmd, 1);
            if is_starred {
                // Inline form: \dv*{f}{x} → dif f slash dif x
                if let Some(n) = opt_n {
                    match arg2 {
                        Some(x) => {
                            let _ = write!(
                                output,
                                "dif^{} {} / dif {}^{} ",
                                n.trim(),
                                arg1.trim(),
                                x.trim(),
                                n.trim()
                            );
                        }
                        None => {
                            let _ = write!(
                                output,
                                "dif^{} / dif {}^{} ",
                                n.trim(),
                                arg1.trim(),
                                n.trim()
                            );
                        }
                    }
                } else {
                    match arg2 {
                        Some(x) => {
                            let _ = write!(output, "dif {} / dif {} ", arg1.trim(), x.trim());
                        }
                        None => {
                            let _ = write!(output, "dif / dif {} ", arg1.trim());
                        }
                    }
                }
            } else {
                match (opt_n, arg2) {
                    (Some(n), Some(x)) => {
                        let _ = write!(
                            output,
                            "frac(dif^{} {}, dif {}^{}) ",
                            n.trim(), arg1.trim(), x.trim(), n.trim()
                        );
                    }
                    (None, Some(x)) => {
                        let _ = write!(
                            output,
                            "frac(dif {}, dif {}) ",
                            arg1.trim(), x.trim()
                        );
                    }
                    _ => {
                        let _ = write!(
                            output,
                            "frac(dif, dif {}) ",
                            arg1.trim()
                        );
                    }
                }
            }
        }
        "pdv" | "pderivative" | "partialderivative" | "pdv*" => {
            let is_starred = base_name.ends_with('*');
            let opt_n = conv.get_optional_arg(&cmd, 0);
            let arg1 = conv.convert_required_math_arg(&cmd, 0).unwrap_or_default();
            let arg2 = conv.convert_required_math_arg(&cmd, 1);
            let arg3 = conv.convert_required_math_arg(&cmd, 2);
            if is_starred {
                // Inline form: \pdv*{f}{x} → diff f slash diff x
                match (opt_n, arg2, arg3) {
                    (Some(n), Some(x), Some(y)) => {
                        let _ = write!(
                            output,
                            "diff^{} {} / diff {} diff {} ",
                            n.trim(),
                            arg1.trim(),
                            x.trim(),
                            y.trim()
                        );
                    }
                    (None, Some(x), Some(y)) => {
                        let _ = write!(
                            output,
                            "diff^2 {} / diff {} diff {} ",
                            arg1.trim(),
                            x.trim(),
                            y.trim()
                        );
                    }
                    (Some(n), Some(x), None) => {
                        let _ = write!(
                            output,
                            "diff^{} {} / diff {}^{} ",
                            n.trim(),
                            arg1.trim(),
                            x.trim(),
                            n.trim()
                        );
                    }
                    (None, Some(x), None) => {
                        let _ = write!(output, "diff {} / diff {} ", arg1.trim(), x.trim());
                    }
                    _ => {
                        let _ = write!(output, "diff / diff {} ", arg1.trim());
                    }
                }
            } else {
                match (opt_n, arg2, arg3) {
                    (Some(n), Some(x), Some(y)) => {
                        let _ = write!(
                            output,
                            "frac(diff^{} {}, diff {} diff {}) ",
                            n.trim(), arg1.trim(), x.trim(), y.trim()
                        );
                    }
                    (None, Some(x), Some(y)) => {
                        let _ = write!(
                            output,
                            "frac(diff^2 {}, diff {} diff {}) ",
                            arg1.trim(), x.trim(), y.trim()
                        );
                    }
                    (Some(n), Some(x), None) => {
                        let _ = write!(
                            output,
                            "frac(diff^{} {}, diff {}^{}) ",
                            n.trim(), arg1.trim(), x.trim(), n.trim()
                        );
                    }
                    (None, Some(x), None) => {
                        let _ = write!(
                            output,
                            "frac(diff {}, diff {}) ",
                            arg1.trim(), x.trim()
                        );
                    }
                    _ => {
                        let _ = write!(
                            output,
                            "frac(diff, diff {}) ",
                            arg1.trim()
                        );
                    }
                }
            }
        }
        "fdv" | "fderivative" | "functionalderivative" | "fdv*" => {
            let is_starred = base_name.ends_with('*');
            let opt_n = conv.get_optional_arg(&cmd, 0);
            let arg1 = conv.convert_required_math_arg(&cmd, 0).unwrap_or_default();
            let arg2 = conv.convert_required_math_arg(&cmd, 1);
            if is_starred {
                if let Some(n) = opt_n {
                    match arg2 {
                        Some(g) => {
                            let _ = write!(
                                output,
                                "delta^{} {} / delta {}^{} ",
                                n.trim(),
                                arg1.trim(),
                                g.trim(),
                                n.trim()
                            );
                        }
                        None => {
                            let _ = write!(
                                output,
                                "delta^{} / delta {}^{} ",
                                n.trim(),
                                arg1.trim(),
                                n.trim()
                            );
                        }
                    }
                } else {
                    match arg2 {
                        Some(g) => {
                            let _ = write!(output, "delta {} / delta {} ", arg1.trim(), g.trim());
                        }
                        None => {
                            let _ = write!(output, "delta / delta {} ", arg1.trim());
                        }
                    }
                }
            } else if let Some(n) = opt_n {
                match arg2 {
                    Some(g) => {
                        let _ = write!(
                            output,
                            "frac(delta^{} {}, delta {}^{}) ",
                            n.trim(),
                            arg1.trim(),
                            g.trim(),
                            n.trim()
                        );
                    }
                    None => {
                        let _ = write!(
                            output,
                            "frac(delta^{}, delta {}^{}) ",
                            n.trim(),
                            arg1.trim(),
                            n.trim()
                        );
                    }
                }
            } else {
                match arg2 {
                    Some(g) => {
                        let _ = write!(
                            output,
                            "frac(delta {}, delta {}) ",
                            arg1.trim(),
                            g.trim()
                        );
                    }
                    None => {
                        let _ = write!(output, "frac(delta, delta {}) ", arg1.trim());
                    }
                }
            }
        }
        "var" | "variation" => {
            // \var{F[g]} → delta F[g]
            if let Some(content) = conv.convert_required_math_arg(&cmd, 0) {
                let _ = write!(output, "delta {} ", content.trim());
            } else {
                output.push_str("delta ");
            }
        }

        // --- Dirac bra-ket notation ---
        "ket" | "ket*" => {
            // \ket{ψ} → lr(| ψ ⟩)
            if let Some(content) = conv.convert_required_math_arg(&cmd, 0) {
                let _ = write!(output, "lr(| {} chevron.r)", content.trim());
            }
        }
        "bra" | "bra*" => {
            // \bra{ψ} → lr(⟨ ψ |)
            if let Some(content) = conv.convert_required_math_arg(&cmd, 0) {
                let _ = write!(output, "lr(chevron.l {} |)", content.trim());
            }
        }
        "braket" | "innerproduct" | "ip" | "braket*" => {
            // \braket{a}{b} → lr(⟨ a | b ⟩)
            // \braket{a} → lr(⟨ a | a ⟩)
            let a = conv.convert_required_math_arg(&cmd, 0).unwrap_or_default();
            let b = conv
                .convert_required_math_arg(&cmd, 1)
                .filter(|value| !value.trim().is_empty());
            match b {
                Some(b) => {
                    let _ = write!(
                        output,
                        "lr(chevron.l {} | {} chevron.r)",
                        a.trim(), b.trim()
                    );
                }
                None => {
                    let a_trimmed = a.trim();
                    let _ = write!(
                        output,
                        "lr(chevron.l {} | {} chevron.r)",
                        a_trimmed, a_trimmed
                    );
                }
            }
        }
        "dyad" | "outerproduct" | "ketbra" | "op" | "dyad*" => {
            // \dyad{a}{b} → lr(| a ⟩) lr(⟨ b |)
            // \dyad{a} → lr(| a ⟩) lr(⟨ a |)
            let a = conv.convert_required_math_arg(&cmd, 0).unwrap_or_default();
            let b = conv.convert_required_math_arg(&cmd, 1);
            let b_val = b.as_deref().unwrap_or(a.trim());
            let _ = write!(
                output,
                "lr(| {} chevron.r) lr(chevron.l {} |)",
                a.trim(), b_val.trim()
            );
        }
        "expval" | "expectationvalue" | "ev" | "expval*" | "ev*" => {
            // \expval{A} → lr(⟨ A ⟩)
            // \expval{A}{Ψ} → lr(⟨ Ψ | A | Ψ ⟩)
            let op = conv.convert_required_math_arg(&cmd, 0).unwrap_or_default();
            let state = conv.convert_required_math_arg(&cmd, 1);
            match state {
                Some(psi) => {
                    let _ = write!(
                        output,
                        "lr(chevron.l {} | {} | {} chevron.r)",
                        psi.trim(), op.trim(), psi.trim()
                    );
                }
                None => {
                    let _ = write!(
                        output,
                        "lr(chevron.l {} chevron.r)",
                        op.trim()
                    );
                }
            }
        }
        "vev" => {
            // \vev{A} → lr(⟨ 0 | A | 0 ⟩)
            if let Some(op) = conv.convert_required_math_arg(&cmd, 0) {
                let _ = write!(
                    output,
                    "lr(chevron.l 0 | {} | 0 chevron.r)",
                    op.trim()
                );
            }
        }
        "mel" | "matrixelement" | "matrixel" | "mel*" => {
            // \mel{n}{A}{m} → lr(⟨ n | A | m ⟩)
            let n = conv.convert_required_math_arg(&cmd, 0).unwrap_or_default();
            let a = conv.convert_required_math_arg(&cmd, 1).unwrap_or_default();
            let m = conv.convert_required_math_arg(&cmd, 2).unwrap_or_default();
            let _ = write!(
                output,
                "lr(chevron.l {} | {} | {} chevron.r)",
                n.trim(), a.trim(), m.trim()
            );
        }

        // --- Quick quad text ---
        "qq" | "qqtext" => {
            // \qq{word or phrase} → quad "word or phrase" quad
            // Use get_required_arg (raw text) since qq content is plain text, not math
            if let Some(content) = conv.get_required_arg(&cmd, 0) {
                let _ = write!(output, "quad \"{}\" quad ", content.trim());
            }
        }
        "qc" | "qcomma" => {
            output.push_str(", quad ");
        }
        "qcc" => {
            output.push_str("quad \"c.c.\" quad ");
        }
        "qif" | "qthen" | "qelse" | "qotherwise" | "qunless"
        | "qgiven" | "qusing" | "qassume" | "qsince" | "qlet"
        | "qfor" | "qall" | "qeven" | "qodd" | "qinteger"
        | "qand" | "qor" | "qas" | "qin" => {
            if let Some(text) = crate::data::physics::get_qq_text(base_name) {
                let _ = write!(output, "quad \"{}\" quad ", text);
            }
        }

        // --- Matrix macros ---
        "mqty" | "matrixquantity" | "pmqty" => {
            // \mqty(...) / \pmqty{...} → mat(...)
            if let Some(content) = conv.get_required_arg(&cmd, 0) {
                let converted = convert_matrix_body(&content);
                let _ = write!(output, "mat({})", converted);
            }
        }
        "bmqty" => {
            // \bmqty{...} → mat(delim: \"[\", ...)
            if let Some(content) = conv.get_required_arg(&cmd, 0) {
                let converted = convert_matrix_body(&content);
                let _ = write!(output, "mat(delim: \"[\", {})", converted);
            }
        }
        "vmqty" | "mdet" | "matrixdeterminant" => {
            // \vmqty{...} / \mdet{...} → mat(delim: \"|\", ...)
            if let Some(content) = conv.get_required_arg(&cmd, 0) {
                let converted = convert_matrix_body(&content);
                let _ = write!(output, "mat(delim: \"|\", {})", converted);
            }
        }
        "Pmqty" => {
            // \Pmqty{...} → mat(delim: \"(\", ...) (lgroup style - approximate)
            if let Some(content) = conv.get_required_arg(&cmd, 0) {
                let converted = convert_matrix_body(&content);
                let _ = write!(output, "mat(delim: \"(\", {})", converted);
            }
        }
        "smqty" | "smallmatrixquantity" | "spmqty" => {
            // Small matrix variants → same as mat() (Typst handles sizing)
            if let Some(content) = conv.get_required_arg(&cmd, 0) {
                let converted = convert_matrix_body(&content);
                let _ = write!(output, "mat({})", converted);
            }
        }
        "sbmqty" => {
            if let Some(content) = conv.get_required_arg(&cmd, 0) {
                let converted = convert_matrix_body(&content);
                let _ = write!(output, "mat(delim: \"[\", {})", converted);
            }
        }
        "svmqty" | "smdet" | "smallmatrixdeterminant" => {
            if let Some(content) = conv.get_required_arg(&cmd, 0) {
                let converted = convert_matrix_body(&content);
                let _ = write!(output, "mat(delim: \"|\", {})", converted);
            }
        }
        "sPmqty" => {
            if let Some(content) = conv.get_required_arg(&cmd, 0) {
                let converted = convert_matrix_body(&content);
                let _ = write!(output, "mat(delim: \"(\", {})", converted);
            }
        }

        // --- Matrix generators ---
        "imat" | "identitymatrix" => {
            // \imat{n} → generate n×n identity matrix
            let n: usize = conv
                .get_required_arg(&cmd, 0)
                .and_then(|s| s.trim().parse().ok())
                .unwrap_or(2);
            let mut rows = Vec::new();
            for i in 0..n {
                let mut cols = Vec::new();
                for j in 0..n {
                    cols.push(if i == j { "1" } else { "0" });
                }
                rows.push(cols.join(", "));
            }
            let _ = write!(output, "mat({})", rows.join("; "));
        }
        "xmat" | "xmatrix" => {
            // \xmat{x}{n}{m} → n×m matrix filled with x
            let x = conv.get_required_arg(&cmd, 0).unwrap_or_else(|| "0".into());
            let n: usize = conv
                .get_required_arg(&cmd, 1)
                .and_then(|s| s.trim().parse().ok())
                .unwrap_or(2);
            let m: usize = conv
                .get_required_arg(&cmd, 2)
                .and_then(|s| s.trim().parse().ok())
                .unwrap_or(2);
            let row = vec![x.trim(); m].join(", ");
            let rows = vec![row; n].join("; ");
            let _ = write!(output, "mat({})", rows);
        }
        "zmat" | "zeromatrix" => {
            // \zmat{n}{m} → n×m zero matrix (or \zmat{n} → n×n)
            let n: usize = conv
                .get_required_arg(&cmd, 0)
                .and_then(|s| s.trim().parse().ok())
                .unwrap_or(2);
            let m: usize = conv
                .get_required_arg(&cmd, 1)
                .and_then(|s| s.trim().parse().ok())
                .unwrap_or(n);
            let row = vec!["0"; m].join(", ");
            let rows = vec![row; n].join("; ");
            let _ = write!(output, "mat({})", rows);
        }
        "pmat" | "paulimatrix" => {
            // \pmat{n} → nth Pauli matrix
            let idx = conv.get_required_arg(&cmd, 0).unwrap_or_else(|| "0".into());
            let body = match idx.trim() {
                "0" => "1, 0; 0, 1",
                "1" | "x" => "0, 1; 1, 0",
                "2" | "y" => "0, -i; i, 0",
                "3" | "z" => "1, 0; 0, -1",
                _ => "1, 0; 0, 1",
            };
            let _ = write!(output, "mat({})", body);
        }
        "dmat" | "diagonalmatrix" => {
            // \dmat{a,b,c} → diagonal matrix
            if let Some(content) = conv.get_required_arg(&cmd, 0) {
                let elems: Vec<&str> = content.split(',').map(|s| s.trim()).collect();
                let n = elems.len();
                let mut rows = Vec::new();
                for (i, elem) in elems.iter().enumerate() {
                    let mut cols = Vec::new();
                    for j in 0..n {
                        if i == j {
                            cols.push((*elem).to_string());
                        } else {
                            cols.push("0".to_string());
                        }
                    }
                    rows.push(cols.join(", "));
                }
                let _ = write!(output, "mat({})", rows.join("; "));
            }
        }
        "admat" | "antidiagonalmatrix" => {
            // \admat{a,b,c} → anti-diagonal matrix
            if let Some(content) = conv.get_required_arg(&cmd, 0) {
                let elems: Vec<&str> = content.split(',').map(|s| s.trim()).collect();
                let n = elems.len();
                let mut rows = Vec::new();
                for i in 0..n {
                    let mut cols = Vec::new();
                    for (j, elem) in elems.iter().enumerate() {
                        if i + j == n - 1 {
                            cols.push((*elem).to_string());
                        } else {
                            cols.push("0".to_string());
                        }
                    }
                    rows.push(cols.join(", "));
                }
                let _ = write!(output, "mat({})", rows.join("; "));
            }
        }

        // --- Physics operators with braces ---
        "Res" | "Residue" => {
            // \Res{f} → op("Res") f   or standalone
            if let Some(content) = conv.convert_required_math_arg(&cmd, 0) {
                let _ = write!(output, "op(\"Res\") {} ", content.trim());
            } else {
                output.push_str("op(\"Res\") ");
            }
        }
        "pv" | "principalvalue" => {
            if let Some(content) = conv.convert_required_math_arg(&cmd, 0) {
                let _ = write!(output, "cal(P) {} ", content.trim());
            } else {
                output.push_str("cal(P) ");
            }
        }
        "PV" => {
            if let Some(content) = conv.convert_required_math_arg(&cmd, 0) {
                let _ = write!(output, "op(\"P.V.\") {} ", content.trim());
            } else {
                output.push_str("op(\"P.V.\") ");
            }
        }

        // =====================================================================
        // End physics package commands
        // =====================================================================

        // Acronym commands - auto (first use = full, subsequent = short)
        "ac" | "gls" | "Ac" | "Gls" => {
            let key = conv.get_required_arg(&cmd, 0).unwrap_or_default();
            if let Some((text, _is_first)) = conv.state.use_acronym(&key) {
                let text = if base_name.starts_with('G') || base_name.starts_with("Ac") {
                    let mut chars = text.chars();
                    match chars.next() {
                        Some(c) => c.to_uppercase().collect::<String>() + chars.as_str(),
                        None => text,
                    }
                } else {
                    text
                };
                output.push_str(&text);
            } else if let Some(name) = conv.state.get_glossary_name(&key) {
                output.push_str(&name);
            } else {
                output.push_str(&key);
            }
        }
        // Acronym commands - plural forms
        "glspl" | "acp" | "Glspl" | "Acp" => {
            let key = conv.get_required_arg(&cmd, 0).unwrap_or_default();
            if let Some(acr) = conv.state.acronyms.get(&key) {
                let plural = acr.short_plural();
                let text = if base_name.starts_with('G') || base_name.starts_with("Ac") {
                    let mut chars = plural.chars();
                    match chars.next() {
                        Some(c) => c.to_uppercase().collect::<String>() + chars.as_str(),
                        None => plural,
                    }
                } else {
                    plural
                };
                output.push_str(&text);
            } else {
                output.push_str(&key);
                output.push('s');
            }
        }
        // Acronym commands - short form only
        "acs" | "acrshort" | "Acs" | "Acrshort" => {
            let key = conv.get_required_arg(&cmd, 0).unwrap_or_default();
            if let Some(short) = conv.state.get_acronym_short(&key) {
                let text = if base_name.starts_with("Acs") || base_name.starts_with("Acr") && base_name.chars().nth(3) == Some('s') {
                    let mut chars = short.chars();
                    match chars.next() {
                        Some(c) => c.to_uppercase().collect::<String>() + chars.as_str(),
                        None => short,
                    }
                } else {
                    short
                };
                output.push_str(&text);
            } else {
                output.push_str(&key);
            }
        }
        // Acronym commands - long form only
        "acl" | "acrlong" | "Acl" | "Acrlong" => {
            let key = conv.get_required_arg(&cmd, 0).unwrap_or_default();
            if let Some(long) = conv.state.get_acronym_long(&key) {
                let text = if base_name.starts_with("Acl") || base_name.starts_with("Acr") && base_name.chars().nth(3) == Some('l') {
                    let mut chars = long.chars();
                    match chars.next() {
                        Some(c) => c.to_uppercase().collect::<String>() + chars.as_str(),
                        None => long,
                    }
                } else {
                    long
                };
                output.push_str(&text);
            } else {
                output.push_str(&key);
            }
        }
        // Acronym commands - full form (always)
        "acf" | "acrfull" | "Acf" | "Acrfull" => {
            let key = conv.get_required_arg(&cmd, 0).unwrap_or_default();
            if let Some(full) = conv.state.get_acronym_full(&key) {
                let text = if base_name.starts_with("Acf") || base_name.starts_with("Acr") && base_name.chars().nth(3) == Some('f') {
                    let mut chars = full.chars();
                    match chars.next() {
                        Some(c) => c.to_uppercase().collect::<String>() + chars.as_str(),
                        None => full,
                    }
                } else {
                    full
                };
                output.push_str(&text);
            } else {
                output.push_str(&key);
            }
        }
        // Glossary description
        "glsdesc" => {
            let key = conv.get_required_arg(&cmd, 0).unwrap_or_default();
            if let Some(name) = conv.state.get_glossary_name(&key) {
                output.push_str(&name);
            } else if let Some(long) = conv.state.get_acronym_long(&key) {
                output.push_str(&long);
            } else {
                output.push_str(&key);
            }
        }
        // Plural full/short/long forms
        "acfp" => {
            let key = conv.get_required_arg(&cmd, 0).unwrap_or_default();
            if let Some(acr) = conv.state.acronyms.get(&key) {
                output.push_str(&acr.full_plural());
            } else {
                output.push_str(&key);
                output.push('s');
            }
        }
        "acsp" => {
            let key = conv.get_required_arg(&cmd, 0).unwrap_or_default();
            if let Some(acr) = conv.state.acronyms.get(&key) {
                output.push_str(&acr.short_plural());
            } else {
                output.push_str(&key);
                output.push('s');
            }
        }
        "aclp" => {
            let key = conv.get_required_arg(&cmd, 0).unwrap_or_default();
            if let Some(acr) = conv.state.acronyms.get(&key) {
                output.push_str(&acr.long_plural());
            } else {
                output.push_str(&key);
                output.push('s');
            }
        }

        // Spacing commands
        "hspace" | "hspace*" => {
            let dim = conv.get_required_arg(&cmd, 0).unwrap_or_default();
            let _ = write!(output, "#h({})", convert_dimension(&dim));
            space_in_math(conv, output);
        }
        // Zero-width overlaps. A box of zero width lets its content run on to
        // the right; running to the left needs the content's width.
        "rlap" if matches!(conv.state.mode, ConversionMode::Math) => {
            let (arg, is_math_or_eq) = format_lap_arg(conv, &cmd);
            if is_math_or_eq {
                let _ = write!(output, "#box(width: 0pt, {arg}) ");
            } else {
                let _ = write!(output, "#box(width: 0pt){arg} ");
            }
        }
        "llap" if matches!(conv.state.mode, ConversionMode::Math) => {
            let (arg, _) = format_lap_arg(conv, &cmd);
            // No `let`: the T → L preprocessor hoists `let` bindings out of
            // their block.
            let _ = write!(
                output,
                "#context {{ h(-measure({arg}).width); {arg} }} "
            );
        }
        "enskip" | "enspace" if matches!(conv.state.mode, ConversionMode::Math) => {
            output.push_str("#h(0.5em) ");
        }
        "rule" => {
            let width = match convert_dimension(&conv.get_required_arg(&cmd, 0).unwrap_or_default())
            {
                w if w.is_empty() => "0pt".to_string(),
                w => w,
            };
            let height =
                match convert_dimension(&conv.get_required_arg(&cmd, 1).unwrap_or_default()) {
                    h if h.is_empty() => "0pt".to_string(),
                    h => h,
                };
            let baseline = conv
                .get_optional_arg(&cmd, 0)
                .map(|raise| convert_dimension(&raise))
                .filter(|raise| !raise.is_empty())
                .map(|raise| format!(", baseline: {}", raised_baseline(&raise)))
                .unwrap_or_default();
            let _ = write!(
                output,
                "#box(width: {width}, height: {height}, fill: black{baseline})"
            );
            space_in_math(conv, output);
        }
        "vspace" | "vspace*" => {
            let dim = conv.get_required_arg(&cmd, 0).unwrap_or_default();
            let _ = write!(output, "#v({})", convert_dimension(&dim));
        }
        "quad" => {
            if matches!(conv.state.mode, ConversionMode::Math) {
                output.push_str("quad ");
            } else {
                output.push_str("  ");
            }
        }
        "qquad" => {
            if matches!(conv.state.mode, ConversionMode::Math) {
                output.push_str("wide ");
            } else {
                output.push_str("    ");
            }
        }
        "," | "thinspace" => {
            if matches!(conv.state.mode, ConversionMode::Math) {
                output.push_str("thin ");
            } else {
                output.push(' ');
            }
        }
        ";" | "thickspace" => {
            if matches!(conv.state.mode, ConversionMode::Math) {
                output.push_str("thick ");
            } else {
                output.push_str("  ");
            }
        }
        "!" | "negthinspace" => {}
        "enskip" | "enspace" => output.push(' '),

        // Line breaks
        "newline" | "linebreak" => {
            output.push_str("\\ ");
        }
        "par" | "bigskip" | "medskip" | "smallskip" => {
            output.push_str("\n\n");
        }

        // Special math symbols
        "infty" => {
            if conv.state.options.infty_to_oo {
                output.push_str("oo");
            } else {
                output.push_str("infinity");
            }
            space_in_math(conv, output);
        }

        // Special characters
        "LaTeX" | "TeX" if matches!(conv.state.mode, ConversionMode::Math) => {
            let _ = write!(output, "upright(\"{base_name}\") ");
        }
        "LaTeX" => output.push_str("LaTeX"),
        "TeX" => output.push_str("TeX"),
        "today" => output.push_str("#datetime.today().display()"),
        "cdots" | "ldots" | "dots" => {
            output.push_str(if base_name == "cdots" { "dots.h.c" } else { "..." });
            space_in_math(conv, output);
        }
        "copyright" => output.push('©'),
        "trademark" | "texttrademark" => output.push('™'),
        "registered" | "textregistered" => output.push('®'),
        "dag" | "dagger" => output.push('†'),
        "ddag" | "ddagger" => output.push('‡'),
        "S" => output.push('§'),
        "P" => output.push('¶'),
        "pounds" | "textsterling" => output.push('£'),
        "euro" => output.push('€'),
        "textbackslash" => {
            if matches!(conv.state.mode, ConversionMode::Math) {
                output.push_str("backslash ");
            } else {
                output.push_str("\\\\");
            }
        }
        "textasciitilde" => output.push('~'),
        "textasciicircum" => output.push('^'),
        "%" => output.push('%'),
        "&" => output.push('&'),
        // Special characters that need escaping in Typst text mode (preserved raw inside prose URLs)
        "$" | "#" | "_" | "*" | "@" => {
            push_typst_special_cmd_char(conv, base_name, output);
        }
        "{" | "}" => {
            if conv.is_unpaired_delimiter(&elem) {
                output.push('\\');
            }
            output.push_str(base_name);
        }

        // Accents in text mode
        "`" => {
            // grave accent
            let content = conv.get_required_arg(&cmd, 0).unwrap_or_default();
            output.push_str(&apply_text_accent(&content, '`'));
        }
        "'" => {
            // acute accent
            let content = conv.get_required_arg(&cmd, 0).unwrap_or_default();
            output.push_str(&apply_text_accent(&content, '\''));
        }
        "^" => {
            // circumflex
            let content = conv.get_required_arg(&cmd, 0).unwrap_or_default();
            output.push_str(&apply_text_accent(&content, '^'));
        }
        "~" => {
            // tilde
            let content = conv.get_required_arg(&cmd, 0).unwrap_or_default();
            output.push_str(&apply_text_accent(&content, '~'));
        }
        "\"" => {
            // umlaut
            let content = conv.get_required_arg(&cmd, 0).unwrap_or_default();
            output.push_str(&apply_text_accent(&content, '"'));
        }
        "c" => {
            // cedilla
            let content = conv.get_required_arg(&cmd, 0).unwrap_or_default();
            output.push_str(&apply_cedilla(&content));
        }

        // Color commands (using parse_color_expression for proper color mapping)
        "textcolor" => {
            let color = conv.get_required_arg(&cmd, 0).unwrap_or_default();
            let content = conv.convert_required_arg(&cmd, 1).unwrap_or_default();
            let typst_color = parse_color_expression(&color);
            let _ = write!(output, "#text(fill: {})[{}]", typst_color, content);
        }
        "colorbox" => {
            let color = conv.get_required_arg(&cmd, 0).unwrap_or_default();
            let content = conv.convert_required_arg(&cmd, 1).unwrap_or_default();
            let typst_color = parse_color_expression(&color);
            let _ = write!(output, "#box(fill: {}, inset: 2pt)[{}]", typst_color, content);
        }
        "fcolorbox" => {
            let frame_color = conv.get_required_arg(&cmd, 0).unwrap_or_default();
            let bg_color = conv.get_required_arg(&cmd, 1).unwrap_or_default();
            let content = conv.convert_required_arg(&cmd, 2).unwrap_or_default();
            let typst_frame = parse_color_expression(&frame_color);
            let typst_bg = parse_color_expression(&bg_color);
            let _ = write!(
                output,
                "#box(fill: {}, stroke: {}, inset: 2pt)[{}]",
                typst_bg, typst_frame, content
            );
        }
        "highlight" | "hl" => {
            let content = conv.convert_required_arg(&cmd, 0).unwrap_or_default();
            let _ = write!(output, "#highlight[{}]", content);
        }

        // Math limits and bounds - add trailing space to prevent merging (e.g. \arg\min -> "arg min")
        "lim" => output.push_str("lim "),
        "sup" => output.push_str("sup "),
        "inf" => output.push_str("inf "),
        "max" => output.push_str("max "),
        "min" => output.push_str("min "),
        "arg" => output.push_str("arg "),
        "det" => output.push_str("det "),
        "gcd" => output.push_str("gcd "),
        "lcm" => output.push_str("op(\"lcm\") "),
        "log" => output.push_str("log "),
        "ln" => output.push_str("ln "),
        "lg" => output.push_str("lg "),
        "exp" => output.push_str("exp "),
        "sin" => output.push_str("sin "),
        "cos" => output.push_str("cos "),
        "tan" => output.push_str("tan "),
        "cot" => output.push_str("cot "),
        "sec" => output.push_str("sec "),
        "csc" => output.push_str("csc "),
        "sinh" => output.push_str("sinh "),
        "cosh" => output.push_str("cosh "),
        "tanh" => output.push_str("tanh "),
        "coth" => output.push_str("coth "),
        "arcsin" => output.push_str("arcsin "),
        "arccos" => output.push_str("arccos "),
        "arctan" => output.push_str("arctan "),
        "Pr" => output.push_str("op(\"Pr\") "),
        "hom" => output.push_str("hom "),
        "ker" => output.push_str("ker "),
        "dim" => output.push_str("dim "),
        "deg" => output.push_str("deg "),

        // Big operators - trailing space prevents merging with following content
        "sum" => output.push_str("sum "),
        "prod" => output.push_str("product "),
        "int" => output.push_str("integral "),
        "iint" => output.push_str("integral.double "),
        "iiint" => output.push_str("integral.triple "),
        "oint" => output.push_str("integral.cont "),
        "bigcup" => output.push_str("union.big "),
        "bigcap" => output.push_str("inter.big "),
        "bigoplus" => output.push_str("plus.o.big "),
        "bigotimes" => output.push_str("times.o.big "),
        "bigsqcup" => output.push_str("union.sq.big "),
        "biguplus" => output.push_str("union.plus.big "),
        "bigvee" => output.push_str("or.big "),
        "bigwedge" => output.push_str("and.big "),
        "coprod" => output.push_str("product.co "),

        // Delimiters
        "left" | "right" | "middle" => {
            // These are handled by ItemLR
        }

        // Phantom and spacing - in math mode, use #hide() since hide() alone isn't a math function.
        // The equation inside is inline (`$0$`; `$ 0 $` is display math), and
        // a space ends the call: `#hide[$0$](4)` takes `(4)` as arguments.
        "phantom" | "hphantom" | "vphantom" => {
            let content = conv.convert_required_arg(&cmd, 0).unwrap_or_default();
            if conv.state.mode == ConversionMode::Math {
                let inner = super::context::strip_trailing_line_breaks(&content);
                let inner = if inner.is_empty() { "zws" } else { inner };
                let _ = write!(output, "#hide[${inner}$] ");
            } else {
                let _ = write!(output, "#hide[{}]", content);
            }
        }
        // A strut: no width, the height and depth of a parenthesis.
        "mathstrut" if conv.state.mode == ConversionMode::Math => {
            output.push_str("#hide[$\\($] ");
        }

        // Stacking - tex2typst style with limits()
        "overset" => {
            // \overset{top}{base} -> limits(base)^(top)
            // Special optimization: \overset{\text{def}}{=} -> eq.def
            let top = conv.convert_required_math_arg(&cmd, 0).unwrap_or_default();
            let base = conv.convert_required_math_arg(&cmd, 1).unwrap_or_default();
            let top_trimmed = top.trim().replace("\"", "");
            if (top_trimmed == "def" || top_trimmed.contains("def"))
                && (base.trim() == "=" || base.trim() == "eq")
            {
                output.push_str("eq.def ");
            } else {
                let _ = write!(output, "limits({})^({}) ", base, top);
            }
        }
        "underset" => {
            // \underset{bottom}{base} -> limits(base)_(bottom)
            let bottom = conv.convert_required_math_arg(&cmd, 0).unwrap_or_default();
            let base = conv.convert_required_math_arg(&cmd, 1).unwrap_or_default();
            let _ = write!(output, "limits({})_({}) ", base, bottom);
        }
        "stackrel" => {
            // \stackrel{top}{relation} -> limits(relation)^(top)
            let top = conv.convert_required_math_arg(&cmd, 0).unwrap_or_default();
            let base = conv.convert_required_math_arg(&cmd, 1).unwrap_or_default();
            let _ = write!(output, "limits({})^({}) ", base, top);
        }
        "substack" => {
            // \substack{a \\ b} -> directly output content
            if let Some(arg) = conv.convert_required_math_content(&cmd, 0) {
                output.push_str(&arg);
            }
        }

        // Protect / misc
        "protect" => {
            // ignore
        }
        // `\raisebox` takes text even in math, so `$…$` in it is its own
        // math.
        "raisebox" if conv.state.mode == ConversionMode::Math => {
            let height = conv.get_required_arg(&cmd, 0).unwrap_or_default();
            let content = convert_text_arg(conv, &cmd, 1);
            let baseline = match typst_length(&height) {
                Some(length)
                    if length
                        .trim_end_matches(char::is_alphabetic)
                        .parse::<f64>()
                        .is_ok_and(|v| v != 0.0) =>
                {
                    format!("(baseline: {})", raised_baseline(&length))
                }
                _ => String::new(),
            };
            let _ = write!(output, "#box{baseline}[{content}] ");
        }
        "raisebox" => {
            let _height = conv.get_required_arg(&cmd, 0);
            let content = conv.convert_required_arg(&cmd, 1).unwrap_or_default();
            output.push_str(&content);
        }
        "parbox" => {
            let _width = conv.get_required_arg(&cmd, 0);
            let content = conv.convert_required_arg(&cmd, 1).unwrap_or_default();
            output.push_str(&content);
        }
        "minipage" => {
            let content = conv.convert_required_arg(&cmd, 0).unwrap_or_default();
            output.push_str(&content);
        }

        // Table commands
        "hline" | "toprule" | "midrule" | "bottomrule" => {
            output.push_str("|||HLINE|||");
        }
        // A partial rule needs its own marker so the parser knows what follows
        // is a column RANGE, not a cell that merely reads `3-4` (issue #43).
        "cline" | "cmidrule" => {
            output.push_str("|||CHLINE|||");
        }
        "multicolumn" => {
            let ncols = conv.get_required_arg(&cmd, 0).unwrap_or("1".to_string());
            let _align = conv.get_required_arg(&cmd, 1);
            let content = conv.convert_required_arg(&cmd, 2).unwrap_or_default();
            let _ = write!(output, "___TYPST_CELL___:table.cell(colspan: {})[{}]", ncols, content);
        }
        "multirow" => {
            let nrows = conv.get_required_arg(&cmd, 0).unwrap_or("1".to_string());
            let _width = conv.get_required_arg(&cmd, 1);
            let content = conv.convert_required_arg(&cmd, 2).unwrap_or_default();
            let _ = write!(output, "___TYPST_CELL___:table.cell(rowspan: {})[{}]", nrows, content);
        }

        // Extensible arrows with text above/below
        "xleftarrow" => {
            let below = conv.get_optional_arg(&cmd, 0);
            let above = conv.convert_required_math_arg(&cmd, 0).unwrap_or_default();
            if let Some(b) = below {
                let _ = write!(output, "limits(arrow.l.long)^({})_({}) ", above, b);
            } else {
                let _ = write!(output, "limits(arrow.l.long)^({}) ", above);
            }
        }
        "xrightarrow" => {
            let below = conv.get_optional_arg(&cmd, 0);
            let above = conv.convert_required_math_arg(&cmd, 0).unwrap_or_default();
            if let Some(b) = below {
                let _ = write!(output, "limits(arrow.r.long)^({})_({}) ", above, b);
            } else {
                let _ = write!(output, "limits(arrow.r.long)^({}) ", above);
            }
        }
        "xmapsto" => {
            let below = conv.get_optional_arg(&cmd, 0);
            let above = conv.convert_required_math_arg(&cmd, 0).unwrap_or_default();
            if let Some(b) = below {
                let _ = write!(output, "limits(arrow.r.long.bar)^({})_({}) ", above, b);
            } else {
                let _ = write!(output, "limits(arrow.r.long.bar)^({}) ", above);
            }
        }
        "xleftrightarrow" => {
            let below = conv.get_optional_arg(&cmd, 0);
            let above = conv.convert_required_math_arg(&cmd, 0).unwrap_or_default();
            if let Some(b) = below {
                let _ = write!(output, "limits(arrow.l.r.long)^({})_({}) ", above, b);
            } else {
                let _ = write!(output, "limits(arrow.l.r.long)^({}) ", above);
            }
        }
        "xLeftarrow" => {
            let below = conv.get_optional_arg(&cmd, 0);
            let above = conv.convert_required_math_arg(&cmd, 0).unwrap_or_default();
            if let Some(b) = below {
                let _ = write!(output, "limits(arrow.l.double.long)^({})_({}) ", above, b);
            } else {
                let _ = write!(output, "limits(arrow.l.double.long)^({}) ", above);
            }
        }
        "xRightarrow" => {
            let below = conv.get_optional_arg(&cmd, 0);
            let above = conv.convert_required_math_arg(&cmd, 0).unwrap_or_default();
            if let Some(b) = below {
                let _ = write!(output, "limits(arrow.r.double.long)^({})_({}) ", above, b);
            } else {
                let _ = write!(output, "limits(arrow.r.double.long)^({}) ", above);
            }
        }
        "xLeftrightarrow" => {
            let below = conv.get_optional_arg(&cmd, 0);
            let above = conv.convert_required_math_arg(&cmd, 0).unwrap_or_default();
            if let Some(b) = below {
                let _ = write!(output, "limits(arrow.l.r.double.long)^({})_({}) ", above, b);
            } else {
                let _ = write!(output, "limits(arrow.l.r.double.long)^({}) ", above);
            }
        }
        "xhookleftarrow" => {
            let below = conv.get_optional_arg(&cmd, 0);
            let above = conv.convert_required_math_arg(&cmd, 0).unwrap_or_default();
            if let Some(b) = below {
                let _ = write!(output, "limits(arrow.l.hook)^({})_({}) ", above, b);
            } else {
                let _ = write!(output, "limits(arrow.l.hook)^({}) ", above);
            }
        }
        "xhookrightarrow" => {
            let below = conv.get_optional_arg(&cmd, 0);
            let above = conv.convert_required_math_arg(&cmd, 0).unwrap_or_default();
            if let Some(b) = below {
                let _ = write!(output, "limits(arrow.r.hook)^({})_({}) ", above, b);
            } else {
                let _ = write!(output, "limits(arrow.r.hook)^({}) ", above);
            }
        }
        "xtwoheadleftarrow" => {
            let below = conv.get_optional_arg(&cmd, 0);
            let above = conv.convert_required_math_arg(&cmd, 0).unwrap_or_default();
            if let Some(b) = below {
                let _ = write!(output, "limits(arrow.l.twohead)^({})_({}) ", above, b);
            } else {
                let _ = write!(output, "limits(arrow.l.twohead)^({}) ", above);
            }
        }
        "xtwoheadrightarrow" => {
            let below = conv.get_optional_arg(&cmd, 0);
            let above = conv.convert_required_math_arg(&cmd, 0).unwrap_or_default();
            if let Some(b) = below {
                let _ = write!(output, "limits(arrow.r.twohead)^({})_({}) ", above, b);
            } else {
                let _ = write!(output, "limits(arrow.r.twohead)^({}) ", above);
            }
        }
        "xleftharpoonup" => {
            let below = conv.get_optional_arg(&cmd, 0);
            let above = conv.convert_required_math_arg(&cmd, 0).unwrap_or_default();
            if let Some(b) = below {
                let _ = write!(output, "limits(harpoon.lt)^({})_({}) ", above, b);
            } else {
                let _ = write!(output, "limits(harpoon.lt)^({}) ", above);
            }
        }
        "xrightharpoonup" => {
            let below = conv.get_optional_arg(&cmd, 0);
            let above = conv.convert_required_math_arg(&cmd, 0).unwrap_or_default();
            if let Some(b) = below {
                let _ = write!(output, "limits(harpoon.rt)^({})_({}) ", above, b);
            } else {
                let _ = write!(output, "limits(harpoon.rt)^({}) ", above);
            }
        }
        "xleftharpoondown" => {
            let below = conv.get_optional_arg(&cmd, 0);
            let above = conv.convert_required_math_arg(&cmd, 0).unwrap_or_default();
            if let Some(b) = below {
                let _ = write!(output, "limits(harpoon.lb)^({})_({}) ", above, b);
            } else {
                let _ = write!(output, "limits(harpoon.lb)^({}) ", above);
            }
        }
        "xrightharpoondown" => {
            let below = conv.get_optional_arg(&cmd, 0);
            let above = conv.convert_required_math_arg(&cmd, 0).unwrap_or_default();
            if let Some(b) = below {
                let _ = write!(output, "limits(harpoon.rb)^({})_({}) ", above, b);
            } else {
                let _ = write!(output, "limits(harpoon.rb)^({}) ", above);
            }
        }
        "xleftrightharpoons" => {
            let below = conv.get_optional_arg(&cmd, 0);
            let above = conv.convert_required_math_arg(&cmd, 0).unwrap_or_default();
            if let Some(b) = below {
                let _ = write!(output, "limits(harpoons.ltrb)^({})_({}) ", above, b);
            } else {
                let _ = write!(output, "limits(harpoons.ltrb)^({}) ", above);
            }
        }
        "xrightleftharpoons" => {
            let below = conv.get_optional_arg(&cmd, 0);
            let above = conv.convert_required_math_arg(&cmd, 0).unwrap_or_default();
            if let Some(b) = below {
                let _ = write!(output, "limits(harpoons.rtlb)^({})_({}) ", above, b);
            } else {
                let _ = write!(output, "limits(harpoons.rtlb)^({}) ", above);
            }
        }
        "xtofrom" => {
            let below = conv.get_optional_arg(&cmd, 0);
            let above = conv.convert_required_math_arg(&cmd, 0).unwrap_or_default();
            if let Some(b) = below {
                let _ = write!(output, "limits(arrows.rl)^({})_({}) ", above, b);
            } else {
                let _ = write!(output, "limits(arrows.rl)^({}) ", above);
            }
        }
        "xlongequal" => {
            let below = conv.get_optional_arg(&cmd, 0);
            let above = conv.convert_required_math_arg(&cmd, 0).unwrap_or_default();
            if let Some(b) = below {
                let _ = write!(output, "limits(eq.triple)^({})_({}) ", above, b);
            } else {
                let _ = write!(output, "limits(eq.triple)^({}) ", above);
            }
        }

        // Modular arithmetic
        "bmod" => output.push_str("mod "),
        "pmod" => {
            if let Some(arg) = conv.convert_required_math_arg(&cmd, 0) {
                let _ = write!(output, "(mod {}) ", arg);
            }
        }
        "pod" => {
            if let Some(arg) = conv.convert_required_math_arg(&cmd, 0) {
                let _ = write!(output, "({}) ", arg);
            }
        }

        // Math class commands (spacing/classification)
        "mathrel" => {
            if let Some(arg) = conv.convert_required_math_arg(&cmd, 0) {
                let _ = write!(output, "class(\"relation\", {}) ", arg);
            }
        }
        "mathbin" => {
            if let Some(arg) = conv.convert_required_math_arg(&cmd, 0) {
                let _ = write!(output, "class(\"binary\", {}) ", arg);
            }
        }
        "mathop" => {
            let raw_arg = conv.get_required_arg_with_braces(&cmd, 0);
            if let Some(arg) = conv.convert_required_math_arg(&cmd, 0) {
                if let Some(op_name) = raw_arg
                    .as_deref()
                    .and_then(|raw| extract_operator_like_name(raw, &arg))
                {
                    let _ = write!(output, "op(\"{}\") ", op_name);
                } else {
                    let _ = write!(output, "class(\"large\", {}) ", arg);
                }
            }
        }
        "mathord" => {
            if let Some(arg) = conv.convert_required_math_arg(&cmd, 0) {
                let _ = write!(output, "class(\"normal\", {}) ", arg);
            }
        }
        "mathopen" => {
            if let Some(arg) = conv.convert_required_math_arg(&cmd, 0) {
                let _ = write!(output, "class(\"opening\", {}) ", arg);
            }
        }
        "mathclose" => {
            if let Some(arg) = conv.convert_required_math_arg(&cmd, 0) {
                let _ = write!(output, "class(\"closing\", {}) ", arg);
            }
        }
        "mathpunct" => {
            if let Some(arg) = conv.convert_required_math_arg(&cmd, 0) {
                let _ = write!(output, "class(\"punctuation\", {}) ", arg);
            }
        }
        "mathinner" => {
            if let Some(arg) = conv.convert_required_math_content(&cmd, 0) {
                output.push_str(&arg);
                output.push(' ');
            }
        }

        // Displaylines
        "displaylines" => {
            if let Some(arg) = conv.convert_required_math_content(&cmd, 0) {
                output.push_str(&arg);
            }
        }

        // Set notation (braket package)
        "set" | "Set" => {
            if let Some(arg) = conv.convert_required_math_arg(&cmd, 0) {
                let _ = write!(output, "{{ {} }} ", arg);
            }
        }

        // Comparison aliases (with shorthand support)
        "ne" | "neq" => {
            let sym = apply_shorthand("eq.not", conv.state.options.prefer_shorthands);
            let _ = write!(output, "{} ", sym);
        }
        "le" | "leq" => {
            let sym = apply_shorthand("lt.eq", conv.state.options.prefer_shorthands);
            let _ = write!(output, "{} ", sym);
        }
        "ge" | "geq" => {
            let sym = apply_shorthand("gt.eq", conv.state.options.prefer_shorthands);
            let _ = write!(output, "{} ", sym);
        }

        // Common math operators/symbols
        "times" => output.push_str("times "),
        "cdot" => output.push_str("dot "),
        "div" => output.push_str("div "),
        "pm" => output.push_str("plus.minus "),
        "mp" => output.push_str("minus.plus "),
        "ast" => output.push_str("ast "),
        "star" => output.push_str("star "),
        "circ" => output.push_str("circle.small "),
        "bullet" => output.push_str("bullet "),

        // Arrows (with shorthand support)
        "rightarrow" | "to" => {
            let sym = apply_shorthand("arrow.r", conv.state.options.prefer_shorthands);
            let _ = write!(output, "{} ", sym);
        }
        "leftarrow" => {
            let sym = apply_shorthand("arrow.l", conv.state.options.prefer_shorthands);
            let _ = write!(output, "{} ", sym);
        }
        "leftrightarrow" => {
            let sym = apply_shorthand("arrow.l.r", conv.state.options.prefer_shorthands);
            let _ = write!(output, "{} ", sym);
        }
        "Rightarrow" | "implies" => {
            let sym = apply_shorthand("arrow.r.double", conv.state.options.prefer_shorthands);
            let _ = write!(output, "{} ", sym);
        }
        "Leftarrow" => {
            let sym = apply_shorthand("arrow.l.double", conv.state.options.prefer_shorthands);
            let _ = write!(output, "{} ", sym);
        }
        "Leftrightarrow" | "iff" => {
            let sym = apply_shorthand("arrow.l.r.double", conv.state.options.prefer_shorthands);
            let _ = write!(output, "{} ", sym);
        }
        "mapsto" => {
            let sym = apply_shorthand("arrow.r.bar", conv.state.options.prefer_shorthands);
            let _ = write!(output, "{} ", sym);
        }
        "uparrow" => output.push_str("arrow.t "),
        "downarrow" => output.push_str("arrow.b "),

        // Set operations
        "in" => output.push_str("in "),
        "notin" => output.push_str("in.not "),
        "subset" => output.push_str("subset "),
        "subseteq" => output.push_str("subset.eq "),
        "supset" => output.push_str("supset "),
        "supseteq" => output.push_str("supset.eq "),
        "cup" => output.push_str("union "),
        "cap" => output.push_str("inter "),
        "emptyset" | "varnothing" => output.push_str("emptyset "),

        // Logic
        "land" | "wedge" => output.push_str("and "),
        "lor" | "vee" => output.push_str("or "),
        "lnot" | "neg" => output.push_str("not "),
        "forall" => output.push_str("forall "),
        "exists" => output.push_str("exists "),

        // Relations
        "approx" => output.push_str("approx "),
        "sim" => output.push_str("tilde "),
        "simeq" => output.push_str("tilde.eq "),
        "cong" => output.push_str("tilde.equiv "),
        "equiv" => output.push_str("equiv "),
        "propto" => output.push_str("prop "),
        "parallel" => output.push_str("parallel "),
        "perp" => output.push_str("perp "),

        // Dots
        "vdots" => output.push_str("dots.v "),
        "ddots" => output.push_str("dots.down "),

        // Misc symbols
        "partial" => output.push_str("partial "),
        "nabla" => output.push_str("nabla "),
        "prime" => output.push_str("prime "),
        "degree" => output.push_str("degree "),
        "angle" => output.push_str("angle "),
        "ell" => output.push_str("ell "),
        "Re" => output.push_str("Re "),
        "Im" => output.push_str("Im "),
        "aleph" => output.push_str("aleph "),
        "beth" => output.push_str("beth "),
        "gimel" => output.push_str("gimel "),

        // Additional integrals
        "iiiint" => output.push_str("integral.quad "),
        "oiint" => output.push_str("integral.surf "),
        "oiiint" => output.push_str("integral.vol "),

        // Additional limits
        "liminf" => output.push_str("liminf "),
        "limsup" => output.push_str("limsup "),
        "injlim" => output.push_str("op(\"inj lim\")"),
        "projlim" => output.push_str("op(\"proj lim\")"),
        "varinjlim" => output.push_str("underline(lim, arrow.r) "),
        "varprojlim" => output.push_str("underline(lim, arrow.l) "),
        "mod" => output.push_str("mod "),

        // Brackets and delimiters
        "langle" => output.push_str("chevron.l "),
        "rangle" => output.push_str("chevron.r "),
        "lfloor" => output.push_str("floor.l "),
        "rfloor" => output.push_str("floor.r "),
        "lceil" => output.push_str("ceil.l "),
        "rceil" => output.push_str("ceil.r "),
        "lvert" => output.push_str("bar.v "),
        "rvert" => output.push_str("bar.v "),
        "lVert" => output.push_str("bar.v.double "),
        "rVert" => output.push_str("bar.v.double "),

        // Big delimiters - handled via data module
        _ if crate::data::symbols::is_big_delimiter_command(base_name) => {
            if let Some(delim) = sized_delimiter_arg(&cmd) {
                if let Some(typst_delim) = crate::data::symbols::convert_delimiter(delim.trim()) {
                    match typst_delim {
                        // Keep size-command bars distinct until the pairing
                        // pass runs; an unmatched sentinel falls back to a
                        // plain bar. Plain `|`/`\vert` never come here.
                        "bar.v" => output.push_str(SIZED_BAR_SENTINEL),
                        "bar.v.double" => output.push_str(SIZED_DOUBLE_BAR_SENTINEL),
                        _ if !typst_delim.is_empty() => {
                            if sized_delimiter_token(&cmd)
                                .is_some_and(|token| conv.is_unpaired_delimiter(&token))
                            {
                                output.push('\\');
                            }
                            output.push_str(typst_delim);
                            output.push(' ');
                        }
                        _ => {}
                    }
                } else if delim.starts_with('\\') {
                    // An arrow or other symbol: `\Bigg\downarrow`.
                    let symbol = conv.convert_required_math_arg(&cmd, 0).unwrap_or_default();
                    output.push_str(symbol.trim());
                    output.push(' ');
                } else {
                    output.push_str(delim.trim());
                    output.push(' ');
                }
            }
        }

        // Custom Operators with limits
        "argmin" | "argmax" | "Argmin" | "Argmax" => {
            let op_name = match base_name {
                "Argmin" => "Argmin",
                "Argmax" => "Argmax",
                "argmax" => "argmax",
                _ => "argmin",
            };
            let _ = write!(output, "limits(op(\"{}\")) ", op_name);
        }

        // Custom Operators without limits
        "Var" | "Cov" | "Corr" | "tr" | "Tr" | "diag" | "rank" | "sgn" | "sign"
        | "supp" | "proj" | "prox" | "dist" | "dom" | "epi" | "graph" | "conv"
        | "softmax" | "relu" | "ReLU" | "KL" => {
            let op_name = match base_name {
                "tr" | "Tr" => "tr",
                "relu" | "ReLU" => "ReLU",
                _ => base_name,
            };
            let _ = write!(output, "op(\"{}\") ", op_name);
        }

        // Special symbols
        "E" => output.push_str("bb(E) "),
        "iid" => output.push_str("\"i.i.d.\""),

        // Negation command - \not followed by a symbol
        "not" => {
            // \not X -> X.not (for symbols that support it)
            // or cancel(X) as fallback
            if let Some(arg) = conv.convert_required_math_arg(&cmd, 0) {
                let arg = arg.trim();
                // Converted names whose `.not` variant has another base
                let arg = match arg {
                    "=" => "eq",
                    "<" => "lt",
                    ">" => "gt",
                    "sim" | "tilde.op" => "tilde",
                    "ni" => "in.rev",
                    "mid" => "divides",
                    other => other,
                };
                // Only some symbols have a `.not` variant: `lt.double.not` and
                // `partial.not` do not compile. Others are struck through, as
                // `\not` draws them.
                if NEGATABLE_SYMBOLS.contains(&arg) {
                    let _ = write!(output, "{}.not ", arg);
                } else if arg.is_empty() {
                    // `\not\!\partial`: `\not` is a slash of zero width over
                    // whatever follows.
                    output.push_str("#box(width: 0pt, $slash$) ");
                } else {
                    let _ = write!(output, "cancel({}) ", arg);
                }
            }
        }

        // Inline code
        "verb" => {
            if let Some(content) = conv.get_required_arg(&cmd, 0) {
                let _ = write!(output, "`{}`", content);
            } else {
                let text = cmd.syntax().text().to_string();
                for delim in ['|', '!', '+', '@', '#', '"', '\''] {
                    let pattern = format!("verb{}", delim);
                    if let Some(start) = text.find(&pattern) {
                        let rest = &text[start + pattern.len()..];
                        if let Some(end) = rest.find(delim) {
                            let code = &rest[..end];
                            let _ = write!(output, "`{}`", code);
                            break;
                        }
                    }
                }
            }
        }
        "lstinline" => {
            if let Some(content) = conv.get_required_arg(&cmd, 0) {
                let options_str = conv.get_optional_arg(&cmd, 0).unwrap_or_default();
                let options = CodeBlockOptions::parse(&options_str);
                let lang = options.get_typst_language();
                if lang.is_empty() {
                    let _ = write!(output, "`{}`", content);
                } else {
                    let _ = write!(output, "```{} {} ```", lang, content);
                }
            }
        }
        "mintinline" => {
            let lang_raw = conv.get_required_arg(&cmd, 0).unwrap_or_default();
            let content = conv.get_required_arg(&cmd, 1).unwrap_or_default();
            let lang = LANGUAGE_MAP.get(lang_raw.as_str()).copied().unwrap_or("");
            if lang.is_empty() {
                let _ = write!(output, "`{}`", content);
            } else {
                let _ = write!(output, "```{} {} ```", lang, content);
            }
        }

        // QED symbols
        "qed" | "qedsymbol" => output.push('∎'),

        // Special character commands (Scandinavian, etc.)
        "o" => output.push('ø'),   // \o -> ø
        "O" => output.push('Ø'),   // \O -> Ø
        "aa" => output.push('å'),  // \aa -> å
        "AA" => output.push('Å'),  // \AA -> Å
        "ae" => output.push('æ'),  // \ae -> æ
        "AE" => output.push('Æ'),  // \AE -> Æ
        "oe" => output.push('œ'),  // \oe -> œ
        "OE" => output.push('Œ'),  // \OE -> Œ
        "ss" => output.push('ß'),  // \ss -> ß

        // Newcommand and def in body
        "newcommand" | "renewcommand" | "providecommand" => {
            handle_newcommand(conv, &cmd);
        }
        "def" => {
            handle_def(conv, &cmd);
        }

        // Page breaks
        "newpage" | "clearpage" | "cleardoublepage" => {
            output.push_str("\n#pagebreak()\n");
        }

        // Appendix
        "appendix" => {
            output.push_str("\n// Appendix\n");
            output.push_str("#counter(heading).update(0)\n");
            output.push_str("#set heading(numbering: \"A.\")\n\n");
        }

        // Color command (scope-based, hard to convert perfectly)
        "color" => {
            // \color{red} affects following text until scope ends
            // Typst doesn't have an equivalent - output as comment with mapped color
            let color_name = conv.get_required_arg(&cmd, 0).unwrap_or_default();
            let typst_color = parse_color_expression(&color_name);
            let _ = write!(output, "/* \\color{{{}}} -> {} */", color_name, typst_color);
        }

        // Same in the document body. `\bibstyle`/`\nocite` are excluded: they
        // accompany a manual `thebibliography` and must not force `Mixed`.
        "bibliography" | "addbibresource" | "bibdata" | "printbibliography" => {
            conv.citations.saw_external_bib = true;
        }

        // Ignored commands - alignment and layout
        "centering" | "raggedright" | "raggedleft" | "noindent" | "indent"
        | "pagebreak" | "nopagebreak" | "enlargethispage"
        | "null" | "relax" | "ignorespaces" | "obeylines" | "obeyspaces" | "frenchspacing"
        | "nonfrenchspacing" | "normalfont" | "rmfamily" | "sffamily" | "ttfamily" | "bfseries"
        | "mdseries" | "itshape" | "scshape" | "upshape" | "slshape" | "normalsize" | "tiny"
        | "scriptsize" | "footnotesize" | "small" | "large" | "Large" | "LARGE" | "huge"
        | "Huge" | "nocite" | "printglossary" | "printacronyms"
        | "glsresetall" | "tableofcontents" | "listoffigures" | "listoftables"
        | "frontmatter" | "mainmatter" | "backmatter"
        // IEEE and conference specific
        | "IEEEauthorblockN" | "IEEEauthorblockA" | "IEEEoverridecommandlockouts"
        | "IEEEaftertitletext" | "IEEEmembership" | "IEEEspecialpapernotice"
        | "markboth" | "markright" | "thanks" | "and"
        // Additional formatting switches (excluding already handled: it, bf, tt, sc, rm, sf)
        | "em" | "sl"
        // Floats and placement
        | "suppressfloats" | "FloatBarrier" | "clearfloats"
        // Spacing (excluding already handled: smallskip, medskip, bigskip)
        | "vfill" | "hfill" | "hfil" | "vfil" | "break" | "allowbreak" | "nobreak"
        | "goodbreak" | "penalty"
        // Margin and page setup
        | "marginpar" | "marginparpush" | "reversemarginpar" | "normalmarginpar"
        // Misc invisible commands (excluding already handled: protect)
        | "expandafter" | "global" | "long" | "outer" | "inner"
        | "noexpand" | "csname" | "endcsname" | "string" | "number"
        // Bibliography style-only command (not a backend signal on its own)
        | "bibstyle"
        // Index
        | "makeindex" | "printindex" | "index" | "glossary" => {
            // Ignore these
        }

        // Try symbol maps for unknown commands
        _ => {
            // Try symbol lookup
            if let Some(typst) = lookup_symbol(base_name) {
                output.push_str(typst);
                output.push(' ');
                return;
            }

            // Check text format commands (these return prefix/suffix pairs)
            let lookup_name = format!("\\{}", base_name);
            if let Some((prefix, suffix)) = TEXT_FORMAT_COMMANDS.get(lookup_name.as_str()) {
                if let Some(content) = conv.get_required_arg(&cmd, 0) {
                    output.push_str(prefix);
                    output.push_str(&content);
                    output.push_str(suffix);
                }
                return;
            }

            // Pass through unknown commands using AST-based processing
            // This preserves the behavior of convert_default_command from old version
            if conv.state.options.non_strict {
                if matches!(conv.state.mode, ConversionMode::Math) {
                    warn_unknown_math_command(conv, base_name);
                    // In math mode, output as function call: \cmd{arg} -> cmd(arg)
                    let has_args = cmd
                        .syntax()
                        .children()
                        .any(|c| c.kind() == SyntaxKind::ClauseArgument);
                    if has_args {
                        output.push_str(base_name);
                        output.push('(');
                        let mut first = true;
                        for child in cmd.syntax().children_with_tokens() {
                            if child.kind() == SyntaxKind::ClauseArgument {
                                if !first {
                                    output.push_str(", ");
                                }
                                first = false;
                                if let SyntaxElement::Node(n) = child {
                                    conv.visit_node(&n, output);
                                }
                            }
                        }
                        output.push(')');
                    } else {
                        // No arguments - just output the name as identifier. The
                        // space keeps a following group out of the name.
                        output.push_str(base_name);
                        output.push(' ');
                    }
                } else {
                    // In text mode, output name as comment to avoid garbage text
                    let _ = write!(output, "/* \\{} */", base_name);
                    for child in cmd.syntax().children_with_tokens() {
                        if child.kind() == SyntaxKind::ClauseArgument {
                            if let SyntaxElement::Node(n) = child {
                                conv.visit_node(&n, output);
                            }
                        }
                    }
                }
            } else {
                conv.state.warnings.push(format!("Unknown command: {}", cmd_str));
            }
        }
    }
}

// =============================================================================
// Helper functions
// =============================================================================

/// Convert LaTeX matrix body (& and \\) to Typst matrix syntax (, and ;)
///
/// Converts `a & b \\ c & d` → `a, b; c, d`
fn convert_matrix_body(input: &str) -> String {
    let mut result = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '&' => result.push_str(", "),
            '\\' if chars.peek() == Some(&'\\') => {
                chars.next(); // consume second backslash
                result.push_str("; ");
            }
            _ => result.push(c),
        }
    }
    result.trim().to_string()
}

/// Handle \newcommand or \renewcommand
fn handle_newcommand(conv: &mut LatexConverter, cmd: &CmdItem) {
    // \newcommand{\name}[nargs][default]{replacement}
    let name = conv
        .get_required_arg(cmd, 0)
        .map(|n| n.trim_start_matches('\\').to_string());
    let replacement = conv.get_required_arg(cmd, 1);

    if let (Some(name), Some(replacement)) = (name, replacement) {
        let num_args = conv
            .get_optional_arg(cmd, 0)
            .and_then(|s| s.parse().ok())
            .unwrap_or(0);
        let default_arg = conv.get_optional_arg(cmd, 1);

        conv.state.macros.insert(
            name.clone(),
            MacroDef {
                name,
                num_args,
                default_arg,
                replacement,
            },
        );
    }
}

/// Handle \def
fn handle_def(conv: &mut LatexConverter, cmd: &CmdItem) {
    // Parse \def\name{replacement} or \def\name#1#2{replacement}
    // The syntax is: \def<control-sequence><parameter-text>{<replacement>}

    // Extract the raw text of the entire \def command (with braces preserved)
    let full_text = super::utils::extract_node_text_with_braces(cmd.syntax());

    // Pattern: starts with the macro name (e.g., \Loss, \R)
    // then optionally parameters (#1, #2, etc.), then {replacement}
    let text = full_text.trim();

    // Find the macro name - it should start with \
    if let Some(name_start) = text.find('\\') {
        let after_name = &text[name_start + 1..];
        // Find end of macro name (first non-alpha character)
        let name_end = after_name
            .find(|c: char| !c.is_ascii_alphabetic())
            .unwrap_or(after_name.len());
        let macro_name = &after_name[..name_end];

        if macro_name.is_empty() {
            return;
        }

        // Count parameter markers (#1, #2, etc.)
        let rest = &after_name[name_end..];
        let num_args = rest.matches('#').count().min(9);

        // Find the replacement text in braces - handle nested braces correctly
        if let Some(brace_start) = rest.find('{') {
            let after_brace = &rest[brace_start + 1..];
            // Find matching closing brace
            let mut depth = 1;
            let mut end_pos = 0;
            for (i, c) in after_brace.char_indices() {
                match c {
                    '{' => depth += 1,
                    '}' => {
                        depth -= 1;
                        if depth == 0 {
                            end_pos = i;
                            break;
                        }
                    }
                    _ => {}
                }
            }
            let replacement = &after_brace[..end_pos];

            conv.state.macros.insert(
                macro_name.to_string(),
                MacroDef {
                    name: macro_name.to_string(),
                    num_args,
                    default_arg: None,
                    replacement: replacement.to_string(),
                },
            );
        }
    }
}

/// Handle \newacronym
fn handle_newacronym(conv: &mut LatexConverter, cmd: &CmdItem) {
    let key = conv.get_required_arg(cmd, 0);
    let short = conv.get_required_arg(cmd, 1);
    let long = conv.get_required_arg(cmd, 2);

    if let (Some(key), Some(short), Some(long)) = (key, short, long) {
        conv.state.register_acronym(&key, &short, &long);
    }
}

/// Handle \newglossaryentry
fn handle_newglossaryentry(conv: &mut LatexConverter, cmd: &CmdItem) {
    let key = conv.get_required_arg(cmd, 0);
    let opts = conv.get_required_arg(cmd, 1).unwrap_or_default();

    if let Some(key) = key {
        // Parse name and description from opts
        let mut name = String::new();
        let mut description = String::new();

        for part in opts.split(',') {
            let part = part.trim();
            if let Some(n) = part.strip_prefix("name=") {
                name = n.trim_matches(|c| c == '{' || c == '}').to_string();
            } else if let Some(d) = part.strip_prefix("description=") {
                description = d.trim_matches(|c| c == '{' || c == '}').to_string();
            }
        }

        conv.state.register_glossary(&key, &name, &description);
    }
}

/// Expand a user-defined macro
fn expand_user_macro(conv: &mut LatexConverter, cmd: &CmdItem, macro_def: &MacroDef) -> String {
    let mut result = macro_def.replacement.clone();

    // Collect arguments
    for i in 0..macro_def.num_args {
        let arg = conv
            .convert_required_arg(cmd, i)
            .or_else(|| macro_def.default_arg.clone())
            .unwrap_or_default();

        let placeholder = format!("#{}", i + 1);
        result = result.replace(&placeholder, &arg);
    }

    // Convert the expanded macro
    let mut output = String::new();
    let parsed = super::parse_latex(&result, conv.spec.clone());
    conv.visit_tree(&parsed.tree, &mut output);
    parsed.restore_literals(output)
}

/// Convert a LaTeX dimension to Typst
pub(super) fn convert_dimension(dim: &str) -> String {
    let dim = dim.trim();

    // Handle \linewidth, \textwidth, etc.
    if dim.contains("\\linewidth") || dim.contains("\\textwidth") || dim.contains("\\columnwidth") {
        // Extract multiplier if present
        if let Some(mult) = dim
            .strip_suffix("\\linewidth")
            .or_else(|| dim.strip_suffix("\\textwidth"))
        {
            let mult = mult.trim();
            if mult.is_empty() || mult == "1" {
                return "100%".to_string();
            }
            if let Ok(f) = mult.parse::<f32>() {
                return format!("{}%", (f * 100.0) as i32);
            }
        }
        return "100%".to_string();
    }

    // Handle standard units
    let dim = dim
        .replace("\\fill", "1fr")
        .replace("\\stretch", "1fr")
        .replace("\\hfill", "1fr");

    if let Some(length) = typst_length(&dim) {
        return length;
    }
    if dim.ends_with('%') || dim.ends_with("fr") {
        return dim;
    }

    // Just a number, assume pt
    if dim.parse::<f32>().is_ok() {
        return format!("{}pt", dim);
    }

    dim
}

/// The Typst `baseline` of a box raised by the length `raise`: a positive
/// baseline lowers a box.
fn raised_baseline(raise: &str) -> String {
    if let Some(lower) = raise.strip_prefix('-') {
        return lower.to_string();
    }
    let positive = raise.strip_prefix('+').unwrap_or(raise);
    let is_zero = positive
        .trim_end_matches(|c: char| c.is_ascii_alphabetic() || c == '%')
        .parse::<f64>()
        .is_ok_and(|v| v == 0.0);
    if is_zero {
        positive.to_string()
    } else {
        format!("-{positive}")
    }
}

/// A TeX length such as `1 cm`, `.5ex` or `3mu` as a Typst length.
///
/// Typst has `pt`, `mm`, `cm`, `in` and `em`. The other TeX units become one
/// of those: `ex` as 0.43 em (Computer Modern's x-height), `mu` as 1/18 em,
/// and `pc`, `bp`, `px`, `dd`, `cc` and `sp` in points.
fn typst_length(dim: &str) -> Option<String> {
    let (parsed, _) = super::parse::parse_glue(dim)?;
    let unit_start = parsed.find(|c: char| c.is_ascii_alphabetic())?;
    let (number, unit) = parsed.split_at(unit_start);
    let value: f64 = number.parse().ok()?;
    if !value.is_finite() {
        return None;
    }
    let (value, unit) = match unit {
        "pt" | "mm" | "cm" | "in" | "em" => (value, unit),
        "ex" => (value * 0.43, "em"),
        "mu" => (value / 18.0, "em"),
        "pc" => (value * 12.0, "pt"),
        "bp" => (value * 72.27 / 72.0, "pt"),
        "px" => (value * 0.75, "pt"),
        "dd" => (value * 1238.0 / 1157.0, "pt"),
        "cc" => (value * 12.0 * 1238.0 / 1157.0, "pt"),
        "sp" => (value / 65536.0, "pt"),
        _ => return None,
    };
    let rounded = (value * 1000.0).round() / 1000.0;
    if !rounded.is_finite() {
        return None;
    }
    let rounded = if rounded == 0.0 { 0.0 } else { rounded };
    Some(format!("{rounded}{unit}"))
}

/// Apply a text accent to a character
fn apply_text_accent(content: &str, accent: char) -> String {
    let c = content.chars().next().unwrap_or(' ');
    match accent {
        '`' => match c {
            'a' => "à".to_string(),
            'e' => "è".to_string(),
            'i' => "ì".to_string(),
            'o' => "ò".to_string(),
            'u' => "ù".to_string(),
            'A' => "À".to_string(),
            'E' => "È".to_string(),
            'I' => "Ì".to_string(),
            'O' => "Ò".to_string(),
            'U' => "Ù".to_string(),
            _ => content.to_string(),
        },
        '\'' => match c {
            'a' => "á".to_string(),
            'e' => "é".to_string(),
            'i' => "í".to_string(),
            'o' => "ó".to_string(),
            'u' => "ú".to_string(),
            'y' => "ý".to_string(),
            'A' => "Á".to_string(),
            'E' => "É".to_string(),
            'I' => "Í".to_string(),
            'O' => "Ó".to_string(),
            'U' => "Ú".to_string(),
            'Y' => "Ý".to_string(),
            _ => content.to_string(),
        },
        '^' => match c {
            'a' => "â".to_string(),
            'e' => "ê".to_string(),
            'i' => "î".to_string(),
            'o' => "ô".to_string(),
            'u' => "û".to_string(),
            'A' => "Â".to_string(),
            'E' => "Ê".to_string(),
            'I' => "Î".to_string(),
            'O' => "Ô".to_string(),
            'U' => "Û".to_string(),
            _ => content.to_string(),
        },
        '~' => match c {
            'a' => "ã".to_string(),
            'n' => "ñ".to_string(),
            'o' => "õ".to_string(),
            'A' => "Ã".to_string(),
            'N' => "Ñ".to_string(),
            'O' => "Õ".to_string(),
            _ => content.to_string(),
        },
        '"' => match c {
            'a' => "ä".to_string(),
            'e' => "ë".to_string(),
            'i' => "ï".to_string(),
            'o' => "ö".to_string(),
            'u' => "ü".to_string(),
            'y' => "ÿ".to_string(),
            'A' => "Ä".to_string(),
            'E' => "Ë".to_string(),
            'I' => "Ï".to_string(),
            'O' => "Ö".to_string(),
            'U' => "Ü".to_string(),
            _ => content.to_string(),
        },
        _ => content.to_string(),
    }
}

/// Apply cedilla
fn apply_cedilla(content: &str) -> String {
    let c = content.chars().next().unwrap_or(' ');
    match c {
        'c' => "ç".to_string(),
        'C' => "Ç".to_string(),
        _ => content.to_string(),
    }
}

/// The `.o` Typst symbol for an operator drawn inside a circle, given the
/// operator's ALREADY CONVERTED form. Matched against both spellings a source
/// may use, `\textcircled{\cdot}` and `\textcircled{.}`, so only the converted
/// text has to be inspected. Returns `None` for anything Typst has no circled
/// form of, leaving the caller's fallback in charge.
fn circled_operator(converted: &str) -> Option<&'static str> {
    Some(match converted {
        "dot" | "dot.op" | "." | "·" => "dot.o",
        "plus" | "+" => "plus.o",
        "minus" | "-" | "−" => "minus.o",
        "times" | "*" | "×" => "times.o",
        "slash" | "/" => "slash.o",
        _ => return None,
    })
}

/// Inner content of the next `ItemCurly` sibling, skipping whitespace.
///
/// `\documentclass{..}` / `\usepackage{..}` have no arg pattern in the spec, so
/// mitex leaves their brace group as a following sibling instead of an argument
/// clause; this reads it back.
fn next_curly_sibling_content(node: &mitex_parser::syntax::SyntaxNode) -> Option<String> {
    use mitex_parser::syntax::{SyntaxElement, SyntaxKind};
    let mut sib = node.next_sibling_or_token();
    // A leading optional argument like the `[12pt]` in `\documentclass[12pt]{book}`
    // is emitted by MiTeX as a flat token span (`TokenLBracket … TokenRBracket`),
    // not a single node, so skip the balanced bracket run before reading the class
    // from the following `{book}`. TeX comments between the arguments
    // (`\documentclass[12pt]% note\n{book}`) are ignorable separators, exactly like
    // whitespace, so they must not terminate the scan either.
    let mut bracket_depth = 0usize;
    while let Some(s) = sib {
        match s.kind() {
            SyntaxKind::TokenWhiteSpace
            | SyntaxKind::TokenLineBreak
            | SyntaxKind::TokenComment
            | SyntaxKind::ItemBlockComment => {}
            SyntaxKind::TokenLBracket => bracket_depth += 1,
            SyntaxKind::TokenRBracket if bracket_depth > 0 => bracket_depth -= 1,
            _ if bracket_depth > 0 => {}
            SyntaxKind::ItemCurly => {
                if let SyntaxElement::Node(n) = s {
                    let text = n.text().to_string();
                    return Some(text.trim_matches(|c| c == '{' || c == '}').to_string());
                }
                return None;
            }
            _ => return None,
        }
        sib = s.next_sibling_or_token();
    }
    None
}

/// Start collecting a siunitx command's braced arguments. If mitex happened to
/// attach them as child clauses we can format immediately; otherwise we arm the
/// pending-sibling collector, which drains the following curly groups.
fn begin_siunitx(
    conv: &mut LatexConverter,
    cmd: &CmdItem,
    kind: SiunitxKind,
    needed: usize,
    output: &mut String,
) {
    let mut args = Vec::with_capacity(needed);
    for index in 0..needed {
        match conv.get_required_arg(cmd, index) {
            Some(arg) => args.push(arg),
            None => break,
        }
    }
    if args.len() == needed {
        let pending = PendingSiunitx {
            kind,
            needed,
            args,
            optional_bracket_depth: 0,
        };
        emit_siunitx(conv, &pending, output);
    } else {
        // Arguments are following siblings; collect them as we walk forward.
        conv.siunitx_arg_collector = Some(PendingSiunitx {
            kind,
            needed,
            args,
            optional_bracket_depth: 0,
        });
    }
}

/// Format a fully-collected siunitx command. Units are mapped through
/// [`LatexConverter::process_si_unit`] and wrapped in quotes so Typst renders
/// them upright (a unit is not a math variable).
pub(super) fn emit_siunitx(conv: &LatexConverter, pending: &PendingSiunitx, output: &mut String) {
    let arg = |i: usize| pending.args.get(i).map(String::as_str).unwrap_or("").trim();
    let (math_open, math_close) = if matches!(conv.state.mode, ConversionMode::Math) {
        ("", "")
    } else {
        ("$", "$")
    };
    match pending.kind {
        SiunitxKind::NumberUnit => {
            let unit = conv.process_si_unit(arg(1));
            let _ = write!(
                output,
                "{}{} space \"{}\"{}",
                math_open,
                arg(0),
                unit,
                math_close
            );
        }
        SiunitxKind::UnitOnly => {
            let unit = conv.process_si_unit(arg(0));
            let _ = write!(output, "{}\"{}\"{}", math_open, unit, math_close);
        }
        SiunitxKind::NumberOnly => {
            let _ = write!(output, "{}{}{}", math_open, arg(0), math_close);
        }
        SiunitxKind::Angle => {
            let _ = write!(output, "{}{}°{}", math_open, arg(0), math_close);
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RefSupplement {
    FullWord,
    Abbreviated,
}

/// Classify an author-written supplement word sitting at the end of `output`.
///
/// `prefix_len` is where the word starts (after trimming trailing spaces), so a
/// full word can be dropped before Typst re-inserts its own supplement. An
/// abbreviation is kept and the caller suppresses Typst's supplement instead.
fn classify_trailing_ref_supplement(output: &str) -> Option<(RefSupplement, usize)> {
    const FULL_WORDS: &[&str] = &[
        "Section",
        "Subsection",
        "Subsubsection",
        "Chapter",
        "Table",
        "Figure",
        "Equation",
        "Equations",
        "Appendix",
        "Part",
    ];
    const ABBREVIATIONS: &[&str] = &[
        "Subsec.", "Secs.", "Sec.", "Figs.", "Fig.", "Tabs.", "Tab.", "Eqs.", "Eq.", "Chs.", "Ch.",
        "Apps.", "App.",
    ];
    let trimmed = output.trim_end_matches([' ', '\t', '~']);
    for word in FULL_WORDS {
        if let Some(prefix) = trimmed.strip_suffix(word) {
            if supplement_boundary(prefix) {
                return Some((RefSupplement::FullWord, prefix.len()));
            }
        }
    }
    for abbr in ABBREVIATIONS {
        if let Some(prefix) = trimmed.strip_suffix(abbr) {
            if supplement_boundary(prefix) {
                return Some((RefSupplement::Abbreviated, prefix.len()));
            }
        }
    }
    None
}

fn supplement_boundary(prefix: &str) -> bool {
    prefix.is_empty() || prefix.ends_with(|c: char| c.is_whitespace() || "~([{".contains(c))
}

/// `\section`'s Typst heading depth for a document class. report/book/memoir put
/// `\chapter` at depth 1, so their `\section` is depth 2 (`==`); everything else
/// (article, or an undetected class) treats `\section` as depth 1 (`=`).
pub(super) fn section_base_level(class: Option<&str>) -> u8 {
    u8::from(matches!(
        class,
        Some("report") | Some("book") | Some("memoir")
    ))
}

/// Render the title of a starred sectioning command.
///
/// The starred forms suppress numbering, which Typst's `=` shorthand cannot
/// express, so a heading goes through the explicit `#heading` element. The
/// other forms keep the layout their unstarred counterpart uses, minus the
/// number.
pub(super) fn emit_starred_section(pending: PendingSection, title: &str, output: &mut String) {
    match pending {
        PendingSection::Heading { level } => {
            let _ = write!(
                output,
                "\n#heading(level: {}, numbering: none)[{}]\n",
                level + 1,
                title
            );
        }
        PendingSection::Part => {
            output.push_str("\n#v(2em)\n");
            output.push_str("#align(center)[\n");
            let _ = writeln!(output, "  #text(2em, weight: \"bold\")[{}]", title);
            output.push_str("]\n");
            output.push_str("#v(2em)\n\n");
        }
        PendingSection::Subparagraph => {
            output.push('\n');
            super::context::emit_typst_emph(title, output);
            output.push('\n');
        }
    }
}

/// Whether this sectioning command carries the `*` modifier.
///
/// `\section*{T}` binds the `*` as the command's single term argument, because
/// mitex's argument grammar knows only term/bracket/paren kinds and so has no
/// way to describe a star. Recognising it here and taking the real title from
/// the group that follows is what keeps the heading from being named `*` with
/// its title demoted to body text (issue #45).
fn takes_section_star(conv: &LatexConverter, cmd: &CmdItem) -> bool {
    conv.get_required_arg(cmd, 0).as_deref().map(str::trim) == Some("*")
}

/// Convert section heading with proper level
fn convert_section(conv: &mut LatexConverter, cmd: &CmdItem, level: u8, output: &mut String) {
    if takes_section_star(conv, cmd) {
        conv.pending_section = Some(PendingSection::Heading { level });
        return;
    }

    if let Some(title) = conv.convert_required_arg(cmd, 0) {
        output.push('\n');
        for _ in 0..=level {
            output.push('=');
        }
        output.push(' ');
        output.push_str(title.trim());
        output.push('\n');
    }
}
