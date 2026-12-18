//! Environment handling for LaTeX to Typst conversion
//!
//! This module handles LaTeX environments like figure, table, itemize, equation, etc.

use mitex_parser::syntax::{CmdItem, EnvItem, SyntaxElement, SyntaxKind, SyntaxNode};
use rowan::ast::AstNode;
use std::fmt::Write;

use super::context::{
    env_header_args_with_braces, push_escaped_typst_text, strip_math_tag_sentinels, ConversionMode,
    EnvironmentContext, LatexConverter, INNER_BREAK_SENTINEL, NONUMBER_SENTINEL, TAG_END_SENTINEL,
    TAG_START_SENTINEL,
};
use super::counter_sync::{
    emit_typst_counter_update, flush_pending_heading_counter_sync, section_base_level,
    EnumLevelState,
};
use super::markup::convert_dimension;
use super::table::{parse_with_grid_parser, CellAlign, FULL_RULE_MARKER, PARTIAL_RULE_MARKER};
use super::utils::{ends_with_unescaped_backslash, sanitize_label};
use super::{ConversionWarning, WarningKind};
use crate::data::constants::{CodeBlockOptions, TheoremStyle, LANGUAGE_MAP, THEOREM_TYPES};
use crate::features::refs::label_to_typst;

/// Strip internal math sentinels (`NONUMBER_SENTINEL`, `INNER_BREAK_SENTINEL`,
/// and `\tag` markers) after row boundaries and numbering decisions have been resolved.
fn clean_math_sentinels(s: &str) -> String {
    strip_math_tag_sentinels(s)
        .replace(NONUMBER_SENTINEL, "")
        .replace(INNER_BREAK_SENTINEL, " \\ ")
}

/// Split a cleaned Typst math body into row strings at top-level Typst line breaks
/// (`\` followed by whitespace or end-of-string), preserving explicit empty rows
/// (e.g., `a = 1 \\ \\ b = 2` -> `["a = 1", "", "b = 2"]`).
///
/// Ignores breaks inside Typst `"..."` string literals or unescaped `{...}` code
/// braces without tracking raw math `(...)` / `[...]` delimiters so half-open
/// intervals like `[0, 1)` or `(0, 1]` still split.
fn split_math_rows(cleaned: &str) -> Vec<String> {
    let mut rows = Vec::new();
    let bytes = cleaned.as_bytes();
    let mut row_start = 0usize;
    let mut i = 0usize;
    let mut in_string = false;
    let mut brace_depth = 0usize;

    while i < bytes.len() {
        let ch = cleaned[i..].chars().next().expect("valid utf-8 boundary");
        let ch_len = ch.len_utf8();

        if in_string {
            if ch == '\\' {
                i += ch_len;
                if let Some(next) = cleaned[i..].chars().next() {
                    i += next.len_utf8();
                }
                continue;
            }
            if ch == '"' {
                in_string = false;
            }
            i += ch_len;
            continue;
        }

        if ch == '\\' {
            let after = &cleaned[i + ch_len..];
            if brace_depth == 0
                && (after.is_empty() || after.chars().next().is_some_and(char::is_whitespace))
            {
                rows.push(cleaned[row_start..i].trim().to_string());
                i += ch_len;
                row_start = i;
                continue;
            }
            i += ch_len;
            if let Some(next) = cleaned[i..].chars().next() {
                i += next.len_utf8();
            }
            continue;
        }

        match ch {
            '"' => in_string = true,
            '{' => brace_depth += 1,
            '}' => brace_depth = brace_depth.saturating_sub(1),
            _ => {}
        }
        i += ch_len;
    }

    rows.push(cleaned[row_start..].trim().to_string());
    rows
}

/// Extract and strip any `\tag` / `\tag*` sentinel marker from a math row.
fn take_row_tag(row: &str, tags: &[String]) -> (String, Option<String>) {
    let mut body = String::with_capacity(row.len());
    let mut found = None;
    let mut rest = row;
    while let Some(start) = rest.find(TAG_START_SENTINEL) {
        body.push_str(&rest[..start]);
        let after_start = &rest[start + TAG_START_SENTINEL.len()..];
        if let Some(end) = after_start.find(TAG_END_SENTINEL) {
            if let Ok(idx) = after_start[..end].parse::<usize>() {
                if let Some(expr) = tags.get(idx) {
                    found = Some(expr.clone());
                }
            }
            rest = &after_start[end + TAG_END_SENTINEL.len()..];
        } else {
            rest = after_start;
        }
    }
    body.push_str(rest);
    (body, found)
}

/// Find the first inline label marker in math: `#<label>`, or `#label("..")` for
/// a key that `<..>` cannot hold. Returns its byte range and the label name.
fn find_inline_label(s: &str) -> Option<(usize, usize, String)> {
    let literal = s.find("#<").and_then(|start| {
        let rel_end = s[start + 2..].find('>')?;
        let end = start + 2 + rel_end;
        Some((start, end + 1, s[start + 2..end].to_string()))
    });
    let call = s.find("#label(\"").and_then(|start| {
        let open = start + "#label(\"".len();
        let mut label = String::new();
        let mut chars = s[open..].char_indices();
        while let Some((i, c)) = chars.next() {
            match c {
                '\\' => label.extend(chars.next().map(|(_, escaped)| escaped)),
                '"' => {
                    let close = open + i + 1;
                    return s[close..]
                        .starts_with(')')
                        .then(|| (start, close + 1, label));
                }
                _ => label.push(c),
            }
        }
        None
    });
    match (literal, call) {
        (Some(a), Some(b)) => Some(if a.0 < b.0 { a } else { b }),
        (a, b) => a.or(b),
    }
}

/// Split a single inline label marker out of a math row.
///
/// Returns the row text with the marker removed and, if present, the label name.
fn take_row_label(row: &str) -> (String, Option<String>) {
    if let Some((start, end, label)) = find_inline_label(row) {
        let mut body = String::with_capacity(row.len());
        body.push_str(&row[..start]);
        body.push_str(&row[end..]);
        return (body, Some(label));
    }
    (row.to_string(), None)
}

/// Remove every inline label marker from a math body.
fn strip_inline_labels(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some((start, end, _)) = find_inline_label(rest) {
        out.push_str(&rest[..start]);
        rest = &rest[end..];
    }
    out.push_str(rest);
    out
}

/// Emit a single display equation row, applying `\tag`/`\tag*` overrides,
/// `\nonumber`/`\notag` suppression, signed non-positive overrides, and any label.
fn emit_single_math_row(
    conv: &mut LatexConverter,
    output: &mut String,
    body: &str,
    label: Option<&str>,
    is_nonumber: bool,
    custom_tag: Option<&str>,
) {
    let cleaned_body = clean_math_sentinels(body);
    let body = cleaned_body.trim();

    flush_pending_heading_counter_sync(conv, output);
    if let Some(tag_expr) = custom_tag {
        conv.counter_sync.pending_dynamic_equation_expr = None;
        let math_body = if body.is_empty() { "zws" } else { body };
        let _ = write!(
            output,
            "#math.equation(block: true, numbering: (..) => {tag_expr})[\n$ {math_body} $\n]"
        );
        if let Some(lbl) = label {
            let sanitized = sanitize_label(lbl);
            if !sanitized.is_empty() {
                let _ = write!(output, " {}", label_to_typst(&sanitized));
            }
        }
        output.push_str("\n#counter(math.equation).update(n => calc.max(0, n - 1));\n");
        return;
    }

    if is_nonumber {
        conv.counter_sync.pending_dynamic_equation_expr = None;
        if body.is_empty() {
            return;
        }
        output.push_str("#math.equation(block: true, numbering: none)[\n$ ");
        output.push_str(body);
        output.push_str(" $\n]\n");
        return;
    }

    let dyn_info = if let Some(expr) = conv.counter_sync.pending_dynamic_equation_expr.take() {
        Some((expr, 0))
    } else {
        conv.counter_sync
            .active_dynamic_equation_base
            .as_mut()
            .map(|(expr, idx)| {
                *idx += 1;
                (expr.clone(), *idx)
            })
    };
    let mut post_dyn_update: Option<String> = None;
    let math_body = if body.is_empty() { "zws" } else { body };
    if let Some((ref dyn_expr, row_offset)) = dyn_info {
        conv.counter_sync.pending_equation_counter_reset = false;
        conv.counter_sync.signed_equation_counter = None;
        let has_chapters = section_base_level(conv.state.document_class.as_deref()) > 0;
        let sanitized_lbl = label.map(sanitize_label).filter(|s| !s.is_empty());
        let sel = sanitized_lbl
            .as_deref()
            .map(crate::features::refs::typst_label);
        let (closure, update_val) = format_dynamic_elem_numbering_closure(
            dyn_expr,
            row_offset,
            has_chapters,
            conv.counter_sync.in_appendix,
            true,
            sel.as_deref(),
            conv.counter_sync.in_document_mode,
        );
        let _ = write!(
            output,
            "#math.equation(block: true, numbering: (..) => {{ {closure} }})[\n$ "
        );
        output.push_str(math_body);
        output.push_str(" $\n]");
        post_dyn_update = Some(format!(
            "#context {{ {update_val} counter(math.equation).update(calc.max(0, _v)); }}\n"
        ));
    } else if let Some(ref num_str) =
        next_signed_element_override(conv, "math.equation", true, output)
    {
        let bare = num_str
            .strip_prefix('(')
            .and_then(|s| s.strip_suffix(')'))
            .unwrap_or(num_str);
        let _ = write!(
            output,
            "#math.equation(block: true, numbering: (..) => [#(\"{num_str}\")#metadata((tylax-eq-bare: \"{bare}\"))])[\n$ "
        );
        output.push_str(math_body);
        output.push_str(" $\n]");
    } else {
        output.push_str("$ ");
        output.push_str(math_body);
        output.push_str(" $");
    }

    if let Some(lbl) = label {
        let sanitized = sanitize_label(lbl);
        if !sanitized.is_empty() {
            let _ = write!(output, " {}", label_to_typst(&sanitized));
        }
    }
    output.push('\n');
    if let Some(stmt) = post_dyn_update {
        output.push_str(&stmt);
    }
}

