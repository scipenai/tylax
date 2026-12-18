//! Utility functions for LaTeX to Typst conversion
//!
//! This module contains pure utility functions that don't depend on converter state.

use mitex_parser::syntax::{CmdItem, SyntaxElement, SyntaxKind, SyntaxNode};
use rowan::ast::AstNode;
use std::fmt::Write;

// =============================================================================
// Text Processing Utilities
// =============================================================================

/// Raw text shows every character, so LaTeX escapes in a `\texttt` argument
/// are resolved before it goes between backticks.
pub fn unescape_texttt(text: &str) -> String {
    const WORDS: [(&str, char); 3] = [
        ("textbackslash", '\\'),
        ("textasciitilde", '~'),
        ("textasciicircum", '^'),
    ];
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(i) = rest.find('\\') {
        out.push_str(&rest[..i]);
        let after = &rest[i + 1..];
        if let Some((word, c)) = WORDS.iter().find(|(word, _)| {
            after.starts_with(word)
                && !after[word.len()..].starts_with(|ch: char| ch.is_ascii_alphabetic())
        }) {
            out.push(*c);
            // TeX drops following whitespace after a control word unless terminated by `{}`.
            let tail = &after[word.len()..];
            rest = tail
                .strip_prefix("{}")
                .unwrap_or_else(|| tail.trim_start_matches([' ', '\t']));
        } else if let Some(c) = after.chars().next().filter(|c| "_%&#${} ".contains(*c)) {
            out.push(c);
            rest = &after[1..];
        } else if let Some(c @ ('~' | '^')) = after.chars().next() {
            out.push(c);
            rest = after[1..].strip_prefix("{}").unwrap_or(&after[1..]);
        } else {
            out.push('\\');
            rest = after;
        }
    }
    out.push_str(rest);
    out
}

/// Sanitize a label name for Typst compatibility
/// Converts colons to hyphens since Typst labels work better with hyphens
pub fn sanitize_label(label: &str) -> String {
    label.replace([':', ' ', '_'], "-")
}

/// Convert integer to Roman numeral
pub fn to_roman_numeral(num: usize) -> String {
    if num == 0 {
        return "0".to_string();
    }

    let values = [
        (1000, "M"),
        (900, "CM"),
        (500, "D"),
        (400, "CD"),
        (100, "C"),
        (90, "XC"),
        (50, "L"),
        (40, "XL"),
        (10, "X"),
        (9, "IX"),
        (5, "V"),
        (4, "IV"),
        (1, "I"),
    ];

    let mut result = String::new();
    let mut n = num;

    for (value, symbol) in values {
        while n >= value {
            result.push_str(symbol);
            n -= value;
        }
    }

    result
}

// =============================================================================
// Command Protection/Restoration
// =============================================================================

/// Protect zero-argument commands from being lost during parsing.
/// Replaces specific commands with Unicode private use area placeholders that survive the MiTeX parser.
pub fn protect_zero_arg_commands(input: &str) -> String {
    let mut result = input.to_string();
    // Use text placeholders wrapped in Private Use Area characters to avoid parser interference.
    result = result.replace("\\today", "\u{E000}TODAY\u{E001}");
    result = result.replace("\\LaTeX", "\u{E000}LATEX\u{E001}");
    result = result.replace("\\TeX", "\u{E000}TEX\u{E001}");
    result = result.replace("\\XeTeX", "\u{E000}XETEX\u{E001}");
    result = result.replace("\\LuaTeX", "\u{E000}LUATEX\u{E001}");
    result = result.replace("\\pdfTeX", "\u{E000}PDFTEX\u{E001}");
    result = result.replace("\\BibTeX", "\u{E000}BIBTEX\u{E001}");
    result
}

/// Restore protected commands after conversion
pub fn restore_protected_commands(input: &str) -> String {
    let mut result = input.to_string();
    result = result.replace("\u{E000}TODAY\u{E001}", "#datetime.today().display()");
    result = result.replace("\u{E000}LATEX\u{E001}", "LaTeX");
    result = result.replace("\u{E000}TEX\u{E001}", "TeX");
    result = result.replace("\u{E000}XETEX\u{E001}", "XeTeX");
    result = result.replace("\u{E000}LUATEX\u{E001}", "LuaTeX");
    result = result.replace("\u{E000}PDFTEX\u{E001}", "pdfTeX");
    result = result.replace("\u{E000}BIBTEX\u{E001}", "BibTeX");
    result
}

// =============================================================================
// Whitespace Cleaning
// =============================================================================

