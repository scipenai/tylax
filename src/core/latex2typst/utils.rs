//! Utility functions for LaTeX to Typst conversion
//!
//! This module contains pure utility functions that don't depend on converter state.

use mitex_parser::syntax::{CmdItem, SyntaxElement, SyntaxKind, SyntaxNode};
use rowan::ast::AstNode;

// =============================================================================
// Text Processing Utilities
// =============================================================================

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

fn unescape_texttt_command(cmd_text: &str) -> Option<&'static str> {
    match cmd_text {
        r"\{" => Some("{"),
        r"\}" => Some("}"),
        r"\_" => Some("_"),
        r"\%" => Some("%"),
        r"\#" => Some("#"),
        r"\$" => Some("$"),
        r"\&" => Some("&"),
        r"\ " => Some(" "),
        r"\textbackslash" => Some(r"\"),
        r"\textasciitilde" => Some("~"),
        r"\textasciicircum" => Some("^"),
        _ => None,
    }
}

/// Extract content for `\texttt{...}`: strip TeX grouping braces while keeping
/// literal brackets `[...]` and unescaping `\{` / `\}` / etc.
pub(crate) fn extract_texttt_content(node: &SyntaxNode) -> String {
    let mut content = String::new();
    for child in node.children_with_tokens() {
        match child {
            SyntaxElement::Token(t) => match t.kind() {
                SyntaxKind::TokenLBrace | SyntaxKind::TokenRBrace => continue,
                SyntaxKind::TokenCommandSym => {
                    if let Some(unescaped) = unescape_texttt_command(t.text()) {
                        content.push_str(unescaped);
                    } else {
                        content.push_str(t.text());
                    }
                }
                _ => content.push_str(t.text()),
            },
            SyntaxElement::Node(n) => {
                if n.kind() == SyntaxKind::ItemCmd {
                    if let Some(cmd_name) = CmdItem::cast(n.clone())
                        .and_then(|c| c.name_tok())
                        .map(|t| t.text().to_string())
                    {
                        if let Some(unescaped) = unescape_texttt_command(&cmd_name) {
                            content.push_str(unescaped);
                            continue;
                        }
                    }
                }
                content.push_str(&extract_texttt_content(&n));
            }
        }
    }
    content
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

/// Convert caption/title/author text that may contain inline math and formatting commands
/// Handles LaTeX math mode ($...$) and text formatting commands
pub fn convert_caption_text(text: &str) -> String {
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
            let mut cmd = String::new();
            while let Some(&next) = chars.peek() {
                if next.is_ascii_alphabetic() {
                    cmd.push(chars.next().unwrap());
                } else {
                    break;
                }
            }

            // Check if this command takes a braced argument
            let has_arg = crate::data::symbols::is_caption_text_command(&cmd);

            // Extract argument content if present
            let arg_content = if has_arg {
                // Skip whitespace
                while let Some(&' ') = chars.peek() {
                    chars.next();
                }
                // Check for opening brace
                if chars.peek() == Some(&'{') {
                    chars.next(); // consume '{'
                    let mut content = String::new();
                    let mut brace_depth = 1;
                    for c in chars.by_ref() {
                        if c == '{' {
                            brace_depth += 1;
                            content.push(c);
                        } else if c == '}' {
                            brace_depth -= 1;
                            if brace_depth == 0 {
                                break;
                            }
                            content.push(c);
                        } else {
                            content.push(c);
                        }
                    }
                    Some(content)
                } else {
                    None
                }
            } else {
                None
            };

            // Convert common text-mode commands
            match cmd.as_str() {
                "textbf" | "bf" => {
                    let inner = arg_content
                        .as_deref()
                        .map(convert_caption_text)
                        .unwrap_or_default();
                    super::context::emit_typst_strong(&inner, &mut result);
                }
                "textit" | "it" | "emph" => {
                    let inner = arg_content
                        .as_deref()
                        .map(convert_caption_text)
                        .unwrap_or_default();
                    super::context::emit_typst_emph(&inner, &mut result);
                }
                "texttt" => {
                    result.push('`');
                    if let Some(content) = arg_content {
                        result.push_str(&content); // Don't recurse for monospace
                    }
                    result.push('`');
                }
                "textsc" => {
                    result.push_str("#smallcaps[");
                    if let Some(content) = arg_content {
                        result.push_str(&convert_caption_text(&content));
                    }
                    result.push(']');
                }
                "underline" => {
                    result.push_str("#underline[");
                    if let Some(content) = arg_content {
                        result.push_str(&convert_caption_text(&content));
                    }
                    result.push(']');
                }
                "textrm" | "text" | "mbox" | "hbox" => {
                    // Just include the content
                    if let Some(content) = arg_content {
                        result.push_str(&convert_caption_text(&content));
                    }
                }
                "textsf" => {
                    result.push_str("#text(font: \"sans-serif\")[");
                    if let Some(content) = arg_content {
                        result.push_str(&convert_caption_text(&content));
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
                "\\" => result.push_str("\\ "), // line break
                "" => {
                    // Just a backslash followed by non-alpha (like \\ or \&)
                    // Already consumed, do nothing
                }
                _ => {
                    // For unknown commands, skip the backslash (don't output raw LaTeX)
                    // If there's an argument, output its content
                    if let Some(content) = arg_content {
                        result.push_str(&convert_caption_text(&content));
                    }
                    // Otherwise, just skip the unknown command
                }
            }
        } else {
            result.push(ch);
        }
    }

    result
}

// =============================================================================
// Boundary Lookahead
// =============================================================================

/// Characters Typst accepts inside a label literal / `@ref` target.
fn is_typst_label_char(ch: char) -> bool {
    typst_syntax::is_id_continue(ch) || matches!(ch, ':' | '.')
}

/// Whether the emitted text starting with `next` extends a shorthand `@label`
/// reference target. Typst consumes the longest label-literal run and strips a
/// trailing `.`/`:` run, so dots or colons alone are harmless, while a word
/// character, underscore, hyphen, or a dot/colon run followed by one is not.
pub fn reference_target_extends(next: &str) -> bool {
    for ch in next.chars() {
        if !is_typst_label_char(ch) {
            return false;
        }
        if !matches!(ch, '.' | ':') {
            return true;
        }
    }
    false
}

/// Whether the emitted text starting with `next` would continue a Typst
/// embedded call expression (`#ref(...)`, ...): field access, call, or another
/// content argument.
pub fn embedded_call_needs_terminator(next: &str) -> bool {
    let mut chars = next.chars();
    match chars.next() {
        Some('(' | '[') => true,
        Some('.') => chars
            .next()
            .is_some_and(|ch| ch.is_alphanumeric() || matches!(ch, '_' | '(' | '[')),
        _ => false,
    }
}

/// A conservative prediction of the first `max_chars` Typst characters emitted
/// after `node`. It walks following siblings (and enclosing wrappers such as a
/// script attachment), unwraps brace groups, skips TeX comments, and knows the
/// leading output of commands that produce plain text or markup wrappers.
/// Any command whose output cannot be classified contributes a word character
/// so callers choose the safe explicit form rather than risk a broken label.
pub fn next_emitted_chars_after(node: &SyntaxNode, max_chars: usize) -> String {
    let mut out = String::new();
    let mut current = node.clone();
    loop {
        let mut sibling = current.next_sibling_or_token();
        while let Some(el) = sibling {
            let parent_kind = syntax_element_parent(&el).map(|parent| parent.kind());
            if !emit_element_chars(&el, parent_kind, max_chars, &mut out) {
                return out;
            }
            if out.chars().count() >= max_chars {
                return out;
            }
            sibling = el.next_sibling_or_token();
        }
        match current.parent() {
            Some(parent) => current = parent,
            None => return out,
        }
    }
}

fn syntax_element_parent(el: &SyntaxElement) -> Option<SyntaxNode> {
    match el {
        SyntaxElement::Node(node) => node.parent(),
        SyntaxElement::Token(token) => token.parent(),
    }
}

fn push_emitted_char(out: &mut String, ch: char, max_chars: usize) -> bool {
    if out.chars().count() >= max_chars {
        return false;
    }
    out.push(ch);
    true
}

/// Append a conservative prediction of the characters emitted by `el`.
/// Returns `false` only when the prediction hit `max_chars`, otherwise `true`
/// so the caller can continue with following siblings.
fn emit_element_chars(
    el: &SyntaxElement,
    parent_kind: Option<SyntaxKind>,
    max_chars: usize,
    out: &mut String,
) -> bool {
    let kind = el.kind();
    match kind {
        SyntaxKind::TokenComment
        | SyntaxKind::ItemBlockComment
        | SyntaxKind::TokenLBrace
        | SyntaxKind::TokenRBrace => true,
        SyntaxKind::ItemCurly
        | SyntaxKind::ItemText
        | SyntaxKind::ScopeRoot
        | SyntaxKind::ClauseArgument
        | SyntaxKind::ItemParen
        | SyntaxKind::ItemBracket => {
            if let SyntaxElement::Node(node) = el {
                let skip_brackets = matches!(kind, SyntaxKind::ItemBracket);
                for child in node.children_with_tokens() {
                    if matches!(
                        child.kind(),
                        SyntaxKind::TokenLBrace | SyntaxKind::TokenRBrace
                    ) || (skip_brackets
                        && matches!(
                            child.kind(),
                            SyntaxKind::TokenLBracket | SyntaxKind::TokenRBracket
                        ))
                    {
                        continue;
                    }
                    if !emit_element_chars(&child, Some(kind), max_chars, out) {
                        return false;
                    }
                    if out.chars().count() >= max_chars {
                        return false;
                    }
                }
            }
            true
        }
        SyntaxKind::ItemAttachComponent => {
            if let SyntaxElement::Node(node) = el {
                for child in node.children_with_tokens() {
                    if !emit_element_chars(&child, Some(kind), max_chars, out) {
                        return false;
                    }
                    if out.chars().count() >= max_chars {
                        return false;
                    }
                }
            }
            true
        }
        SyntaxKind::ItemCmd => match el {
            SyntaxElement::Node(node) => emit_command_prediction(node, max_chars, out),
            SyntaxElement::Token(_) => true,
        },
        SyntaxKind::ItemFormula => push_emitted_char(out, '$', max_chars),
        SyntaxKind::ItemEnv | SyntaxKind::ItemBegin | SyntaxKind::ItemEnd => {
            push_emitted_char(out, '#', max_chars)
        }
        SyntaxKind::ItemLR | SyntaxKind::ClauseLR => push_emitted_char(out, '(', max_chars),
        SyntaxKind::ItemNewLine => push_emitted_char(out, '\\', max_chars),
        SyntaxKind::TokenWhiteSpace | SyntaxKind::TokenLineBreak => {
            let ch = match el {
                SyntaxElement::Node(_) => ' ',
                SyntaxElement::Token(token) => token.text().chars().next().unwrap_or(' '),
            };
            push_emitted_char(out, ch, max_chars)
        }
        SyntaxKind::TokenWord => {
            if let SyntaxElement::Token(token) = el {
                for ch in token.text().chars() {
                    if !push_emitted_char(out, ch, max_chars) {
                        return false;
                    }
                }
            }
            true
        }
        SyntaxKind::TokenTilde => push_emitted_char(out, ' ', max_chars),
        SyntaxKind::TokenUnderscore => {
            let ch = if matches!(parent_kind, Some(SyntaxKind::ItemAttachComponent)) {
                '_'
            } else {
                '\\'
            };
            push_emitted_char(out, ch, max_chars)
        }
        SyntaxKind::TokenCaret => {
            let ch = if matches!(parent_kind, Some(SyntaxKind::ItemAttachComponent)) {
                '^'
            } else {
                '\\'
            };
            push_emitted_char(out, ch, max_chars)
        }
        SyntaxKind::TokenHash | SyntaxKind::TokenAsterisk | SyntaxKind::TokenAtSign => {
            push_emitted_char(out, '\\', max_chars)
        }
        SyntaxKind::TokenLBracket | SyntaxKind::TokenRBracket => {
            push_emitted_char(out, '[', max_chars)
        }
        SyntaxKind::TokenDollar => push_emitted_char(out, '$', max_chars),
        _ => match el {
            SyntaxElement::Node(_) => push_emitted_char(out, 'a', max_chars),
            SyntaxElement::Token(token) => {
                if let Some(ch) = token.text().chars().next() {
                    push_emitted_char(out, ch, max_chars)
                } else {
                    true
                }
            }
        },
    }
}

fn emit_command_prediction(node: &SyntaxNode, max_chars: usize, out: &mut String) -> bool {
    let Some(cmd) = CmdItem::cast(node.clone()) else {
        return push_emitted_char(out, 'a', max_chars);
    };
    let Some(name_token) = cmd.name_tok() else {
        return push_emitted_char(out, 'a', max_chars);
    };
    let name = name_token.text().trim_start_matches('\\');
    match name {
        "textbf" | "bf" => push_emitted_char(out, '*', max_chars),
        "textit" | "it" | "emph" => push_emitted_char(out, '_', max_chars),
        "texttt" | "tt" => push_emitted_char(out, '`', max_chars),
        "text" | "textrm" | "textup" | "textnormal" => {
            if let Some(text) = required_clause_inner_text(&cmd, 0) {
                for ch in text.chars() {
                    if !push_emitted_char(out, ch, max_chars) {
                        return false;
                    }
                }
            }
            true
        }
        "textsf" | "rm" | "sf" | "mbox" | "makebox" | "hbox" => {
            if let Some(clause) = required_clause(&cmd, 0) {
                for child in clause.children_with_tokens() {
                    if matches!(
                        child.kind(),
                        SyntaxKind::TokenLBrace
                            | SyntaxKind::TokenRBrace
                            | SyntaxKind::TokenLBracket
                            | SyntaxKind::TokenRBracket
                    ) {
                        continue;
                    }
                    if !emit_element_chars(&child, Some(clause.kind()), max_chars, out) {
                        return false;
                    }
                    if out.chars().count() >= max_chars {
                        return false;
                    }
                }
            }
            true
        }
        "textsc" | "sc" | "underline" | "textsuperscript" | "textsubscript" | "url" | "href"
        | "hyperref" | "includegraphics" | "footnote" | "footnotetext" | "footnotemark"
        | "item" | "caption" | "subfloat" => push_emitted_char(out, '#', max_chars),
        "par" | "newline" | "linebreak" | "noindent" | "indent" | "centering" | "hfill"
        | "vfill" | "hspace" | "vspace" | "smallskip" | "medskip" | "bigskip" | "clearpage"
        | "newpage" | "pagebreak" | "maketitle" | "tableofcontents" | "listoffigures"
        | "listoftables" | "bibliography" | "bibliographystyle" | "addbibresource"
        | "printbibliography" | "documentclass" | "usepackage" | "labelsep" => {
            push_emitted_char(out, '\n', max_chars)
        }
        "label" => push_emitted_char(out, '<', max_chars),
        "ref" | "autoref" | "cref" | "Cref" | "eqref" | "pageref" | "nameref" => {
            push_emitted_char(out, '@', max_chars)
        }
        _ if name.contains("cite") => push_emitted_char(out, '@', max_chars),
        _ if name.chars().all(|ch| !ch.is_alphabetic()) => {
            let ch = name.chars().next().unwrap_or('\\');
            match ch {
                // Text accents (`\'e`, `` \`e ``, `\^e`, ...) emit a word character.
                '\'' | '`' | '^' | '"' | '~' | '=' | '.' => push_emitted_char(out, 'a', max_chars),
                '_' | '#' | '*' | '@' => push_emitted_char(out, '\\', max_chars),
                _ => push_emitted_char(out, ch, max_chars),
            }
        }
        _ => push_emitted_char(out, 'a', max_chars),
    }
}

fn required_clause(cmd: &CmdItem, index: usize) -> Option<SyntaxNode> {
    let mut required_count = 0;
    for child in cmd.syntax().children() {
        if child.kind() != SyntaxKind::ClauseArgument {
            continue;
        }
        let is_bracket = child
            .children()
            .any(|nested| nested.kind() == SyntaxKind::ItemBracket)
            || matches!(
                child.first_token().map(|token| token.kind()),
                Some(SyntaxKind::TokenLBracket)
            );
        if is_bracket {
            continue;
        }
        if required_count == index {
            return Some(child);
        }
        required_count += 1;
    }
    None
}

fn required_clause_inner_text(cmd: &CmdItem, index: usize) -> Option<String> {
    let clause = required_clause(cmd, index)?;
    let raw = clause.text().to_string();
    let raw = raw.trim();
    let raw = raw.strip_prefix('{').unwrap_or(raw);
    let raw = raw.strip_suffix('}').unwrap_or(raw);
    Some(raw.to_string())
}