/// Emit display math rows with Typst equation numbering synchronized to LaTeX's
/// row-by-row `equation` steps.
///
/// Multi-row alignments in document mode emit one equation per row inside
/// `#_tylax_align[...]` so every numbered row gets its own equation number and
/// optional `<label>`/`\tag` while preserving column alignment on `&`.
/// In standalone `convert_math` fragment mode (`conv.in_math_fragment`), single-label
/// alignments stay one `$ ... $ <label>` block (`matches('$').count() == 2`).
fn emit_numbered_math_rows(
    conv: &mut LatexConverter,
    output: &mut String,
    cleaned: &str,
    is_single_equation: bool,
    wrap_align: bool,
    default_nonumber: bool,
) {
    flush_pending_heading_counter_sync(conv, output);
    if is_single_equation {
        let is_nonumber = default_nonumber || cleaned.contains(NONUMBER_SENTINEL);
        let (without_tag, custom_tag) = take_row_tag(cleaned, &conv.pending_math_tags);
        let label = take_row_label(&without_tag).1;
        let body = strip_inline_labels(&without_tag);
        emit_single_math_row(
            conv,
            output,
            body.trim(),
            label.as_deref(),
            is_nonumber,
            custom_tag.as_deref(),
        );
        return;
    }

    let raw_rows = split_math_rows(cleaned);
    let mut rows: Vec<(String, Option<String>, bool, Option<String>)> =
        Vec::with_capacity(raw_rows.len());
    for raw in raw_rows {
        let (no_tag, custom_tag) = take_row_tag(&raw, &conv.pending_math_tags);
        let (body, label) = take_row_label(&no_tag);
        let is_nonumber = default_nonumber || body.contains(NONUMBER_SENTINEL);
        let cleaned_body = clean_math_sentinels(&body);
        rows.push((
            cleaned_body.trim().to_string(),
            label,
            is_nonumber,
            custom_tag,
        ));
    }

    if rows.is_empty() {
        emit_single_math_row(conv, output, "", None, default_nonumber, None);
        return;
    }

    if rows.len() == 1 {
        let (body, label, is_nonumber, custom_tag) =
            rows.into_iter().next().expect("rows.len() == 1");
        emit_single_math_row(
            conv,
            output,
            &body,
            label.as_deref(),
            is_nonumber,
            custom_tag.as_deref(),
        );
        return;
    }

    let labels_count = rows.iter().filter(|(_, lbl, _, _)| lbl.is_some()).count();
    let has_custom_tags = rows.iter().any(|(_, _, _, tag)| tag.is_some());
    if conv.in_math_fragment && labels_count == 0 && !has_custom_tags {
        let all_nonumber = rows.iter().all(|(_, _, nonum, _)| *nonum);
        let combined = clean_math_sentinels(&strip_inline_labels(cleaned));
        let combined = super::context::strip_trailing_line_breaks(&combined);
        emit_single_math_row(conv, output, combined.trim(), None, all_nonumber, None);
        return;
    }
    if conv.in_math_fragment && labels_count == 1 && !has_custom_tags {
        let (label_idx, label, labelled_is_nonumber) = rows
            .iter()
            .enumerate()
            .find_map(|(i, (_, lbl, nonum, _))| lbl.as_ref().map(|l| (i, l.clone(), *nonum)))
            .expect("labels_count == 1");
        let before_steps = rows[..label_idx]
            .iter()
            .filter(|(_, _, nonum, _)| !*nonum)
            .count();
        let after_steps = rows[(label_idx + 1)..]
            .iter()
            .filter(|(_, _, nonum, _)| !*nonum)
            .count();

        for _ in 0..before_steps {
            if next_signed_element_override(conv, "math.equation", true, output).is_none() {
                output.push_str("#counter(math.equation).step();\n");
            }
        }

        let combined = clean_math_sentinels(&strip_inline_labels(cleaned));
        let combined = super::context::strip_trailing_line_breaks(&combined);
        emit_single_math_row(
            conv,
            output,
            combined.trim(),
            Some(&label),
            labelled_is_nonumber,
            None,
        );

        for _ in 0..after_steps {
            if next_signed_element_override(conv, "math.equation", true, output).is_none() {
                output.push_str("#counter(math.equation).step();\n");
            }
        }
        return;
    }

    if labels_count >= 2 {
        let message = "Multiple labelled rows in a LaTeX alignment are emitted as separate equations because Typst cannot attach independent labels to rows of one aligned math block.";
        conv.state.warnings.push(message.to_string());
        conv.state
            .add_warning(ConversionWarning::new(WarningKind::ParseError, message));
    }

    let use_align_wrapper = wrap_align && !conv.in_math_fragment;
    if use_align_wrapper {
        output.push_str("#_tylax_align[\n");
    }
    for (body, label, is_nonumber, custom_tag) in rows {
        emit_single_math_row(
            conv,
            output,
            &body,
            label.as_deref(),
            is_nonumber,
            custom_tag.as_deref(),
        );
    }
    if use_align_wrapper {
        output.push_str("]\n");
    }
}

/// Convert a LaTeX environment
pub fn convert_environment(conv: &mut LatexConverter, elem: SyntaxElement, output: &mut String) {
    let node = match &elem {
        SyntaxElement::Node(n) => n.clone(),
        _ => return,
    };

    let env = match EnvItem::cast(node.clone()) {
        Some(e) => e,
        None => return,
    };

    let env_name = env.name_tok().map(|t| t.text().to_string());
    let env_str = env_name.as_deref().unwrap_or("");
    if !matches!(
        env_str,
        "document" | "itemize" | "enumerate" | "description"
    ) {
        conv.counter_sync.after_top_level_list = false;
    }

    match env_str {
        // Document environment - marks end of preamble
        "document" => {
            conv.state.in_preamble = false;
            let preamble_updates = std::mem::take(&mut conv.counter_sync.preamble_counter_updates);
            for (name, op) in preamble_updates {
                emit_typst_counter_update(conv, &name, op, output);
            }
            if let Some(expr) = conv.counter_sync.preamble_page_numbering.take() {
                let _ = writeln!(
                    output,
                    "#state(\"_tylax_pfmt\", none).update({expr});#metadata(none)<_tylax_pm>"
                );
            }
            conv.visit_env_content(&node, output);
        }

        // Figure environment
        "figure" | "figure*" => {
            convert_figure(conv, &node, output);
        }

        // Table environment
        "table" | "table*" => {
            convert_table(conv, &node, output);
        }

        // Tabular environment
        "tabular" | "tabular*" | "tabularx" | "longtable" | "longtabu" => {
            convert_tabular(conv, &node, output);
        }

        // Array environment (math-mode matrix with column alignment spec)
        "array" => {
            convert_array(conv, &node, output);
        }

        // Lists rely on each `\item` starting its own line, so no leading
        // `\n`: a nested list must stay flush under its parent (issue #43).
        "itemize" => {
            convert_list(conv, &node, EnvironmentContext::Itemize, output);
        }
        "enumerate" => {
            convert_list(conv, &node, EnvironmentContext::Enumerate, output);
        }
        "description" => {
            convert_list(conv, &node, EnvironmentContext::Description, output);
        }

        // Math environments
        "equation" | "equation*" => {
            convert_equation(conv, &node, env_str, output);
        }
        "align" | "align*" | "aligned" | "alignedat" | "alignat" | "alignat*" | "flalign"
        | "flalign*" | "eqnarray" | "eqnarray*" => {
            convert_align(conv, &node, env_str, output);
        }
        "gather" | "gather*" | "multline" | "multline*" => {
            convert_gather(conv, &node, env_str, output);
        }
        "split" => {
            // split is usually inside equation, just process content
            let inside_align = conv.state.is_inside(&EnvironmentContext::Align);
            conv.state.push_env(EnvironmentContext::Align);
            let mut content = String::new();
            conv.visit_env_content(&node, &mut content);
            conv.state.pop_env();
            let content = strip_math_tag_sentinels(&content).replace(NONUMBER_SENTINEL, "");
            if inside_align {
                output.push_str(
                    &content
                        .replace(" \\ ", INNER_BREAK_SENTINEL)
                        .replace('\n', INNER_BREAK_SENTINEL),
                );
            } else {
                output.push_str(&content);
            }
        }

        // Matrix environments
        "matrix" | "pmatrix" | "bmatrix" | "Bmatrix" | "vmatrix" | "Vmatrix" | "smallmatrix" => {
            convert_matrix(conv, &node, env_str, output);
        }

        // Cases
        "cases" | "dcases" | "rcases" => {
            convert_cases(conv, &node, output);
        }

        // Code/verbatim environments
        "verbatim" | "verbatim*" | "Verbatim" | "Verbatim*" => {
            convert_verbatim(conv, &node, output);
        }
        "lstlisting" => {
            convert_lstlisting(conv, &node, output);
        }
        "minted" => {
            convert_minted(conv, &node, output);
        }

        // TikZ
        "tikzpicture" => {
            convert_tikz(conv, &node, output);
        }

        // Theorem-like environments
        "theorem" | "lemma" | "proposition" | "corollary" | "definition" | "example" | "remark"
        | "proof" | "conjecture" | "claim" | "fact" | "observation" | "property" | "question"
        | "problem" | "solution" | "answer" | "exercise" | "assumption" | "hypothesis"
        | "notation" | "conclusion" => {
            convert_theorem(conv, &node, env_str, output);
        }

        // Quote environments
        "quote" | "quotation" => {
            output.push_str("\n#quote(block: true)[\n");
            conv.visit_env_content(&node, output);
            output.push_str("\n]\n");
        }
        "verse" => {
            output.push_str("#block(inset: (left: 2em))[\n");
            conv.visit_env_content(&node, output);
            output.push_str("\n]\n");
        }

        // Abstract
        "abstract" => {
            output.push_str("\n#block(width: 100%, inset: 1em)[\n");
            output.push_str("  #align(center)[#text(weight: \"bold\")[Abstract]]\n  ");
            conv.visit_env_content(&node, output);
            output.push_str("\n]\n");
        }

        // Center, flushleft, flushright
        "center" => {
            output.push_str("#align(center)[\n");
            conv.visit_env_content(&node, output);
            output.push_str("\n]\n");
        }
        "flushleft" | "raggedright" => {
            output.push_str("#align(left)[\n");
            conv.visit_env_content(&node, output);
            output.push_str("\n]\n");
        }
        "flushright" | "raggedleft" => {
            output.push_str("#align(right)[\n");
            conv.visit_env_content(&node, output);
            output.push_str("\n]\n");
        }

        // Multi-column layout: `\begin{multicols}{2}[Header]`. The optional
        // argument is a header spanning all columns, so it precedes them.
        "multicols" | "multicols*" => {
            let columns = conv
                .get_env_required_arg(&node, 0)
                .unwrap_or_else(|| "2".to_string());
            if let Some(header) = conv.get_env_optional_arg(&node) {
                let header = header.trim();
                if !header.is_empty() {
                    let _ = writeln!(output, "\n{}", header);
                }
            }
            let _ = writeln!(output, "#columns({})[", columns.trim());
            conv.visit_env_content(&node, output);
            output.push_str("\n]\n");
        }

        // Minipage
        "minipage" => {
            let width = conv
                .get_env_required_arg(&node, 0)
                .unwrap_or("100%".to_string());
            let _ = writeln!(output, "#block(width: {})[", convert_dimension(&width));
            conv.visit_env_content(&node, output);
            output.push_str("\n]\n");
        }

        // Bibliography
        "thebibliography" => {
            convert_bibliography(conv, &node, output);
        }

        // Appendix
        "appendix" | "appendices" => {
            output.push_str("\n// Appendix\n");
            conv.visit_env_content(&node, output);
        }

        // Frame (beamer)
        "frame" => {
            convert_frame(conv, &node, output);
        }

        // Columns (beamer)
        "columns" => {
            output.push_str("#grid(columns: 2)[\n");
            conv.visit_env_content(&node, output);
            output.push_str("\n]\n");
        }
        "column" => {
            // Individual column in columns environment
            conv.visit_env_content(&node, output);
        }

        // Subfigure
        "subfigure" => {
            convert_subfigure(conv, &node, output);
        }

        // Algorithm
        "algorithm" | "algorithmic" | "algorithm2e" => {
            convert_algorithm(conv, &node, output);
        }

        // Unknown environments - pass through content
        _ => {
            // Check if it's a theorem-like environment defined by user
            if conv.state.counters.contains_key(env_str)
                || conv.counter_sync.custom_theorems.contains_key(env_str)
            {
                convert_theorem(conv, &node, env_str, output);
            } else {
                // Just process content
                let _ = writeln!(output, "/* Begin {} */", env_str);
                conv.visit_env_content(&node, output);
                let _ = write!(output, "\n/* End {} */\n", env_str);
            }
        }
    }
}