/// Clean up excessive whitespace in the output.
///
/// This function performs the following normalizations:
/// - Removes leading/trailing blank lines
/// - Collapses multiple consecutive blank lines into one (preserving paragraph breaks)
/// - Trims trailing whitespace on each line
/// - Preserves code blocks (```...```) exactly as-is
pub fn clean_whitespace(input: &str) -> String {
    let mut result = String::new();
    let mut consecutive_newlines = 0;
    let mut in_code_block = false;

    for line in input.lines() {
        let trimmed = line.trim_end();

        // Check for code block delimiters (``` with optional language)
        if trimmed.starts_with("```") {
            in_code_block = !in_code_block;
            // Output code block delimiter as-is
            result.push_str(line);
            result.push('\n');
            consecutive_newlines = 1;
            continue;
        }

        // Inside code block: preserve everything as-is
        if in_code_block {
            result.push_str(line);
            result.push('\n');
            continue;
        }

        // Outside code block: apply whitespace cleanup
        if trimmed.is_empty() {
            consecutive_newlines += 1;
            // Allow at most one blank line (which is two newlines in a row)
            if consecutive_newlines <= 2 {
                result.push('\n');
            }
        } else {
            // Non-empty line - reset counter and output
            result.push_str(trimmed);
            result.push('\n');
            consecutive_newlines = 1; // Count this line's newline
        }
    }

    // Remove leading blank lines
    let result = result.trim_start_matches('\n').to_string();
    // Remove trailing blank lines but keep one final newline
    let result = result.trim_end().to_string();
    if result.is_empty() {
        result
    } else {
        result + "\n"
    }
}

// =============================================================================
// AST Text Extraction
// =============================================================================

/// Extract all text from a node (strips braces - use for math/simple content)
pub fn extract_node_text(node: &SyntaxNode) -> String {
    let mut text = String::new();
    for child in node.children_with_tokens() {
        match child {
            SyntaxElement::Token(t) => {
                if !matches!(
                    t.kind(),
                    SyntaxKind::TokenLBrace
                        | SyntaxKind::TokenRBrace
                        | SyntaxKind::TokenLBracket
                        | SyntaxKind::TokenRBracket
                ) {
                    text.push_str(t.text());
                }
            }
            SyntaxElement::Node(n) => {
                text.push_str(&extract_node_text(&n));
            }
        }
    }
    text
}

/// Extract all text from a node preserving braces (use for text content with commands)
pub fn extract_node_text_with_braces(node: &SyntaxNode) -> String {
    let mut text = String::new();
    for child in node.children_with_tokens() {
        match child {
            SyntaxElement::Token(t) => {
                text.push_str(t.text());
            }
            SyntaxElement::Node(n) => {
                text.push_str(&extract_node_text_with_braces(&n));
            }
        }
    }
    text
}

/// Extract text content from an argument node
pub fn extract_arg_content(node: &SyntaxNode) -> String {
    extract_arg_content_untrimmed(node).trim().to_string()
}

/// `extract_arg_content` with the edge spaces kept, for text arguments, where
/// they are typeset: `x\text{ if }y`.
pub fn extract_arg_content_untrimmed(node: &SyntaxNode) -> String {
    let mut content = String::new();
    for child in node.children_with_tokens() {
        match child.kind() {
            SyntaxKind::TokenLBrace
            | SyntaxKind::TokenRBrace
            | SyntaxKind::TokenLBracket
            | SyntaxKind::TokenRBracket => continue,
            SyntaxKind::ItemCurly | SyntaxKind::ItemBracket => {
                if let SyntaxElement::Node(n) = child {
                    content.push_str(&extract_node_text(&n));
                }
            }
            _ => {
                if let SyntaxElement::Token(t) = child {
                    content.push_str(t.text());
                } else if let SyntaxElement::Node(n) = child {
                    content.push_str(&extract_node_text(&n));
                }
            }
        }
    }
    content
}

/// Extract argument content preserving inner braces but stripping outermost
pub fn extract_arg_content_with_braces(node: &SyntaxNode) -> String {
    let mut content = String::new();
    for child in node.children_with_tokens() {
        match child.kind() {
            // Skip the outermost braces/brackets (direct tokens)
            SyntaxKind::TokenLBrace
            | SyntaxKind::TokenRBrace
            | SyntaxKind::TokenLBracket
            | SyntaxKind::TokenRBracket => continue,
            // For ItemCurly/ItemBracket, extract their *inner* content (skip their braces)
            SyntaxKind::ItemCurly | SyntaxKind::ItemBracket => {
                if let SyntaxElement::Node(n) = child {
                    // Recurse but skip the curly/bracket's own braces
                    content.push_str(&extract_curly_inner_content(&n));
                }
            }
            _ => {
                if let SyntaxElement::Token(t) = child {
                    content.push_str(t.text());
                } else if let SyntaxElement::Node(n) = child {
                    content.push_str(&extract_node_text_with_braces(&n));
                }
            }
        }
    }
    content.trim().to_string()
}