// =============================================================================
// Environment conversion functions
// =============================================================================

fn format_dynamic_elem_numbering_closure(
    expr: &str,
    row_offset: i32,
    has_chapters: bool,
    in_appendix: bool,
    is_equation: bool,
    label_selector: Option<&str>,
    in_document_mode: bool,
) -> (String, String) {
    let loc_bind = if let Some(sel) = label_selector {
        format!(
            "let _m = query({sel}); let _loc = if _m.len() > 0 {{ _m.first().location() }} else {{ here() }}; "
        )
    } else {
        "let _loc = here(); ".to_string()
    };
    let localized_expr = expr
        .replace("counter(page).get()", "counter(page).at(_loc)")
        .replace(", 0).get()", ", 0).at(_loc)")
        .replace(", false).get()", ", false).at(_loc)");
    let p_at_loc = super::counter_sync::typst_page_expr_at_loc(in_document_mode);
    let p_here = super::counter_sync::typst_page_expr_here(in_document_mode);
    let page_expr = format!("let p = {p_at_loc};");
    let offset_suffix = if row_offset != 0 {
        format!(" + ({row_offset})")
    } else {
        String::new()
    };
    let appendix_cond = if in_appendix { "true" } else { "false" };
    if has_chapters {
        let calc_bare = format!(
            "{loc_bind}{page_expr} let _a = {localized_expr}; let _ch = _a.at(0); let _v = _a.at(1){offset_suffix}; let _vs = if _v < 0 {{ \"-\" + str(-_v) }} else {{ str(_v) }}; let bare = if _ch > 0 {{ (if {appendix_cond} and _ch >= 1 and _ch <= 26 {{ numbering(\"A\", _ch) }} else {{ str(_ch) }}) + \".\" + _vs }} else {{ _vs }};"
        );
        let closure = if is_equation {
            format!("{calc_bare} [#(\"(\" + bare + \")\")#metadata((tylax-eq-bare: bare))]")
        } else {
            format!("{calc_bare} bare")
        };
        let update_val =
            format!("let p = {p_here}; let _a = {expr}; let _v = _a.at(1){offset_suffix};");
        (closure, update_val)
    } else {
        let calc_bare = format!(
            "{loc_bind}{page_expr} let _v = ({localized_expr}){offset_suffix}; let bare = if _v < 0 {{ \"-\" + str(-_v) }} else {{ str(_v) }};"
        );
        let closure = if is_equation {
            format!("{calc_bare} [#(\"(\" + bare + \")\")#metadata((tylax-eq-bare: bare))]")
        } else {
            format!("{calc_bare} bare")
        };
        let update_val = format!("let p = {p_here}; let _v = ({expr}){offset_suffix};");
        (closure, update_val)
    }
}

fn dynamic_figure_numbering_and_sync(
    conv: &LatexConverter,
    dyn_expr: &str,
    label_text: &str,
    figure_kind: &str,
) -> (String, String) {
    let has_chapters = section_base_level(conv.state.document_class.as_deref()) > 0;
    let sel = (!label_text.is_empty())
        .then(|| sanitize_label(label_text))
        .filter(|s| !s.is_empty())
        .as_deref()
        .map(crate::features::refs::typst_label);
    let (closure, update_val) = format_dynamic_elem_numbering_closure(
        dyn_expr,
        0,
        has_chapters,
        conv.counter_sync.in_appendix,
        false,
        sel.as_deref(),
        conv.counter_sync.in_document_mode,
    );
    let post = format!(
        "#context {{ {update_val} counter(figure.where(kind: {figure_kind})).update(calc.max(0, _v)); }}\n"
    );
    (closure, post)
}

fn next_signed_element_override(
    conv: &mut LatexConverter,
    counter_expr: &str,
    is_equation: bool,
    output: &mut String,
) -> Option<String> {
    let (pending, signed) = match counter_expr {
        "math.equation" => (
            &mut conv.counter_sync.pending_equation_counter_reset,
            &mut conv.counter_sync.signed_equation_counter,
        ),
        "figure.where(kind: image)" => (
            &mut conv.counter_sync.pending_figure_counter_reset,
            &mut conv.counter_sync.signed_figure_counter,
        ),
        "figure.where(kind: table)" => (
            &mut conv.counter_sync.pending_table_counter_reset,
            &mut conv.counter_sync.signed_table_counter,
        ),
        _ => return None,
    };

    if *pending {
        if !output.is_empty() && !output.ends_with('\n') {
            output.push('\n');
        }
        let _ = writeln!(output, "#counter({counter_expr}).update(0);");
        *pending = false;
    }

    let cur = (*signed)?;
    let next = cur.saturating_add(1);
    if next <= 0 {
        let has_chapters = section_base_level(conv.state.document_class.as_deref()) > 0;
        let base_num = if has_chapters && conv.counter_sync.signed_heading_counters[0] > 0 {
            let ch_str = if conv.counter_sync.in_appendix
                && (1..=26).contains(&conv.counter_sync.signed_heading_counters[0])
            {
                ((b'A' + (conv.counter_sync.signed_heading_counters[0] - 1) as u8) as char)
                    .to_string()
            } else {
                conv.counter_sync.signed_heading_counters[0].to_string()
            };
            format!("{ch_str}.{}", next)
        } else {
            next.to_string()
        };
        let label = if is_equation {
            format!("({base_num})")
        } else {
            base_num
        };
        *signed = Some(next);
        *pending = true;
        Some(label)
    } else {
        *signed = None;
        None
    }
}

/// Convert a figure environment
/// Number of list environments already open around this point.
fn open_list_depth(conv: &LatexConverter) -> usize {
    conv.state
        .env_stack
        .iter()
        .filter(|env| {
            matches!(
                env,
                EnvironmentContext::Itemize
                    | EnvironmentContext::Enumerate
                    | EnvironmentContext::Description
            )
        })
        .count()
}

/// Render a list item with a custom Typst `#list(marker: [...])[...]` block,
/// converting `body_elements` with `indent` reset so nested lists indent cleanly.
fn starts_with_typst_list_marker(s: &str) -> bool {
    if s.starts_with("+ ") || s.starts_with("- ") || s.starts_with("/ ") {
        return true;
    }
    let digits = s.bytes().take_while(|b| b.is_ascii_digit()).count();
    digits > 0 && s[digits..].starts_with(". ")
}

fn emit_custom_marker_enum_item(
    conv: &mut LatexConverter,
    marker: &str,
    body_elements: &[SyntaxElement],
    output: &mut String,
) {
    let saved_indent = std::mem::replace(&mut conv.state.indent, 0);
    let before_enums = conv.counter_sync.enum_env_counter;
    conv.counter_sync.custom_enum_wrapper_depth += 1;
    let wrapper_depth = conv.counter_sync.custom_enum_wrapper_depth;
    conv.state.suppress_next_space = true;
    let mut body_str = String::new();
    conv.visit_elements(body_elements, &mut body_str);
    conv.counter_sync.custom_enum_wrapper_depth -= 1;
    conv.state.indent = saved_indent;
    let safe_marker = super::context::escape_unmatched_content_brackets(marker);

    // Preserve first-line indentation when the custom item holds an immediate nested
    // list (only strip trailing whitespace and leading blank lines).
    let mut trimmed = body_str.trim_end();
    while let Some(nl) = trimmed.find('\n') {
        if trimmed[..nl].trim().is_empty() {
            trimmed = &trimmed[nl + 1..];
        } else {
            break;
        }
    }
    let starts_with_list = starts_with_typst_list_marker(trimmed.trim_start());
    let body_slice = if starts_with_list {
        trimmed
    } else {
        trimmed.trim_start()
    };
    let safe_body = super::context::escape_unmatched_content_brackets(body_slice);
    if conv.counter_sync.enum_env_counter > before_enums {
        let enum_rule = super::counter_sync::format_latex_enum_numbering(wrapper_depth);
        let sep = if starts_with_list { ";\n" } else { ";" };
        let _ = write!(
            output,
            "#list(marker: [{safe_marker}])[{enum_rule}{sep}{safe_body}]"
        );
    } else if starts_with_list {
        let _ = write!(output, "#list(marker: [{safe_marker}])[\n{safe_body}]");
    } else {
        let _ = write!(output, "#list(marker: [{safe_marker}])[{safe_body}]");
    }
}

fn convert_enumerate_items(
    conv: &mut LatexConverter,
    node: &SyntaxNode,
    output: &mut String,
) -> bool {
    let mut pre_items: Vec<SyntaxElement> = Vec::new();
    let mut items: Vec<(CmdItem, Vec<SyntaxElement>)> = Vec::new();
    for child in node.children_with_tokens() {
        if matches!(child.kind(), SyntaxKind::ItemBegin | SyntaxKind::ItemEnd) {
            continue;
        }
        if let SyntaxElement::Node(ref n) = child {
            if let Some(cmd) = CmdItem::cast(n.clone()) {
                if cmd.name_tok().as_ref().map(|t| t.text()) == Some("\\item") {
                    items.push((cmd, Vec::new()));
                    continue;
                }
            }
        }
        if let Some((_, body)) = items.last_mut() {
            body.push(child);
        } else {
            pre_items.push(child);
        }
    }
    if items.is_empty() {
        return false;
    }

    conv.visit_elements(&pre_items, output);
    for (item_cmd, body_elements) in items {
        output.push('\n');
        for _ in 0..conv.state.indent {
            output.push(' ');
        }
        if let Some(label) = conv.convert_optional_arg(&item_cmd, 0) {
            if let Some(state) = conv.counter_sync.enum_levels.last_mut() {
                state.force_explicit_number = true;
            }
            emit_custom_marker_enum_item(conv, label.trim(), &body_elements, output);
        } else {
            enum EnumItemPlan {
                CustomMarker(String),
                ExplicitNum(i32),
                Plus,
            }
            let plan = if let Some(state) = conv.counter_sync.enum_levels.last_mut() {
                let prev_next = state.typst_next;
                let force_explicit = state.force_explicit_number;
                let (target, had_override) = match state.override_current.take() {
                    Some(cur) => (cur.saturating_add(1), true),
                    None => (prev_next, false),
                };
                state.typst_next = target.saturating_add(1);
                if target < 0 || (target == 0 && state.level > 0) {
                    state.force_explicit_number = true;
                    let marker = match state.level {
                        0 => format!("#(\"{target}.\")"),
                        1 => "()".to_string(),
                        _ => ".".to_string(),
                    };
                    EnumItemPlan::CustomMarker(marker)
                } else if force_explicit || (had_override && target != prev_next) {
                    state.force_explicit_number = false;
                    EnumItemPlan::ExplicitNum(target)
                } else {
                    EnumItemPlan::Plus
                }
            } else {
                EnumItemPlan::Plus
            };
            match plan {
                EnumItemPlan::CustomMarker(marker) => {
                    emit_custom_marker_enum_item(conv, &marker, &body_elements, output);
                }
                EnumItemPlan::ExplicitNum(target) => {
                    let _ = write!(output, "{target}. ");
                    conv.state.suppress_next_space = true;
                    conv.visit_elements(&body_elements, output);
                }
                EnumItemPlan::Plus => {
                    output.push_str("+ ");
                    conv.state.suppress_next_space = true;
                    conv.visit_elements(&body_elements, output);
                }
            }
        }
    }
    true
}

/// Convert a list environment. Typst nests by INDENTATION, already maintained
/// by `push_env`/`pop_env`; what matters here is the paragraph break, since a
/// blank line after a NESTED list would end its parent too (issue #43).
fn convert_list(
    conv: &mut LatexConverter,
    node: &SyntaxNode,
    context: EnvironmentContext,
    output: &mut String,
) {
    let nested = open_list_depth(conv) > 0;
    let is_enum = context == EnvironmentContext::Enumerate;
    let force_restart = if !nested {
        let restart = is_enum && conv.counter_sync.after_top_level_list;
        conv.counter_sync.after_top_level_list = false;
        restart
    } else {
        false
    };
    if is_enum {
        conv.counter_sync.enum_env_counter += 1;
        let level = conv
            .counter_sync
            .enum_levels
            .len()
            .min(usize::from(u8::MAX)) as u8;
        if level > 0 {
            conv.counter_sync.has_nested_enumerate = true;
        }
        conv.counter_sync.enum_levels.push(EnumLevelState {
            level,
            typst_next: 1,
            override_current: None,
            force_explicit_number: !nested && force_restart,
        });
    }
    conv.state.push_env(context);
    if !is_enum || !convert_enumerate_items(conv, node, output) {
        conv.visit_env_content(node, output);
    }
    conv.state.pop_env();
    if is_enum {
        conv.counter_sync.enum_levels.pop();
    }
    if !nested {
        while output.ends_with([' ', '\t']) {
            output.pop();
        }
        conv.prose_url.on_output_truncated(output, output.len());
        if !output.ends_with("\n\n") {
            if output.ends_with('\n') {
                output.push('\n');
            } else {
                output.push_str("\n\n");
            }
        }
        conv.state.suppress_next_space = true;
        conv.counter_sync.after_top_level_list = true;
    }
}

fn convert_figure(conv: &mut LatexConverter, node: &SyntaxNode, output: &mut String) {
    conv.state.push_env(EnvironmentContext::Figure);

    // `\caption`/`\label` become `#figure(..)` arguments; EVERYTHING else is
    // real content. Recognising only `\includegraphics` dropped tikzpictures,
    // tabulars and prose (issue #39).
    let mut caption_cmd: Option<CmdItem> = None;
    let mut label_text = String::new();
    let mut body_elements: Vec<SyntaxElement> = Vec::new();

    for child in node.children_with_tokens() {
        if matches!(child.kind(), SyntaxKind::ItemBegin | SyntaxKind::ItemEnd) {
            continue;
        }
        if let SyntaxElement::Node(n) = &child {
            if let Some(cmd) = CmdItem::cast(n.clone()) {
                match cmd.name_tok().as_ref().map(|t| t.text()) {
                    Some("\\caption") => {
                        caption_cmd = Some(cmd.clone());
                        continue;
                    }
                    Some("\\label") => {
                        if let Some(lbl) = conv.get_required_arg(&cmd, 0) {
                            label_text = lbl;
                        }
                        continue;
                    }
                    _ => {}
                }
            }
        }
        body_elements.push(child);
    }

    let mut body = String::new();
    conv.visit_elements(&body_elements, &mut body);
    let body = body.trim();

    flush_pending_heading_counter_sync(conv, output);
    let dyn_fig_expr = conv.counter_sync.pending_dynamic_figure_expr.take();
    let dyn_fig = dyn_fig_expr
        .as_deref()
        .filter(|_| caption_cmd.is_some())
        .map(|dyn_expr| {
            conv.counter_sync.pending_figure_counter_reset = false;
            conv.counter_sync.signed_figure_counter = None;
            dynamic_figure_numbering_and_sync(conv, dyn_expr, &label_text, "image")
        });
    let signed_override = if dyn_fig.is_none() && caption_cmd.is_some() {
        next_signed_element_override(conv, "figure.where(kind: image)", false, output)
    } else {
        None
    };

    output.push_str("\n#figure(\n");
    if let Some((ref closure, _)) = dyn_fig {
        let _ = writeln!(output, "  numbering: (..) => {{ {closure} }},");
    } else if let Some(ref num_str) = signed_override {
        let _ = writeln!(output, "  numbering: (..) => \"{}\",", num_str);
    }
    if body.is_empty() {
        output.push_str("  [],\n");
    } else {
        let _ = writeln!(output, "  [{}],", body);
    }

    // Convert caption content (may contain math like $\downarrow$)
    if let Some(ref cmd) = caption_cmd {
        if let Some(cap) = conv.get_converted_required_arg(cmd, 0) {
            let _ = writeln!(output, "  caption: [{}],", cap);
        }
    }

    output.push(')');

    if !label_text.is_empty() {
        let _ = write!(output, " {}", label_to_typst(&sanitize_label(&label_text)));
    }

    output.push('\n');
    if let Some((_, post)) = dyn_fig {
        output.push_str(&post);
    }

    conv.state.pop_env();
}