/// Extract inner content of a curly/bracket node, skipping its braces
pub fn extract_curly_inner_content(node: &SyntaxNode) -> String {
    let mut content = String::new();
    let skip_braces = node.kind() != SyntaxKind::ItemBracket;
    let skip_brackets = node.kind() == SyntaxKind::ItemBracket;
    for child in node.children_with_tokens() {
        match child.kind() {
            // Skip only the delimiters belonging to this node kind so `[...]` inside `{...}` survives.
            SyntaxKind::TokenLBrace | SyntaxKind::TokenRBrace if skip_braces => continue,
            SyntaxKind::TokenLBracket | SyntaxKind::TokenRBracket if skip_brackets => continue,
            _ => {
                if let SyntaxElement::Token(t) = child {
                    content.push_str(t.text());
                } else if let SyntaxElement::Node(n) = child {
                    // For nested structures, preserve their braces
                    content.push_str(&extract_node_text_with_braces(&n));
                }
            }
        }
    }
    content
}

pub(crate) fn unescape_texttt_command(cmd_text: &str) -> Option<(&'static str, bool)> {
    match cmd_text {
        r"\{" => Some(("{", false)),
        r"\}" => Some(("}", false)),
        r"\_" => Some(("_", false)),
        r"\%" => Some(("%", false)),
        r"\#" => Some(("#", false)),
        r"\$" => Some(("$", false)),
        r"\&" => Some(("&", false)),
        r"\ " => Some((" ", false)),
        r"\~" => Some(("~", false)),
        r"\^" => Some(("^", false)),
        r"\textbackslash" => Some((r"\", true)),
        r"\textasciitilde" => Some(("~", true)),
        r"\textasciicircum" => Some(("^", true)),
        _ => None,
    }
}

pub(crate) fn lookup_tylaxop_cmd<'a>(
    node: &SyntaxNode,
    ops: &'a super::engine::ops::ConverterOpTable,
) -> Option<&'a super::engine::ops::ConverterOp> {
    let cmd = CmdItem::cast(node.clone())?;
    if cmd.name_tok().is_none_or(|t| t.text() != "\\tylaxop") {
        return None;
    }
    let arg = cmd
        .syntax()
        .children()
        .find(super::context::is_required_clause)
        .map(|c| extract_arg_content(&c))?;
    ops.lookup_raw(&arg)
}

fn extract_texttt_into(
    node: &SyntaxNode,
    ops: &super::engine::ops::ConverterOpTable,
    content: &mut String,
    skip_spaces: &mut bool,
) {
    for child in node.children_with_tokens() {
        match child {
            SyntaxElement::Token(t) => match t.kind() {
                SyntaxKind::TokenLBrace | SyntaxKind::TokenRBrace => {
                    *skip_spaces = false;
                }
                SyntaxKind::TokenWhiteSpace => {
                    if *skip_spaces {
                        let rest = t.text().trim_start_matches([' ', '\t']);
                        *skip_spaces = false;
                        content.push_str(rest);
                    } else {
                        content.push_str(t.text());
                    }
                }
                SyntaxKind::TokenCommandSym => {
                    if let Some((unescaped, drops_space)) = unescape_texttt_command(t.text()) {
                        content.push_str(unescaped);
                        *skip_spaces = drops_space;
                    } else {
                        *skip_spaces = false;
                        content.push_str(t.text());
                    }
                }
                _ => {
                    *skip_spaces = false;
                    content.push_str(t.text());
                }
            },
            SyntaxElement::Node(n) => {
                if n.kind() == SyntaxKind::ItemCmd {
                    if lookup_tylaxop_cmd(&n, ops).is_some() {
                        *skip_spaces = false;
                        continue;
                    }
                    if let Some(cmd_name) = CmdItem::cast(n.clone())
                        .and_then(|c| c.name_tok())
                        .map(|t| t.text().to_string())
                    {
                        if let Some((unescaped, drops_space)) = unescape_texttt_command(&cmd_name) {
                            content.push_str(unescaped);
                            let mut arg_skip = drops_space;
                            let mut has_args = false;
                            for arg in n.children() {
                                if arg.kind() != SyntaxKind::ClauseCommandName {
                                    has_args = true;
                                    arg_skip = false;
                                    extract_texttt_into(&arg, ops, content, &mut arg_skip);
                                }
                            }
                            *skip_spaces = if has_args { arg_skip } else { drops_space };
                            continue;
                        }
                    }
                }
                if n.kind() == SyntaxKind::ItemCurly {
                    *skip_spaces = false;
                }
                extract_texttt_into(&n, ops, content, skip_spaces);
            }
        }
    }
}