/// Convert a table environment
fn convert_table(conv: &mut LatexConverter, node: &SyntaxNode, output: &mut String) {
    conv.state.push_env(EnvironmentContext::Table);

    let mut caption_cmd: Option<CmdItem> = None;
    let mut label_text = String::new();
    let mut body_elements: Vec<SyntaxElement> = Vec::new();

    // `\caption`/`\label` become `#figure(..)` arguments; EVERYTHING else is
    // real content. Recognising only the `tabular` child dropped the prose,
    // lists and second tables a `table` float is allowed to carry.
    for child in node.children_with_tokens() {
        if matches!(child.kind(), SyntaxKind::ItemBegin | SyntaxKind::ItemEnd) {
            continue;
        }
        if let SyntaxElement::Node(n) = &child {
            if let Some(cmd) = CmdItem::cast(n.clone()) {
                match cmd.name_tok().as_ref().map(|t| t.text()) {
                    Some("\\caption") => {
                        caption_cmd = Some(cmd.clone());
                        continue;
                    }
                    Some("\\label") => {
                        if let Some(lbl) = conv.get_required_arg(&cmd, 0) {
                            label_text = lbl;
                        }
                        continue;
                    }
                    _ => {}
                }
            }
        }
        body_elements.push(child);
    }

    let mut table_content = String::new();
    conv.visit_elements(&body_elements, &mut table_content);
    let table_content = table_content.trim();

    flush_pending_heading_counter_sync(conv, output);
    let dyn_tbl_expr = conv.counter_sync.pending_dynamic_table_expr.take();
    let dyn_tbl = dyn_tbl_expr
        .as_deref()
        .filter(|_| caption_cmd.is_some())
        .map(|dyn_expr| {
            conv.counter_sync.pending_table_counter_reset = false;
            conv.counter_sync.signed_table_counter = None;
            dynamic_figure_numbering_and_sync(conv, dyn_expr, &label_text, "table")
        });
    let signed_override = if dyn_tbl.is_none() && caption_cmd.is_some() {
        next_signed_element_override(conv, "figure.where(kind: table)", false, output)
    } else {
        None
    };

    // Build properly formatted figure
    output.push_str("\n#figure(");
    if let Some((ref closure, _)) = dyn_tbl {
        let _ = write!(output, "\n  numbering: (..) => {{ {closure} }},");
    } else if let Some(ref num_str) = signed_override {
        let _ = write!(output, "\n  numbering: (..) => \"{}\",", num_str);
    }

    // Convert caption content (may contain math)
    if let Some(ref cmd) = caption_cmd {
        if let Some(cap) = conv.get_converted_required_arg(cmd, 0) {
            let _ = writeln!(output, "\n  caption: [{}],", cap);
        }
    }

    output.push_str(")[\n");
    output.push_str(table_content);
    output.push_str("\n] ");

    if !label_text.is_empty() {
        let _ = write!(output, "{}", label_to_typst(&sanitize_label(&label_text)));
    }

    output.push('\n');
    if let Some((_, post)) = dyn_tbl {
        output.push_str(&post);
    }

    conv.state.pop_env();
}

/// Convert a tabular environment using the state-aware grid parser
fn convert_tabular(conv: &mut LatexConverter, node: &SyntaxNode, output: &mut String) {
    conv.state.push_env(EnvironmentContext::Tabular);

    // Save current mode and force Text mode for tabular content
    let prev_mode = conv.state.mode;
    conv.state.mode = ConversionMode::Text;

    // Get column specification from the environment's first required argument
    let col_spec = get_tabular_col_spec(node).unwrap_or_default();
    let spec = parse_column_spec_full(&col_spec);
    let columns = &spec.columns;

    // Convert column specs to CellAlign
    let alignments: Vec<CellAlign> = columns
        .iter()
        .map(|c| match c.as_str() {
            "l" => CellAlign::Left,
            "r" => CellAlign::Right,
            "c" => CellAlign::Center,
            _ => CellAlign::Auto,
        })
        .collect();

    // Collect table content
    let mut content = String::new();
    conv.visit_env_content(node, &mut content);

    // Restore previous mode
    conv.state.mode = prev_mode;

    // `table.vline` has no double-rule stroke, so `||` renders as one line —
    // a reported downgrade, not a silent one (issue #43).
    let doubled = spec.doubled_vlines();
    if !doubled.is_empty() {
        let message = format!(
            "Double vertical rule (`||`) at column boundary {} drawn as a single rule: \
             Typst's `table.vline` has no double-line stroke.",
            doubled
                .iter()
                .map(|at| at.to_string())
                .collect::<Vec<_>>()
                .join(", ")
        );
        conv.state.warnings.push(message.clone());
        conv.state
            .add_warning(ConversionWarning::new(WarningKind::ParseError, message));
    }

    let typst_output = parse_with_grid_parser(&content, alignments, &spec.distinct_vlines());
    output.push_str(&typst_output);

    conv.state.pop_env();
}

/// Convert an equation environment
fn convert_equation(
    conv: &mut LatexConverter,
    node: &SyntaxNode,
    env_name: &str,
    output: &mut String,
) {
    conv.state.push_env(EnvironmentContext::Equation);
    let prev_mode = conv.state.mode;
    conv.state.mode = ConversionMode::Math;

    // Check if this is a starred (unnumbered) equation
    let is_starred = env_name.ends_with('*');

    // Extract label first using AST
    let mut label = String::new();
    for child in node.children_with_tokens() {
        if let SyntaxElement::Node(n) = &child {
            if let Some(cmd) = CmdItem::cast(n.clone()) {
                if let Some(name_tok) = cmd.name_tok() {
                    if name_tok.text() == "\\label" {
                        if let Some(lbl) = conv.get_required_arg(&cmd, 0) {
                            label = lbl;
                        }
                    }
                }
            }
        }
    }

    // Collect math content into a buffer for post-processing
    let mut math_content = String::new();
    conv.visit_env_content(node, &mut math_content);

    // The label is emitted once after the equation as a real Typst label, so
    // strip any inline `#<..>` marker the `\label` handler left in the body
    // (issue #43).
    let cleaned = conv.cleanup_math_spacing(&math_content);
    let has_nonumber = cleaned.contains(NONUMBER_SENTINEL);
    let (without_tag, custom_tag) = take_row_tag(&cleaned, &conv.pending_math_tags);
    // A label nested in `aligned`/`split` arrives as an inline marker but names
    // this enclosing equation, so retain the first before removing markers.
    if label.is_empty() {
        label = take_row_label(&without_tag).1.unwrap_or_default();
    }
    let cleaned_body = clean_math_sentinels(&strip_inline_labels(&without_tag));
    let cleaned = cleaned_body.trim();

    // Inside other math, as KaTeX allows: only the body, since a nested
    // `$ … $` would close the outer equation.
    if nested_in_math(prev_mode, node) {
        output.push_str(cleaned);
        conv.state.mode = prev_mode;
        conv.state.pop_env();
        return;
    }

    if custom_tag.is_some() {
        let lbl = (!label.is_empty()).then_some(label.as_str());
        emit_single_math_row(
            conv,
            output,
            cleaned,
            lbl,
            is_starred || has_nonumber,
            custom_tag.as_deref(),
        );
    } else if is_starred || has_nonumber {
        // For starred equations (equation*) or `\nonumber`/`\notag`, disable numbering.
        flush_pending_heading_counter_sync(conv, output);
        output.push_str("#math.equation(block: true, numbering: none)[\n$ ");
        output.push_str(cleaned);
        output.push_str(" $\n]");
        output.push('\n');
    } else {
        let lbl = (!label.is_empty()).then_some(label.as_str());
        emit_single_math_row(conv, output, cleaned, lbl, false, None);
    }

    conv.state.mode = prev_mode;
    conv.state.pop_env();
}

/// Whether a display environment sits inside other math, as KaTeX allows. It
/// is not when it is the whole input, so that converting a math fragment may
/// still make it an equation of its own.
fn nested_in_math(prev_mode: ConversionMode, node: &SyntaxNode) -> bool {
    // The environment stands alone when everything around it is blank.
    prev_mode == ConversionMode::Math
        && !node.parent().is_none_or(|parent| {
            parent.kind() == SyntaxKind::ScopeRoot
                && parent.children_with_tokens().all(|element| {
                    element.as_node() == Some(node)
                        || matches!(
                            element.kind(),
                            SyntaxKind::TokenWhiteSpace
                                | SyntaxKind::TokenLineBreak
                                | SyntaxKind::TokenComment
                        )
                })
        })
}

/// Convert an align environment
fn convert_align(
    conv: &mut LatexConverter,
    node: &SyntaxNode,
    env_name: &str,
    output: &mut String,
) {
    let inside_align = conv.state.is_inside(&EnvironmentContext::Align);
    conv.state.push_env(EnvironmentContext::Align);
    let prev_mode = conv.state.mode;
    conv.state.mode = ConversionMode::Math;

    // Only add $ for non-aligned (aligned/alignedat are usually inside math mode already)
    let is_inner = matches!(env_name, "aligned" | "alignedat");

    // Check if this is a starred (unnumbered) environment
    let is_starred = env_name.ends_with('*');

    // Collect math content into a buffer for post-processing. Per-row `\label`s
    // are converted inline (to `#<..>`) by the command visitor (issue #43).
    let mut math_content = String::new();
    conv.visit_env_content(node, &mut math_content);

    // Apply math cleanup: keep trailing line breaks when splitting display rows
    // so explicit empty rows (`a = 1 \\ \end{align}`) remain counted.
    if is_inner {
        // Inside an outer equation: emit the body unchanged (labels stay inline,
        // which the enclosing block handles).
        let cleaned = conv.cleanup_math_spacing(&math_content);
        let inner = strip_math_tag_sentinels(&cleaned).replace(NONUMBER_SENTINEL, "");
        if inside_align {
            output.push_str(
                &inner
                    .replace(" \\ ", INNER_BREAK_SENTINEL)
                    .replace('\n', INNER_BREAK_SENTINEL),
            );
        } else {
            output.push_str(&inner);
        }
    } else if nested_in_math(prev_mode, node) {
        // `align` inside other math, as KaTeX allows: a nested `$ … $` would
        // close the outer equation.
        let cleaned = conv.cleanup_math_spacing(&math_content);
        output.push_str(clean_math_sentinels(&strip_inline_labels(&cleaned)).trim());
    } else if is_starred && !math_content.contains(TAG_START_SENTINEL) {
        // For starred environments (align*, eqnarray*, etc.), disable numbering
        let cleaned = conv.cleanup_math_spacing(&math_content);
        flush_pending_heading_counter_sync(conv, output);
        output.push_str("#math.equation(block: true, numbering: none)[\n$ ");
        output.push_str(&clean_math_sentinels(&strip_inline_labels(&cleaned)));
        output.push_str(" $\n]");
        output.push('\n');
    } else {
        let cleaned = conv.cleanup_math_spacing_raw(&math_content);
        emit_numbered_math_rows(conv, output, &cleaned, false, true, is_starred);
    }

    conv.counter_sync.active_dynamic_equation_base = None;
    conv.state.mode = prev_mode;
    conv.state.pop_env();
}

/// Convert a gather or multline environment
fn convert_gather(
    conv: &mut LatexConverter,
    node: &SyntaxNode,
    env_name: &str,
    output: &mut String,
) {
    conv.state.push_env(EnvironmentContext::Equation);
    let prev_mode = conv.state.mode;
    conv.state.mode = ConversionMode::Math;

    let is_starred = env_name.ends_with('*');
    let base_multline = matches!(env_name, "multline" | "multline*");

    let mut content = String::new();
    conv.visit_env_content(node, &mut content);

    conv.state.mode = prev_mode;
    conv.state.pop_env();

    // Inside other math: a nested `$ … $` would close the outer equation.
    if nested_in_math(prev_mode, node) {
        let processed = conv.postprocess_math(content);
        output.push_str(clean_math_sentinels(&strip_inline_labels(&processed)).trim());
        return;
    }

    if is_starred && !content.contains(TAG_START_SENTINEL) {
        let processed = conv.postprocess_math(content);
        flush_pending_heading_counter_sync(conv, output);
        let processed = clean_math_sentinels(&strip_inline_labels(&processed));
        let _ = write!(
            output,
            "#math.equation(block: true, numbering: none)[\n$ {} $\n]\n",
            processed.trim()
        );
    } else if base_multline {
        let processed = conv.postprocess_math(content);
        emit_numbered_math_rows(conv, output, &processed, true, false, is_starred);
    } else {
        let processed = conv.postprocess_math_raw(content);
        emit_numbered_math_rows(conv, output, &processed, false, false, is_starred);
    }
    conv.counter_sync.active_dynamic_equation_base = None;
}

/// Convert a matrix environment
fn convert_matrix(
    conv: &mut LatexConverter,
    node: &SyntaxNode,
    env_name: &str,
    output: &mut String,
) {
    convert_matrix_with_delim(conv, node, env_name, None, output);
}

pub(crate) fn convert_matrix_with_delim(
    conv: &mut LatexConverter,
    node: &SyntaxNode,
    env_name: &str,
    delim_override: Option<&str>,
    output: &mut String,
) {
    conv.state.push_env(EnvironmentContext::Matrix);
    let prev_mode = conv.state.mode;
    conv.state.mode = ConversionMode::Math;

    let mut content = String::new();
    conv.visit_env_content(node, &mut content);

    conv.state.mode = prev_mode;
    conv.state.pop_env();

    // Determine delimiter type
    // For plain "matrix" environment, use delim: #none
    // For others, use the appropriate delimiter string
    let delim = delim_override.or(match env_name {
        "pmatrix" => Some("("),
        "bmatrix" => Some("["),
        "Bmatrix" => Some("{"),
        "vmatrix" => Some("|"),
        "Vmatrix" => Some("‖"), // Use double bar Unicode character for Typst
        "smallmatrix" | "matrix" => None,
        _ => None,
    });

    write_mat(output, &content, delim, Vec::new(), None);
}

/// Convert a \begin{array}{colspec}...\end{array} environment to Typst mat()
///
/// `array` is a math-mode environment that behaves like `matrix` but with an
/// explicit column alignment specification (e.g. `{ccc}`, `{l}`).
/// The delimiter is always `#none` because `array` is typically wrapped by
/// `\left...\right` which handles delimiters separately.
fn convert_array(conv: &mut LatexConverter, node: &SyntaxNode, output: &mut String) {
    convert_array_with_delim(conv, node, None, output);
}

pub(crate) fn convert_array_with_delim(
    conv: &mut LatexConverter,
    node: &SyntaxNode,
    delim_override: Option<&str>,
    output: &mut String,
) {
    conv.state.push_env(EnvironmentContext::Matrix);
    let prev_mode = conv.state.mode;
    conv.state.mode = ConversionMode::Math;

    let mut content = String::new();
    conv.visit_env_content(node, &mut content);

    conv.state.mode = prev_mode;
    conv.state.pop_env();

    // `|` in the column spec becomes an `augment` line, as `\hline` does.
    let spec = get_tabular_col_spec(node).unwrap_or_default();
    let spec = parse_column_spec(&spec);
    // The alignment shared by every column, if it is not centred.
    let align = match spec.columns.split_first() {
        Some((first, rest)) if first != "c" && rest.iter().all(|a| a == first) => {
            Some(if first == "l" { "left" } else { "right" })
        }
        _ => None,
    };
    write_mat(output, &content, delim_override, spec.vlines, align);
}

/// Write a converted matrix body as a `mat` call. `\hline` and the column
/// rules `rule_columns` become `augment` lines. Typst draws only interior
/// lines, so a rule on the outer edge is dropped, and a partial `\cline` has
/// no equivalent.
fn write_mat(
    output: &mut String,
    content: &str,
    delim: Option<&str>,
    rule_columns: Vec<usize>,
    align: Option<&str>,
) {
    // Remove the zws markers of empty cells.
    let content = content.replace("zws ;", ";").replace("zws, ", ", ");
    let (content, rule_rows) = take_rule_markers(content.trim());
    let (rows, columns) = matrix_shape(&content);
    let hlines = interior_lines(rule_rows, rows);
    let vlines = interior_lines(rule_columns, columns);
    let mut options = String::new();
    if !hlines.is_empty() || !vlines.is_empty() {
        let mut parts = Vec::new();
        if !hlines.is_empty() {
            parts.push(format!("hline: {}", typst_index_list(&hlines)));
        }
        if !vlines.is_empty() {
            parts.push(format!("vline: {}", typst_index_list(&vlines)));
        }
        // Code values: in math, `(hline: 1)` and `left` would be math.
        let _ = write!(options, "augment: #({}), ", parts.join(", "));
    }
    if let Some(align) = align {
        let _ = write!(options, "align: #{align}, ");
    }
    let delim = delim.map_or_else(|| "#none".to_string(), |d| format!("\"{d}\""));
    let _ = write!(output, "mat(delim: {delim}, {options}{content}) ");
}

/// Remove the table rule markers that `\hline` and `\cline` leave in a matrix
/// body, returning the body and, for each full rule, the number of rows above it.
fn take_rule_markers(content: &str) -> (String, Vec<usize>) {
    let mut out = String::with_capacity(content.len());
    let mut rule_rows = Vec::new();
    let mut row = 0;
    let mut depth = 0usize;
    let mut in_string = false;
    let mut rest = content;
    while let Some(ch) = rest.chars().next() {
        if let Some(after) = rest.strip_prefix(FULL_RULE_MARKER) {
            rule_rows.push(row);
            rest = after;
            continue;
        }
        if let Some(after) = rest.strip_prefix(PARTIAL_RULE_MARKER) {
            rest = skip_rule_range(after);
            continue;
        }
        out.push(ch);
        rest = &rest[ch.len_utf8()..];
        match ch {
            '\\' => {
                if let Some(next) = rest.chars().next() {
                    out.push(next);
                    rest = &rest[next.len_utf8()..];
                }
            }
            '"' => in_string = !in_string,
            _ if in_string => {}
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth = depth.saturating_sub(1),
            ';' if depth == 0 => row += 1,
            _ => {}
        }
    }
    // A rule after the last `\\` leaves an empty last row.
    let trimmed = out.trim_end();
    // An escaped `\;` is content: `r^(*)= - r\;`.
    if let Some(body) = trimmed
        .strip_suffix(';')
        .filter(|body| !ends_with_unescaped_backslash(body))
    {
        out.truncate(body.trim_end().len());
    }
    (out, rule_rows)
}

fn skip_balanced_delimiter(s: &str, open: char, close: char) -> Option<usize> {
    let mut depth = 0usize;
    for (idx, ch) in s.char_indices() {
        if ch == open {
            depth += 1;
        } else if ch == close {
            depth = depth.saturating_sub(1);
            if depth == 0 {
                return Some(idx + ch.len_utf8());
            }
        }
    }
    None
}