/// Extract content for `\texttt{...}`: strip TeX grouping braces while keeping
/// literal brackets `[...]` and resolving LaTeX escapes (`\{`, `\_`, `\textbackslash`, etc.).
pub(crate) fn extract_texttt_content(
    node: &SyntaxNode,
    ops: &super::engine::ops::ConverterOpTable,
) -> String {
    let mut content = String::new();
    let mut skip_spaces = false;
    extract_texttt_into(node, ops, &mut content, &mut skip_spaces);
    content
}

pub(crate) fn texttt_clause_needs_ordered_conversion(
    node: &SyntaxNode,
    ops: &super::engine::ops::ConverterOpTable,
) -> bool {
    node.descendants().any(|n| {
        n.kind() == SyntaxKind::ItemCmd
            && (lookup_tylaxop_cmd(&n, ops).is_some()
                || CmdItem::cast(n).is_some_and(|c| {
                    let has_cmd = c.name_tok().is_some_and(|t| {
                        let name = t.text();
                        matches!(name, "\\footnote" | "\\footnotetext" | "\\footnotemark")
                            || (matches!(
                                name,
                                "\\texttt"
                                    | "\\tt"
                                    | "\\textbf"
                                    | "\\bf"
                                    | "\\textit"
                                    | "\\it"
                                    | "\\emph"
                                    | "\\underline"
                                    | "\\textrm"
                                    | "\\text"
                                    | "\\textsf"
                                    | "\\mbox"
                                    | "\\hbox"
                            ) && c
                                .syntax()
                                .children()
                                .any(|ch| super::context::is_required_clause(&ch)))
                    });
                    has_cmd
                }))
    })
}