/// Skip the column range that follows a partial rule, as math converts it:
/// `\cline{1-2}` leaves `1 - 2` and `\cmidrule[0.4pt](lr){1-2}` leaves
/// `[0.4 p t](l r)1 - 2`.
fn skip_rule_range(s: &str) -> &str {
    let mut rest = s.trim_start();
    if rest.starts_with('[') {
        if let Some(end) = skip_balanced_delimiter(rest, '[', ']') {
            rest = rest[end..].trim_start();
        }
    }
    if rest.starts_with('(') {
        if let Some(end) = skip_balanced_delimiter(rest, '(', ')') {
            rest = rest[end..].trim_start();
        }
    }
    let digits = |s: &str| s.len() - s.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    let first = digits(rest);
    if first == 0 {
        return s;
    }
    let after_first = rest[first..].trim_start();
    let Some(after_dash) = after_first.strip_prefix('-') else {
        return s;
    };
    let after_dash = after_dash.trim_start();
    let second = digits(after_dash);
    if second == 0 {
        return s;
    }
    after_dash[second..].trim_start()
}

/// The number of rows and the widest row's number of cells in a `mat` body.
fn matrix_shape(content: &str) -> (usize, usize) {
    let mut rows = 0;
    let mut columns = 0;
    let mut cells = 1;
    let mut row_empty = true;
    let mut depth = 0usize;
    let mut in_string = false;
    let mut chars = content.chars();
    while let Some(ch) = chars.next() {
        match ch {
            '\\' => {
                chars.next();
            }
            '"' => in_string = !in_string,
            _ if in_string => {}
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => cells += 1,
            ';' if depth == 0 => {
                rows += 1;
                columns = columns.max(cells);
                cells = 1;
                row_empty = true;
                continue;
            }
            _ => {}
        }
        if !ch.is_whitespace() {
            row_empty = false;
        }
    }
    if !row_empty {
        rows += 1;
        columns = columns.max(cells);
    }
    (rows, columns)
}

/// The lines strictly inside a matrix of `count` rows or columns, sorted and
/// without repeats.
fn interior_lines(mut lines: Vec<usize>, count: usize) -> Vec<usize> {
    lines.retain(|&line| line > 0 && line < count);
    lines.sort_unstable();
    lines.dedup();
    lines
}

/// `1` or `(1, 3)`.
fn typst_index_list(indices: &[usize]) -> String {
    match indices {
        [single] => single.to_string(),
        _ => format!(
            "({})",
            indices
                .iter()
                .map(usize::to_string)
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

/// Convert a cases environment
pub(crate) fn convert_cases(conv: &mut LatexConverter, node: &SyntaxNode, output: &mut String) {
    conv.state.push_env(EnvironmentContext::Cases);
    let prev_mode = conv.state.mode;
    conv.state.mode = ConversionMode::Math;

    let mut content = String::new();
    conv.visit_env_content(node, &mut content);

    conv.state.mode = prev_mode;
    conv.state.pop_env();

    // Typst's `cases` draws no rules, so `\hline` is dropped.
    let (content, _) = take_rule_markers(content.trim());
    let _ = write!(output, "cases({}) ", content.trim());
}

/// Convert a verbatim environment
fn convert_verbatim(conv: &mut LatexConverter, node: &SyntaxNode, output: &mut String) {
    let content = conv.extract_env_raw_content(node);
    output.push_str("```\n");
    output.push_str(content.trim());
    output.push_str("\n```\n");
}

/// Convert an lstlisting environment
fn convert_lstlisting(conv: &mut LatexConverter, node: &SyntaxNode, output: &mut String) {
    // Parse options using CodeBlockOptions
    let options_str = conv.get_env_optional_arg(node).unwrap_or_default();
    let options = CodeBlockOptions::parse(&options_str);

    // Get Typst language identifier
    let lang = options.get_typst_language();

    let content = conv.extract_env_raw_content(node);

    // If there's a caption, wrap in figure
    if let Some(ref caption) = options.caption {
        output.push_str("\n#figure(\n");
        output.push_str("```");
        output.push_str(lang);
        output.push('\n');
        output.push_str(content.trim());
        output.push_str("\n```,\n");
        let _ = writeln!(output, "  caption: [{}]", caption);
        output.push(')');
        if let Some(ref label) = options.label {
            let _ = write!(output, " {}", label_to_typst(&sanitize_label(label)));
        }
        output.push('\n');
    } else {
        output.push_str("\n```");
        output.push_str(lang);
        output.push('\n');
        output.push_str(content.trim());
        output.push_str("\n```\n");
    }
}

/// Convert a minted environment
fn convert_minted(conv: &mut LatexConverter, node: &SyntaxNode, output: &mut String) {
    // Minted: \begin{minted}[options]{language} ... \end{minted}
    let options_str = conv.get_env_optional_arg(node).unwrap_or_default();
    let options = CodeBlockOptions::parse(&options_str);

    // Get language from required argument
    let lang_raw = conv.get_env_required_arg(node, 0).unwrap_or_default();
    let lang = LANGUAGE_MAP
        .get(lang_raw.as_str())
        .copied()
        .unwrap_or_else(|| lang_raw.to_lowercase().leak());

    let content = conv.extract_env_raw_content(node);

    // If there's a caption, wrap in figure
    if let Some(ref caption) = options.caption {
        output.push_str("\n#figure(\n");
        output.push_str("```");
        output.push_str(lang);
        output.push('\n');
        output.push_str(content.trim());
        output.push_str("\n```,\n");
        let _ = writeln!(output, "  caption: [{}]", caption);
        output.push(')');
        if let Some(ref label) = options.label {
            let _ = write!(output, " {}", label_to_typst(&sanitize_label(label)));
        }
        output.push('\n');
    } else {
        output.push_str("\n```");
        output.push_str(lang);
        output.push('\n');
        output.push_str(content.trim());
        output.push_str("\n```\n");
    }
}

/// Convert a tikzpicture environment
fn convert_tikz(conv: &mut LatexConverter, node: &SyntaxNode, output: &mut String) {
    let tikz_source = node.text().to_string();
    if conv.state.is_inside(&EnvironmentContext::TikZ) {
        push_escaped_typst_text(tikz_source.trim(), output);
        return;
    }

    conv.state.push_env(EnvironmentContext::TikZ);

    // Use the TikZ to CeTZ transpiler
    let cetz_code = crate::tikz::convert_tikz_to_cetz(&tikz_source);

    output.push_str("\n// TikZ converted to CeTZ\n");
    output.push_str(&cetz_code);
    output.push('\n');

    conv.state.pop_env();
}

/// Convert a theorem-like environment
fn convert_theorem(
    conv: &mut LatexConverter,
    node: &SyntaxNode,
    env_name: &str,
    output: &mut String,
) {
    let env_ctx = EnvironmentContext::Theorem(env_name.to_string());
    conv.state.push_env(env_ctx);

    let default_style = THEOREM_TYPES
        .get(env_name)
        .map_or(TheoremStyle::Plain, |info| info.style);
    // Get theorem info from custom `\newtheorem` registry, mapping table, or defaults
    let (display_name, style, is_starred) =
        if let Some((title, starred)) = conv.counter_sync.custom_theorems.get(env_name) {
            (title.clone(), default_style, *starred)
        } else if let Some(info) = THEOREM_TYPES.get(env_name) {
            (info.display_name.to_string(), info.style, false)
        } else {
            // Fallback: capitalize first letter
            let name = env_name
                .chars()
                .next()
                .map(|c| c.to_uppercase().to_string())
                .unwrap_or_default()
                + &env_name[1..];
            (name, TheoremStyle::Plain, false)
        };

    // Proof and `\newtheorem*` environments don't get numbered
    let is_proof = env_name == "proof";
    let pending_num = conv.counter_sync.pending_theorem_number.take();
    let counter_str = if is_proof || is_starred {
        String::new()
    } else if let Some(num) = pending_num {
        if num.trim().is_empty() {
            String::new()
        } else {
            format!(" {}", num.trim())
        }
    } else {
        let counter = conv.state.next_counter(env_name);
        format!(" {}", counter)
    };

    // Check for optional argument (theorem name/attribution)
    let custom_name = conv.get_env_optional_arg(node);

    // Standard LaTeX-like theorem format:
    // **Theorem 1.** _Body text in italics._
    // **Definition 1.** Body text in normal font.
    // _Remark 1._ Body text in normal font.
    // _Proof._ Body text. □

    output.push('\n');

    // Format header based on style
    match style {
        TheoremStyle::Plain => {
            // Bold title, will have italic body
            let _ = write!(output, "*{}{}.*", display_name, counter_str);
        }
        TheoremStyle::Definition => {
            // Bold title, normal body
            let _ = write!(output, "*{}{}.*", display_name, counter_str);
        }
        TheoremStyle::Remark => {
            // Italic title, normal body
            let _ = write!(output, "_{}{}._", display_name, counter_str);
        }
    }

    // Add custom name if present
    if let Some(name) = custom_name {
        let _ = write!(output, " _({}.)_", name);
    }
    output.push(' ');

    // Apply body formatting based on style
    let use_italic_body = matches!(style, TheoremStyle::Plain) && !is_proof;

    if use_italic_body {
        let mut body = String::new();
        conv.visit_env_content(node, &mut body);
        super::context::emit_typst_emph(&body, output);
    } else {
        conv.visit_env_content(node, output);
    }

    // Proof gets QED symbol
    if is_proof {
        output.push_str(" #h(1fr) $square.stroked$");
    }

    output.push_str("\n\n");

    conv.state.pop_env();
}

/// Convert a bibliography environment
fn convert_bibliography(conv: &mut LatexConverter, node: &SyntaxNode, output: &mut String) {
    // Record the manual-bibliography event so `resolve_citations` rewrites
    // `\cite{k}` to `@k`, matching the `<key>` anchors emitted below, instead
    // of an uncompilable `#cite(<k>)` with no `#bibliography()`.
    conv.citations.saw_manual_bib = true;
    conv.state.push_env(EnvironmentContext::Bibliography);

    output.push_str("\n= References\n\n");
    // Entries stay `#figure`s so `@key` has something numbered to resolve
    // against, but a figure centres its caption on its own line. Lay each out as
    // a left-aligned hanging-indent row; `it.caption.body` is the bare number,
    // without the caption's own styling.
    output.push_str(
        "#show figure.where(kind: \"bib\"): it => block(width: 100%, above: 0.65em, below: 0.65em)[\n  \
         #grid(columns: (auto, 1fr), column-gutter: 0.65em, align: (right + top, left + top),\n    \
         it.caption.body, it.body)\n]\n",
    );

    // Process bibitem commands using the dedicated function
    convert_thebibliography_content(conv, node, output);

    conv.state.pop_env();
}

/// Special converter for thebibliography environment content
fn convert_thebibliography_content(
    conv: &mut LatexConverter,
    node: &SyntaxNode,
    output: &mut String,
) {
    let mut bib_counter = 1;
    let mut current_label = String::new();
    let mut in_item = false;

    for child in node.children_with_tokens() {
        // Check if current child is a \bibitem command
        let is_bibitem = if let SyntaxElement::Node(n) = &child {
            if let Some(cmd) = CmdItem::cast(n.clone()) {
                if let Some(name) = cmd.name_tok() {
                    name.text() == "\\bibitem"
                } else {
                    false
                }
            } else {
                false
            }
        } else {
            false
        };

        if is_bibitem {
            // Close previous item
            if in_item {
                output.push_str("] ");
                if !current_label.is_empty() {
                    let _ = write!(
                        output,
                        "{}",
                        label_to_typst(&sanitize_label(&current_label))
                    );
                }
                output.push('\n');
            }

            // Start new item
            if let SyntaxElement::Node(n) = &child {
                if let Some(cmd) = CmdItem::cast(n.clone()) {
                    // Get label from arg - use get_required_arg for simple labels
                    if let Some(arg) = conv.get_required_arg(&cmd, 0) {
                        current_label = arg;
                    } else {
                        current_label = String::new();
                    }

                    let _ = write!(
                        output,
                        "#figure(kind: \"bib\", supplement: none, caption: [{}])[",
                        bib_counter
                    );
                    bib_counter += 1;
                    in_item = true;
                }
            }
        } else {
            // If in item, output content
            if in_item {
                // Skip begin/end tokens
                match child.kind() {
                    SyntaxKind::ItemBegin | SyntaxKind::ItemEnd => continue,
                    _ => conv.visit_element(child, output),
                }
            }
        }
    }

    // Close last item
    if in_item {
        output.push_str("] ");
        if !current_label.is_empty() {
            let _ = write!(
                output,
                "{}",
                label_to_typst(&sanitize_label(&current_label))
            );
        }
        output.push('\n');
    }
}

/// Convert a beamer frame
fn convert_frame(conv: &mut LatexConverter, node: &SyntaxNode, output: &mut String) {
    let title = conv
        .get_env_optional_arg(node)
        .or_else(|| conv.get_env_required_arg(node, 0));

    output.push_str("#slide[\n");

    if let Some(t) = title {
        let _ = write!(output, "  == {}\n\n", t);
    }

    conv.visit_env_content(node, output);

    output.push_str("\n]\n");
}

/// Convert a subfigure
fn convert_subfigure(conv: &mut LatexConverter, node: &SyntaxNode, output: &mut String) {
    let width = conv
        .get_env_optional_arg(node)
        .unwrap_or("0.5\\linewidth".to_string());
    let width_typst = convert_dimension(&width);

    let _ = writeln!(output, "#box(width: {})[", width_typst);
    conv.visit_env_content(node, output);
    output.push_str("\n]\n");
}

/// Convert an algorithm environment
fn convert_algorithm(conv: &mut LatexConverter, node: &SyntaxNode, output: &mut String) {
    output.push_str("#block(width: 100%, stroke: 1pt, inset: 10pt)[\n");
    output.push_str("  #text(weight: \"bold\")[Algorithm]\n\n");

    // Process as code-like content
    let content = conv.extract_env_raw_content(node);
    output.push_str("```\n");
    output.push_str(&content);
    output.push_str("\n```\n");

    output.push_str("]\n");
}

// =============================================================================
// Helper functions
// =============================================================================

/// Get the column specification from a tabular or array environment.
/// The col spec is in the last required curly arg: `\begin{tabular}{lccc}`.
fn get_tabular_col_spec(node: &SyntaxNode) -> Option<String> {
    // The column spec is the LAST required slot for every shape in the family:
    // `tabular[pos]{cols}` as well as `tabular*{width}[pos]{cols}`.
    env_header_args_with_braces(node)
        .into_iter()
        .rfind(|arg| !arg.optional)
        .map(|arg| arg.content)
}

/// Skip over a braced group {...} if present (allowing TeX spaces before `{`).
/// Handles nested braces correctly.
fn skip_braced_group(chars: &mut std::iter::Peekable<std::str::Chars>) {
    while chars.peek().is_some_and(|c| c.is_whitespace()) {
        chars.next();
    }
    if chars.peek() == Some(&'{') {
        let mut depth = 0;
        for ch in chars.by_ref() {
            match ch {
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
                _ => {}
            }
        }
    }
}

/// Extract content from a braced group {...} if present (allowing TeX spaces
/// before `{`). Returns the content without the braces.
fn extract_braced_group(chars: &mut std::iter::Peekable<std::str::Chars>) -> Option<String> {
    while chars.peek().is_some_and(|c| c.is_whitespace()) {
        chars.next();
    }
    if chars.peek() != Some(&'{') {
        return None;
    }
    chars.next(); // consume '{'

    let mut content = String::new();
    let mut depth = 1;
    for ch in chars.by_ref() {
        match ch {
            '{' => {
                depth += 1;
                content.push(ch);
            }
            '}' => {
                depth -= 1;
                if depth == 0 {
                    break;
                }
                content.push(ch);
            }
            _ => content.push(ch),
        }
    }
    Some(content)
}

/// A parsed `\begin{tabular}{...}` column specification.
struct ColumnSpec {
    /// One alignment letter per column.
    columns: Vec<String>,
    /// One entry per `|`, sorted: `0` is left of the first column. Repeats are
    /// KEPT, since `||` is a legal double rule; the renderer decides what it
    /// can draw.
    vlines: Vec<usize>,
}

impl ColumnSpec {
    /// The distinct boundaries carrying at least one rule.
    fn distinct_vlines(&self) -> Vec<usize> {
        let mut distinct = self.vlines.clone();
        distinct.dedup();
        distinct
    }

    /// Boundaries the source drew more than once (`||`, `|||`, …).
    fn doubled_vlines(&self) -> Vec<usize> {
        let mut doubled = Vec::new();
        for at in self.distinct_vlines() {
            if self.vlines.iter().filter(|other| **other == at).count() > 1
                && !doubled.contains(&at)
            {
                doubled.push(at);
            }
        }
        doubled
    }
}

/// Parse a column specification, keeping the vertical rules. A specification
/// without columns gets one left-aligned column.
fn parse_column_spec_full(spec: &str) -> ColumnSpec {
    let mut parsed = parse_column_spec(spec);
    if parsed.columns.is_empty() {
        parsed.columns.push("l".to_string());
    }
    parsed
}

const MAX_COL_SPEC_ITEMS: usize = 512;
const MAX_COL_SPEC_DEPTH: usize = 8;

/// Parse a column specification, keeping the vertical rules.
///
/// The `|` separators are real table borders, not decoration, so they have to
/// survive as structured information: once a table switches Typst's default
/// grid off, nothing else would draw them (issue #43).
fn parse_column_spec(spec: &str) -> ColumnSpec {
    let mut budget = MAX_COL_SPEC_ITEMS;
    parse_column_spec_bounded(spec, 0, &mut budget)
}

fn parse_column_spec_bounded(spec: &str, depth: usize, budget: &mut usize) -> ColumnSpec {
    let mut columns = Vec::new();
    let mut vlines = Vec::new();
    let mut chars = spec.chars().peekable();

    while let Some(c) = chars.next() {
        if *budget == 0 {
            break;
        }
        match c {
            'l' | 'c' | 'r' => {
                *budget -= 1;
                columns.push(c.to_string());
            }
            'p' | 'm' | 'b' | 'X' => {
                skip_braced_group(&mut chars); // Skip width specification
                *budget -= 1;
                columns.push("l".to_string()); // Default to left
            }
            '*' => {
                // Repeat specification *{n}{spec}
                if let Some(count_str) = extract_braced_group(&mut chars) {
                    let count: usize = count_str.trim().parse().unwrap_or(1);
                    if let Some(spec_str) = extract_braced_group(&mut chars) {
                        if count > 0 && depth < MAX_COL_SPEC_DEPTH {
                            let inner = parse_column_spec_bounded(&spec_str, depth + 1, budget);
                            if inner.columns.is_empty() && inner.vlines.is_empty() {
                                continue;
                            }
                            let item_cost = (inner.columns.len() + inner.vlines.len()).max(1);
                            let mut remaining = count;
                            while remaining > 0 {
                                if remaining < count {
                                    if *budget < item_cost {
                                        break;
                                    }
                                    *budget -= item_cost;
                                }
                                let base = columns.len();
                                vlines.extend(inner.vlines.iter().map(|at| base + at));
                                columns.extend(inner.columns.iter().cloned());
                                remaining -= 1;
                            }
                        }
                    }
                }
            }
            // A vertical rule sits at the boundary before the next column.
            '|' => {
                *budget -= 1;
                vlines.push(columns.len());
            }
            '@' | '!' => skip_braced_group(&mut chars), // Skip @{} and !{} expressions
            '>' | '<' => skip_braced_group(&mut chars), // Skip column modifiers
            _ => {}
        }
    }

    // Sorted but NOT deduplicated: `||` must stay visible as two rules.
    vlines.retain(|at| *at <= columns.len());
    vlines.sort_unstable();

    ColumnSpec { columns, vlines }
}