pub(crate) fn escape_typst_raw_string_lit(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

pub(crate) fn emit_typst_raw_inline(text: &str, output: &mut String) {
    if text.contains('`') {
        let escaped = escape_typst_raw_string_lit(text);
        let _ = write!(output, "#raw({escaped});");
    } else {
        let _ = write!(output, "`{text}`");
    }
}

/// Whether `s` ends with an odd number of consecutive `\` characters (a Typst line break).
pub(crate) fn ends_with_unescaped_backslash(s: &str) -> bool {
    s.bytes().rev().take_while(|&b| b == b'\\').count() % 2 == 1
}

/// Incremental Typst math bracket and string-literal state tracker.
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct BracketScanner {
    depth: usize,
    in_string: bool,
    after_line_break: bool,
}

impl BracketScanner {
    /// Current nesting depth of `(`, `[`, and `{`.
    pub(crate) fn depth(&self) -> usize {
        self.depth
    }

    /// Reset bracket and string state across paragraph or `$` math boundaries.
    pub(crate) fn reset(&mut self) {
        self.depth = 0;
        self.in_string = false;
        self.after_line_break = false;
    }

    /// Advance tracked state across `text` in $O(|text|)$ time.
    pub(crate) fn advance_math_stream(&mut self, text: &str) {
        let mut chars = text.chars().peekable();
        while let Some(ch) = chars.next() {
            if ch == '\n' {
                if self.after_line_break {
                    self.reset();
                    continue;
                }
                self.after_line_break = true;
            } else if self.after_line_break && !ch.is_whitespace() {
                self.after_line_break = false;
            }

            match ch {
                '\\' if matches!(chars.peek(), Some('\n' | '\r')) => {}
                '\\' => {
                    chars.next();
                }
                '"' => {
                    self.in_string = !self.in_string;
                }
                '$' if !self.in_string => {
                    self.reset();
                }
                _ if self.in_string => {}
                '(' | '[' | '{' => self.depth += 1,
                ')' | ']' | '}' => self.depth = self.depth.saturating_sub(1),
                _ => {}
            }
        }
    }
}

/// Whether `text` contains more unquoted, unescaped `{` than `}`.
pub(crate) fn has_more_open_braces(text: &str) -> bool {
    let mut opens = 0usize;
    let mut closes = 0usize;
    scan_brackets(text, |_, ch, _| {
        match ch {
            '{' => opens += 1,
            '}' => closes += 1,
            _ => {}
        }
        true
    });
    opens > closes
}

/// Walk the brackets of Typst math `text`, skipping strings and escapes.
///
/// `visit` is given every other character, with its byte offset and the
/// bracket depth before it, and stops the walk by returning `false`. Any of
/// `)`, `]` and `}` closes any of `(`, `[` and `{`, as in Typst, and a closing
/// bracket with nothing open leaves the depth at zero. Returns the depth at the
/// end, or `None` if `visit` stopped the walk.
pub fn scan_brackets(
    text: &str,
    mut visit: impl FnMut(usize, char, usize) -> bool,
) -> Option<usize> {
    let mut depth = 0usize;
    let mut in_string = false;
    let mut chars = text.char_indices();
    while let Some((offset, ch)) = chars.next() {
        match ch {
            '\\' => {
                chars.next();
                continue;
            }
            '"' => {
                in_string = !in_string;
                continue;
            }
            _ if in_string => continue,
            _ => {}
        }
        if !visit(offset, ch, depth) {
            return None;
        }
        match ch {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    Some(depth)
}

/// Escape each top-level comma and semicolon in Typst math content as `\,`
/// and `\;`.
///
/// Typst function calls treat top-level commas as argument separators, so
/// `sqrt(a, b)` is parsed as two arguments while `sqrt(a\, b)` is one, and a
/// semicolon makes the arguments an array. Wrapping the content in `{}` also
/// groups it, but Typst math draws those braces. Commas inside strings, escapes
/// and bracket pairs are left alone.
pub fn protect_top_level_comma(content: &str) -> String {
    let trimmed = content.trim();
    let mut out = String::with_capacity(trimmed.len());
    let mut copied = 0;
    scan_brackets(trimmed, |offset, ch, depth| {
        if depth == 0 && matches!(ch, ',' | ';') {
            let prefix = &trimmed[copied..offset];
            let kept = prefix.trim_end();
            out.push_str(kept);
            if kept.len() < prefix.len() && ends_with_unescaped_backslash(kept) {
                // Keep the space separating a Typst forced line break `\` from `\,`.
                out.push(' ');
            }
            out.push('\\');
            out.push(ch);
            copied = offset + 1;
        }
        true
    });
    out.push_str(&trimmed[copied..]);
    out
}

/// Whether every bracket in Typst math `content` closes, and none of
/// `separators` appears outside every bracket. Strings and escapes are skipped.
pub fn brackets_balanced(content: &str, separators: &[char]) -> bool {
    let balanced = scan_brackets(content, |_, ch, depth| {
        depth > 0 || !(matches!(ch, ')' | ']' | '}') || separators.contains(&ch))
    });
    balanced == Some(0)
}

// =============================================================================
// Caption Text Conversion
// =============================================================================

fn skip_caption_spaces(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) {
    while chars.peek().is_some_and(|c| c.is_ascii_whitespace()) {
        chars.next();
    }
}

fn read_balanced_group(
    chars: &mut std::iter::Peekable<std::str::Chars<'_>>,
    open: char,
    close: char,
) -> Option<String> {
    if chars.peek() != Some(&open) {
        return None;
    }
    chars.next();
    let mut content = String::new();
    let mut depth = 1usize;
    let mut brace_depth = 0usize;
    let mut escaped = false;
    for c in chars.by_ref() {
        if escaped {
            escaped = false;
            content.push(c);
            continue;
        }
        if c == '\\' {
            escaped = true;
            content.push(c);
            continue;
        }
        if open == '[' {
            if c == '{' {
                brace_depth += 1;
            } else if c == '}' && brace_depth > 0 {
                brace_depth -= 1;
            } else if brace_depth == 0 {
                if c == open {
                    depth += 1;
                } else if c == close {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
            }
        } else if c == open {
            depth += 1;
        } else if c == close {
            depth -= 1;
            if depth == 0 {
                break;
            }
        }
        content.push(c);
    }
    Some(content)
}

fn consume_metadata_footnote_args(
    chars: &mut std::iter::Peekable<std::str::Chars<'_>>,
) -> Option<(Option<String>, String)> {
    let mut look = chars.clone();
    skip_caption_spaces(&mut look);
    let opt = read_balanced_group(&mut look, '[', ']');
    skip_caption_spaces(&mut look);
    let body = read_balanced_group(&mut look, '{', '}')?;
    *chars = look;
    Some((opt, body))
}

fn consume_control_word_terminator(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) {
    let mut look = chars.clone();
    if look.next() == Some('{') && look.next() == Some('}') {
        *chars = look;
        return;
    }
    while let Some(&c) = chars.peek() {
        if c == ' ' || c == '\t' {
            chars.next();
        } else {
            break;
        }
    }
}

fn read_caption_command_name(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) -> String {
    let mut cmd = String::new();
    while let Some(&next) = chars.peek() {
        if next.is_ascii_alphabetic() {
            cmd.push(chars.next().unwrap());
        } else {
            break;
        }
    }
    if cmd.is_empty() {
        if let Some(&sym) = chars.peek() {
            if matches!(
                sym,
                '&' | '%'
                    | '_'
                    | '#'
                    | '$'
                    | '{'
                    | '}'
                    | '\\'
                    | ' '
                    | ','
                    | ';'
                    | ':'
                    | '!'
                    | '`'
                    | '\''
                    | '^'
                    | '"'
                    | '~'
            ) {
                cmd.push(chars.next().unwrap());
            }
        }
    }
    cmd
}

/// Apply a text accent to the leading character while preserving any suffix.
pub(crate) fn apply_text_accent(content: &str, accent: char) -> String {
    let mut chars = content.chars();
    let Some(c) = chars.next() else {
        return String::new();
    };
    let rest = chars.as_str();
    let composed = match accent {
        '`' => match c {
            'a' => Some('à'),
            'e' => Some('è'),
            'i' => Some('ì'),
            'o' => Some('ò'),
            'u' => Some('ù'),
            'A' => Some('À'),
            'E' => Some('È'),
            'I' => Some('Ì'),
            'O' => Some('Ò'),
            'U' => Some('Ù'),
            _ => None,
        },
        '\'' => match c {
            'a' => Some('á'),
            'e' => Some('é'),
            'i' => Some('í'),
            'o' => Some('ó'),
            'u' => Some('ú'),
            'y' => Some('ý'),
            'A' => Some('Á'),
            'E' => Some('É'),
            'I' => Some('Í'),
            'O' => Some('Ó'),
            'U' => Some('Ú'),
            'Y' => Some('Ý'),
            _ => None,
        },
        '^' => match c {
            'a' => Some('â'),
            'e' => Some('ê'),
            'i' => Some('î'),
            'o' => Some('ô'),
            'u' => Some('û'),
            'A' => Some('Â'),
            'E' => Some('Ê'),
            'I' => Some('Î'),
            'O' => Some('Ô'),
            'U' => Some('Û'),
            _ => None,
        },
        '~' => match c {
            'a' => Some('ã'),
            'n' => Some('ñ'),
            'o' => Some('õ'),
            'A' => Some('Ã'),
            'N' => Some('Ñ'),
            'O' => Some('Õ'),
            _ => None,
        },
        '"' => match c {
            'a' => Some('ä'),
            'e' => Some('ë'),
            'i' => Some('ï'),
            'o' => Some('ö'),
            'u' => Some('ü'),
            'y' => Some('ÿ'),
            'A' => Some('Ä'),
            'E' => Some('Ë'),
            'I' => Some('Ï'),
            'O' => Some('Ö'),
            'U' => Some('Ü'),
            _ => None,
        },
        _ => None,
    };
    match composed {
        Some(ch) => {
            let mut out = String::with_capacity(ch.len_utf8() + rest.len());
            out.push(ch);
            out.push_str(rest);
            out
        }
        None => content.to_string(),
    }
}

/// Apply cedilla to the leading character while preserving any suffix.
pub(crate) fn apply_cedilla(content: &str) -> String {
    let mut chars = content.chars();
    let Some(c) = chars.next() else {
        return String::new();
    };
    let rest = chars.as_str();
    let composed = match c {
        'c' => Some('ç'),
        'C' => Some('Ç'),
        _ => None,
    };
    match composed {
        Some(ch) => {
            let mut out = String::with_capacity(ch.len_utf8() + rest.len());
            out.push(ch);
            out.push_str(rest);
            out
        }
        None => content.to_string(),
    }
}

fn apply_caption_accent(
    cmd: &str,
    chars: &mut std::iter::Peekable<std::str::Chars<'_>>,
    typst_markup: bool,
) -> Option<String> {
    let accent = match cmd {
        "`" => Some('`'),
        "'" => Some('\''),
        "^" => Some('^'),
        "\"" => Some('"'),
        "~" => Some('~'),
        "c" => None,
        _ => return None,
    };
    skip_caption_spaces(chars);
    let raw = match chars.peek().copied() {
        Some('{') => match read_balanced_group(chars, '{', '}') {
            Some(g) => g,
            None => return Some(String::new()),
        },
        Some('\\') => {
            chars.next();
            let inner_cmd = read_caption_command_name(chars);
            if !inner_cmd.is_empty() && inner_cmd.chars().all(|c| c.is_ascii_alphabetic()) {
                consume_control_word_terminator(chars);
            }
            format!("\\{inner_cmd}")
        }
        Some(_) => chars.next().map(|c| c.to_string()).unwrap_or_default(),
        None => String::new(),
    };
    let base = match raw.trim() {
        "\\i" => "i".to_string(),
        "\\j" => "j".to_string(),
        _ => raw,
    };
    if base.is_empty() {
        return Some(match cmd {
            "^" => "^".to_string(),
            "~" => {
                if typst_markup {
                    "\\~".to_string()
                } else {
                    "~".to_string()
                }
            }
            _ => String::new(),
        });
    }
    Some(match accent {
        Some(ch) => apply_text_accent(&base, ch),
        None => apply_cedilla(&base),
    })
}

fn plain_metadata_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            let cmd = read_caption_command_name(&mut chars);
            if matches!(cmd.as_str(), "footnote" | "thanks")
                && consume_metadata_footnote_args(&mut chars).is_some()
            {
                continue;
            }
            if let Some(accented) = apply_caption_accent(&cmd, &mut chars, false) {
                out.push_str(&accented);
                continue;
            }
            if cmd == "texttt" {
                skip_caption_spaces(&mut chars);
                if let Some(arg) = read_balanced_group(&mut chars, '{', '}') {
                    out.push_str(&unescape_texttt(&arg));
                }
                continue;
            }
            if matches!(
                cmd.as_str(),
                "textbf"
                    | "bf"
                    | "textit"
                    | "it"
                    | "emph"
                    | "textsc"
                    | "underline"
                    | "textrm"
                    | "text"
                    | "textsf"
                    | "mbox"
                    | "hbox"
            ) || crate::data::symbols::is_caption_text_command(&cmd)
            {
                skip_caption_spaces(&mut chars);
                if let Some(arg) = read_balanced_group(&mut chars, '{', '}') {
                    out.push_str(&plain_metadata_text(&arg));
                }
                continue;
            }
            match cmd.as_str() {
                "&" | "%" | "_" | "#" | "$" | "{" | "}" => out.push_str(&cmd),
                "textbackslash" => {
                    consume_control_word_terminator(&mut chars);
                    out.push('\\');
                }
                "textasciitilde" => {
                    consume_control_word_terminator(&mut chars);
                    out.push('~');
                }
                "textasciicircum" => {
                    consume_control_word_terminator(&mut chars);
                    out.push('^');
                }
                "\\" | " " | "," | ";" | ":" => out.push(' '),
                "LaTeX" | "TeX" | "XeTeX" | "LuaTeX" | "pdfTeX" | "BibTeX" => out.push_str(&cmd),
                _ => {}
            }
        } else {
            out.push(ch);
        }
    }
    out
}

/// Convert caption/title/author text that may contain inline math and formatting commands
/// Handles LaTeX math mode ($...$) and text formatting commands
pub fn convert_caption_text(text: &str) -> String {
    convert_caption_text_impl(text, None)
}

/// Convert `\title` / `\author` / `\date` text, rendering `\footnote` and
/// `\thanks` as symbol-numbered footnotes (`*`, `†`, `‡`, ...) while returning
/// a matching plain-text string for `#set document(...)`.
pub(crate) fn convert_metadata_text(text: &str, fnsym_counter: &mut usize) -> (String, String) {
    let rendered = convert_caption_text_impl(text, Some(fnsym_counter));
    let plain = plain_metadata_text(text);
    (rendered, plain)
}

fn convert_caption_text_impl(text: &str, mut fnsym_counter: Option<&mut usize>) -> String {
    let mut result = String::new();
    let mut chars = text.chars().peekable();

    while let Some(ch) = chars.next() {
        if ch == '$' {
            // Collect math content until closing $
            let mut math_content = String::new();
            while let Some(&next) = chars.peek() {
                if next == '$' {
                    chars.next(); // consume closing $
                    break;
                }
                math_content.push(chars.next().unwrap());
            }
            // Convert the math content
            let converted = super::latex_math_to_typst(&math_content);
            result.push('$');
            result.push_str(&converted);
            result.push('$');
        } else if ch == '\\' {
            // Handle backslash commands in text mode
            let cmd = read_caption_command_name(&mut chars);

            if matches!(cmd.as_str(), "footnote" | "thanks") {
                if let Some(counter) = fnsym_counter.as_deref_mut() {
                    if let Some((opt, body)) = consume_metadata_footnote_args(&mut chars) {
                        let conv_body = convert_caption_text(&body);
                        let safe_body =
                            super::context::escape_unmatched_content_brackets(conv_body.trim());
                        if let Some(opt_str) = opt {
                            let conv_opt = convert_caption_text(&opt_str);
                            let trimmed_opt = conv_opt.trim();
                            if trimmed_opt.is_empty() {
                                let _ = write!(
                                    result,
                                    "#footnote(numbering: (..) => \"\")[#counter(footnote).update(n => calc.max(0, n - 1));{safe_body}]"
                                );
                            } else {
                                let safe_opt =
                                    super::context::escape_unmatched_content_brackets(trimmed_opt);
                                let _ = write!(
                                    result,
                                    "#footnote(numbering: (..) => [{safe_opt}])[#counter(footnote).update(n => calc.max(0, n - 1));{safe_body}]"
                                );
                            }
                        } else {
                            *counter += 1;
                            let k = *counter;
                            let _ = write!(
                                result,
                                "#footnote(numbering: (..) => numbering(\"*\", {k}))[#counter(footnote).update(n => calc.max(0, n - 1));{safe_body}]"
                            );
                        }
                        continue;
                    }
                }
            }

            if let Some(accented) = apply_caption_accent(&cmd, &mut chars, true) {
                result.push_str(&accented);
                continue;
            }

            // Check if this command takes a braced argument
            let has_arg = crate::data::symbols::is_caption_text_command(&cmd);

            // Extract argument content if present
            let arg_content = if has_arg {
                skip_caption_spaces(&mut chars);
                read_balanced_group(&mut chars, '{', '}')
            } else {
                None
            };

            // Convert common text-mode commands
            match cmd.as_str() {
                "textbf" | "bf" => {
                    let inner = arg_content
                        .as_deref()
                        .map(|s| convert_caption_text_impl(s, fnsym_counter.as_deref_mut()))
                        .unwrap_or_default();
                    super::context::emit_typst_strong(&inner, &mut result);
                }
                "textit" | "it" | "emph" => {
                    let inner = arg_content
                        .as_deref()
                        .map(|s| convert_caption_text_impl(s, fnsym_counter.as_deref_mut()))
                        .unwrap_or_default();
                    super::context::emit_typst_emph(&inner, &mut result);
                }
                "texttt" => {
                    if let Some(content) = arg_content {
                        let unescaped = unescape_texttt(&content); // Don't recurse for monospace
                        emit_typst_raw_inline(&unescaped, &mut result);
                    } else {
                        result.push_str("``");
                    }
                }
                "textsc" => {
                    result.push_str("#smallcaps[");
                    if let Some(content) = arg_content {
                        result.push_str(&convert_caption_text_impl(
                            &content,
                            fnsym_counter.as_deref_mut(),
                        ));
                    }
                    result.push(']');
                }
                "underline" => {
                    result.push_str("#underline[");
                    if let Some(content) = arg_content {
                        result.push_str(&convert_caption_text_impl(
                            &content,
                            fnsym_counter.as_deref_mut(),
                        ));
                    }
                    result.push(']');
                }
                "textrm" | "text" | "mbox" | "hbox" => {
                    // Just include the content
                    if let Some(content) = arg_content {
                        result.push_str(&convert_caption_text_impl(
                            &content,
                            fnsym_counter.as_deref_mut(),
                        ));
                    }
                }
                "textsf" => {
                    result.push_str("#text(font: \"sans-serif\")[");
                    if let Some(content) = arg_content {
                        result.push_str(&convert_caption_text_impl(
                            &content,
                            fnsym_counter.as_deref_mut(),
                        ));
                    }
                    result.push(']');
                }
                // Date/time commands
                "today" => result.push_str("#datetime.today().display()"),

                // LaTeX logo commands
                "LaTeX" => result.push_str("LaTeX"),
                "TeX" => result.push_str("TeX"),
                "XeTeX" => result.push_str("XeTeX"),
                "LuaTeX" => result.push_str("LuaTeX"),
                "pdfTeX" => result.push_str("pdfTeX"),
                "BibTeX" => result.push_str("BibTeX"),

                // Common escapes
                "&" => result.push('&'),
                "%" => result.push('%'),
                "_" => result.push_str("\\_"), // _ needs escaping in text mode
                "#" => result.push_str("\\#"), // # needs escaping in Typst
                "$" => result.push_str("\\$"), // $ needs escaping in Typst
                "{" => result.push('{'),
                "}" => result.push('}'),
                "textbackslash" => {
                    consume_control_word_terminator(&mut chars);
                    result.push_str("\\\\");
                }
                "textasciitilde" => {
                    consume_control_word_terminator(&mut chars);
                    result.push_str("\\~");
                }
                "textasciicircum" => {
                    consume_control_word_terminator(&mut chars);
                    result.push('^');
                }
                "\\" => result.push_str("\\ "), // line break
                " " | "," | ";" | ":" => result.push(' '),
                "" | "!" => {
                    // Already consumed or negative thin space, do nothing
                }
                _ => {
                    // For unknown commands, skip the backslash (don't output raw LaTeX)
                    // If there's an argument, output its content
                    if let Some(content) = arg_content {
                        result.push_str(&convert_caption_text_impl(
                            &content,
                            fnsym_counter.as_deref_mut(),
                        ));
                    }
                    // Otherwise, just skip the unknown command
                }
            }
        } else if ch == '@' {
            // `@` starts a reference in Typst markup (e.g. jane@example.com),
            // except inside an active `http://` / `https://` auto-link.
            if super::context::ProseUrlTracker::ends_in_url(&result) {
                result.push('@');
            } else {
                result.push_str("\\@");
            }
        } else if ch == '/' && result.ends_with('/') {
            if super::context::ProseUrlTracker::ends_in_url(&result)
                || result.ends_with("http:/")
                || result.ends_with("https:/")
            {
                result.push('/');
            } else {
                result.push_str("\\/");
            }
        } else {
            result.push(ch);
        }
    }

    result
}
