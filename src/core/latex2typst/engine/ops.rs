//! Typed converter-facing side-table emitted by the macro expansion engine.
//!
//! Instead of serializing and re-parsing 17 ad-hoc `\tylax*` TeX pseudo-commands,
//! the engine records typed [`ConverterOp`] values in a per-run [`ConverterOpTable`]
//! and emits only collision-free `\tylaxop{<nonce>:<id>}` handles in the expanded
//! LaTeX stream.

use super::db::LeveledTokens;
use super::input::Place;
pub(crate) use super::page_runtime::PageExpr;
use super::token::TexToken;
use super::EngineWarning;

/// Handle referencing a [`ConverterOp`] inside [`ConverterOpTable`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct OpId(pub(crate) usize);

/// Handle referencing a detokenized LaTeX fragment stored in [`ConverterOpTable`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FragmentId(pub(crate) usize);

/// Unified numbering format shared across page, footnote, and reference formatting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum NumberingStyle {
    #[default]
    Auto,
    Arabic,
    RomanLower,
    RomanUpper,
    AlphLower,
    AlphUpper,
    FnSymbol,
}

impl NumberingStyle {
    pub(crate) fn from_latex_cmd(cmd: &str) -> Option<Self> {
        match cmd {
            "arabic" => Some(Self::Arabic),
            "roman" => Some(Self::RomanLower),
            "Roman" => Some(Self::RomanUpper),
            "alph" => Some(Self::AlphLower),
            "Alph" => Some(Self::AlphUpper),
            "fnsymbol" | "@fnsymbol" => Some(Self::FnSymbol),
            _ => None,
        }
    }

    pub(crate) fn from_typst_str(s: &str) -> Option<Self> {
        match s {
            "auto" => Some(Self::Auto),
            "1" => Some(Self::Arabic),
            "i" => Some(Self::RomanLower),
            "I" => Some(Self::RomanUpper),
            "a" => Some(Self::AlphLower),
            "A" => Some(Self::AlphUpper),
            "*" => Some(Self::FnSymbol),
            _ => None,
        }
    }

    pub(crate) fn to_typst_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Arabic => "1",
            Self::RomanLower => "i",
            Self::RomanUpper => "I",
            Self::AlphLower => "a",
            Self::AlphUpper => "A",
            Self::FnSymbol => "*",
        }
    }

    pub(crate) fn to_fmt_expr(self) -> &'static str {
        match self {
            Self::Auto => "none",
            Self::Arabic => "\"1\"",
            Self::RomanLower => "\"i\"",
            Self::RomanUpper => "\"I\"",
            Self::AlphLower => "\"a\"",
            Self::AlphUpper => "\"A\"",
            Self::FnSymbol => "\"*\"",
        }
    }
}

/// Kind of explicit integer mutation applied to a synced LaTeX counter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CounterOpKind {
    Set(i32),
    Step(i32),
    Add(i32),
}

/// Counter targeted by [`ConverterOp::CounterFormatSync`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CounterFormatTarget {
    Footnote,
}

/// Element kind targeted by [`ConverterOp::NextElementDisplay`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DisplayTarget {
    Heading,
    Part,
    Equation,
    EquationBase,
    Figure,
    Table,
    Footnote,
    Theorem,
}

/// Display specification attached to [`ConverterOp::NextElementDisplay`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum DisplaySpec {
    Dynamic(PageExpr),
    DynamicArray(Vec<PageExpr>),
    Explicit(FragmentId),
}

/// Comparison operator inside a layout-time page conditional.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PageCmpOp {
    Lt,
    Eq,
    Gt,
}

/// Typed layout-time page boolean condition evaluated inside Typst `context`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PageCond {
    Compare {
        lhs: PageExpr,
        op: PageCmpOp,
        rhs: PageExpr,
    },
    Saved(usize),
    Bool(bool),
    Not(Box<PageCond>),
    And(Box<PageCond>, Box<PageCond>),
    Or(Box<PageCond>, Box<PageCond>),
    IfThenElse {
        cond_id: usize,
        then_cond: Box<PageCond>,
        else_cond: Box<PageCond>,
    },
}

impl PageCond {
    pub(crate) fn is_static_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(b) => Some(*b),
            _ => None,
        }
    }

    pub(crate) fn uses_page_var(&self) -> bool {
        match self {
            Self::Compare { lhs, rhs, .. } => lhs.uses_page_var() || rhs.uses_page_var(),
            Self::Saved(_) | Self::Bool(_) => false,
            Self::Not(c) => c.uses_page_var(),
            Self::And(a, b) | Self::Or(a, b) => a.uses_page_var() || b.uses_page_var(),
            Self::IfThenElse {
                then_cond,
                else_cond,
                ..
            } => then_cond.uses_page_var() || else_cond.uses_page_var(),
        }
    }

    pub(crate) fn to_typst_at(&self, state_loc: &str) -> String {
        match self {
            Self::Compare { lhs, op, rhs } => {
                let op_str = match op {
                    PageCmpOp::Lt => "<",
                    PageCmpOp::Eq => "==",
                    PageCmpOp::Gt => ">",
                };
                format!(
                    "{} {op_str} {}",
                    lhs.to_typst_at(state_loc),
                    rhs.to_typst_at(state_loc)
                )
            }
            Self::Saved(cond_id) => format!("state(\"_tylax_pc_{cond_id}\", false).{state_loc}"),
            Self::Bool(b) => {
                if *b {
                    "true".to_string()
                } else {
                    "false".to_string()
                }
            }
            Self::Not(inner) => format!("(not {})", inner.to_typst_at(state_loc)),
            Self::And(a, b) => format!(
                "({} and {})",
                a.to_typst_at(state_loc),
                b.to_typst_at(state_loc)
            ),
            Self::Or(a, b) => format!(
                "({} or {})",
                a.to_typst_at(state_loc),
                b.to_typst_at(state_loc)
            ),
            Self::IfThenElse {
                cond_id,
                then_cond,
                else_cond,
            } => format!(
                "(if state(\"_tylax_pc_{cond_id}\", false).{state_loc} {{ {} }} else {{ {} }})",
                then_cond.to_typst_at(state_loc),
                else_cond.to_typst_at(state_loc)
            ),
        }
    }
}

/// Target payload carried by [`ConverterOp::RefAnchor`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ResolvedRefTarget {
    Fragment(FragmentId),
    Page(NumberingStyle),
}

/// Typed synchronization instruction emitted by the macro engine and consumed
/// by the AST converter via [`ConverterOpTable`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ConverterOp {
    CounterUpdate {
        counter: String,
        kind: CounterOpKind,
    },
    SyncCounterExpr {
        counter: String,
        reset_children: bool,
        expr: PageExpr,
    },
    PageDisplay {
        style: NumberingStyle,
    },
    PageFormatSync {
        style: NumberingStyle,
    },
    PageFormatBody {
        body: FragmentId,
    },
    PageFormatArg {
        style: NumberingStyle,
    },
    CounterFormatSync {
        target: CounterFormatTarget,
        style: NumberingStyle,
    },
    CounterFormatBody {
        target: CounterFormatTarget,
        body: FragmentId,
    },
    ExprDisplay {
        style: NumberingStyle,
        expr: PageExpr,
    },
    PageSet {
        cond_id: usize,
        cond: PageCond,
    },
    PageSnapshot {
        id: usize,
        expr: PageExpr,
    },
    PageBranch {
        cond: PageCond,
        then_frag: FragmentId,
        else_frag: FragmentId,
    },
    RefAnchor {
        key: String,
        target: ResolvedRefTarget,
    },
    TheoremDef {
        env_name: String,
        title: FragmentId,
        starred: bool,
    },
    NextElementDisplay {
        target: DisplayTarget,
        display: DisplaySpec,
    },
}

impl ConverterOp {
    fn remap_fragments(&mut self, frag_offset: usize) {
        match self {
            Self::PageFormatBody { body } | Self::CounterFormatBody { body, .. } => {
                body.0 += frag_offset
            }
            Self::PageBranch {
                then_frag,
                else_frag,
                ..
            } => {
                then_frag.0 += frag_offset;
                else_frag.0 += frag_offset;
            }
            Self::RefAnchor {
                target: ResolvedRefTarget::Fragment(frag),
                ..
            } => frag.0 += frag_offset,
            Self::TheoremDef { title, .. } => title.0 += frag_offset,
            Self::NextElementDisplay {
                display: DisplaySpec::Explicit(frag),
                ..
            } => frag.0 += frag_offset,
            Self::CounterUpdate { .. }
            | Self::SyncCounterExpr { .. }
            | Self::PageDisplay { .. }
            | Self::PageFormatSync { .. }
            | Self::PageFormatArg { .. }
            | Self::CounterFormatSync { .. }
            | Self::ExprDisplay { .. }
            | Self::PageSet { .. }
            | Self::PageSnapshot { .. }
            | Self::RefAnchor {
                target: ResolvedRefTarget::Page(_),
                ..
            }
            | Self::NextElementDisplay {
                display: DisplaySpec::Dynamic(_) | DisplaySpec::DynamicArray(_),
                ..
            } => {}
        }
    }
}

/// Side-table storing typed [`ConverterOp`]s and LaTeX fragments for one expansion run.
#[derive(Debug, Clone)]
pub(crate) struct ConverterOpTable {
    nonce: String,
    next_sandbox_id: usize,
    ops: Vec<ConverterOp>,
    fragments: Vec<String>,
}

impl Default for ConverterOpTable {
    fn default() -> Self {
        Self {
            nonce: "k0_".to_string(),
            next_sandbox_id: 0,
            ops: Vec::new(),
            fragments: Vec::new(),
        }
    }
}

impl ConverterOpTable {
    /// Allocate a table whose handle prefix (`\tylaxop{<nonce>:...}`) cannot
    /// collide with any text in `input`.
    pub(crate) fn new_for_input(input: &str) -> Self {
        let mut idx = 0usize;
        let nonce = loop {
            let candidate = format!("k{idx}_");
            if !input.contains(&candidate) {
                break candidate;
            }
            idx += 1;
        };
        Self::with_nonce(nonce)
    }

    pub(crate) fn with_nonce(nonce: String) -> Self {
        Self {
            nonce,
            next_sandbox_id: 0,
            ops: Vec::new(),
            fragments: Vec::new(),
        }
    }

    /// Allocate a child sandbox table with a distinct nonce (`<parent>s<id>`) so
    /// parent handles passing through a sandbox cannot collide with child ops, and
    /// rejected sandbox output can never match parent op handles.
    pub(crate) fn new_sandbox(&mut self) -> Self {
        let id = self.next_sandbox_id;
        self.next_sandbox_id = self.next_sandbox_id.saturating_add(1);
        Self::with_nonce(format!("{}s{}", self.nonce, id))
    }

    pub(crate) fn len(&self) -> usize {
        self.ops.len()
    }

    pub(crate) fn frags_len(&self) -> usize {
        self.fragments.len()
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.ops.is_empty() && self.fragments.is_empty()
    }

    pub(crate) fn push_op(&mut self, op: ConverterOp) -> OpId {
        let id = OpId(self.ops.len());
        self.ops.push(op);
        id
    }

    pub(crate) fn push_fragment(&mut self, latex: String) -> FragmentId {
        let id = FragmentId(self.fragments.len());
        self.fragments.push(latex);
        id
    }

    pub(crate) fn truncate(&mut self, ops_len: usize, frags_len: usize) {
        self.ops.truncate(ops_len);
        self.fragments.truncate(frags_len);
    }

    pub(crate) fn fragment(&self, id: FragmentId) -> &str {
        self.fragments.get(id.0).map_or("", String::as_str)
    }

    pub(crate) fn get(&self, id: OpId) -> Option<&ConverterOp> {
        self.ops.get(id.0)
    }

    pub(crate) fn parse_handle(&self, raw_arg: &str) -> Option<OpId> {
        let trimmed = raw_arg.trim();
        let rest = trimmed.strip_prefix(&self.nonce)?.strip_prefix(':')?;
        if rest.is_empty() || !rest.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let idx = rest.parse::<usize>().ok()?;
        (idx < self.ops.len()).then_some(OpId(idx))
    }

    pub(crate) fn lookup_raw(&self, raw_arg: &str) -> Option<&ConverterOp> {
        let id = self.parse_handle(raw_arg)?;
        self.get(id)
    }

    pub(crate) fn handle_arg_string(&self, id: OpId) -> String {
        format!("{}:{}", self.nonce, id.0)
    }

    pub(crate) fn emit_handle_tokens(&self, id: OpId) -> Vec<TexToken> {
        let arg = self.handle_arg_string(id);
        let mut out = Vec::with_capacity(arg.len() + 3);
        out.push(TexToken::ControlSeq("tylaxop".to_string()));
        out.push(TexToken::BeginGroup);
        for c in arg.chars() {
            out.push(TexToken::Char(c));
        }
        out.push(TexToken::EndGroup);
        out
    }

    pub(crate) fn emit_handle_leveled(&self, id: OpId, place: &Place) -> LeveledTokens {
        self.emit_handle_tokens(id)
            .into_iter()
            .map(|t| (t, place.clone()))
            .collect()
    }

    /// Merge a child sandbox's accepted operations and fragments into `self`,
    /// remapping `\tylaxop{<child_nonce>:<old_id>}` handles to `<self_nonce>:<new_id>`
    /// in both `tokens` and the merged fragment strings.
    pub(crate) fn merge_from(&mut self, child: ConverterOpTable, tokens: &mut Vec<TexToken>) {
        if child.is_empty() {
            return;
        }
        let op_offset = self.ops.len();
        let frag_offset = self.fragments.len();
        let child_ops_len = child.ops.len();
        let child_nonce = child.nonce;
        let needs_rewrite = child_ops_len > 0 && (op_offset != 0 || child_nonce != self.nonce);

        for mut op in child.ops {
            op.remap_fragments(frag_offset);
            self.ops.push(op);
        }
        for frag in child.fragments {
            if needs_rewrite {
                self.fragments.push(Self::rewrite_handles_in_str(
                    &frag,
                    &child_nonce,
                    &self.nonce,
                    op_offset,
                    child_ops_len,
                ));
            } else {
                self.fragments.push(frag);
            }
        }
        if needs_rewrite {
            Self::rewrite_handles_in_tokens(
                tokens,
                &child_nonce,
                &self.nonce,
                op_offset,
                child_ops_len,
            );
        }
    }

    fn parse_handle_at(s: &str, digits_start: usize, ops_len: usize) -> Option<(usize, usize)> {
        let rest = &s[digits_start..];
        let digit_len = rest.bytes().take_while(|b| b.is_ascii_digit()).count();
        let after_digits = &rest[digit_len..];
        if digit_len > 0 && after_digits.starts_with('}') {
            if let Ok(id) = rest[..digit_len].parse::<usize>() {
                if id < ops_len {
                    return Some((id, digits_start + digit_len + 1));
                }
            }
        }
        None
    }

    pub(crate) fn strip_handles_in_str(&self, s: &str) -> String {
        if self.ops.is_empty() || !s.contains("\\tylaxop") {
            return s.to_string();
        }
        let pattern = format!("\\tylaxop{{{}:", self.nonce);
        let mut out = String::with_capacity(s.len());
        let mut from = 0usize;
        while let Some(rel) = s[from..].find(&pattern) {
            let match_start = from + rel;
            let digits_start = match_start + pattern.len();
            if let Some((_id, end_after_brace)) =
                Self::parse_handle_at(s, digits_start, self.ops.len())
            {
                out.push_str(&s[from..match_start]);
                from = end_after_brace;
                continue;
            }
            out.push_str(&s[from..digits_start]);
            from = digits_start;
        }
        out.push_str(&s[from..]);
        out
    }

    fn rewrite_handles_in_str(
        s: &str,
        from_nonce: &str,
        to_nonce: &str,
        op_offset: usize,
        child_ops_len: usize,
    ) -> String {
        if child_ops_len == 0 || (op_offset == 0 && from_nonce == to_nonce) {
            return s.to_string();
        }
        let pattern = format!("\\tylaxop{{{from_nonce}:");
        let mut out = String::with_capacity(s.len());
        let mut from = 0usize;
        while let Some(rel) = s[from..].find(&pattern) {
            let match_start = from + rel;
            let digits_start = match_start + pattern.len();
            if let Some((old_id, end_after_brace)) =
                Self::parse_handle_at(s, digits_start, child_ops_len)
            {
                out.push_str(&s[from..match_start]);
                let _ = std::fmt::Write::write_fmt(
                    &mut out,
                    format_args!("\\tylaxop{{{}:{}}}", to_nonce, old_id + op_offset),
                );
                from = end_after_brace;
                continue;
            }
            out.push_str(&s[from..digits_start]);
            from = digits_start;
        }
        out.push_str(&s[from..]);
        out
    }

    fn rewrite_handles_in_tokens(
        tokens: &mut Vec<TexToken>,
        from_nonce: &str,
        to_nonce: &str,
        op_offset: usize,
        child_ops_len: usize,
    ) {
        if child_ops_len == 0 || (op_offset == 0 && from_nonce == to_nonce) || tokens.is_empty() {
            return;
        }
        let from_prefix = format!("{from_nonce}:");
        let mut i = 0usize;
        while i + 3 < tokens.len() {
            let is_handle_head = matches!(
                (&tokens[i], &tokens[i + 1]),
                (TexToken::ControlSeq(cs), TexToken::BeginGroup) if cs == "tylaxop"
            );
            if !is_handle_head {
                i += 1;
                continue;
            }
            let arg_start = i + 2;
            let mut j = arg_start;
            let mut arg = String::new();
            let mut valid = true;
            while j < tokens.len() {
                match &tokens[j] {
                    TexToken::EndGroup => break,
                    TexToken::Char(c) => {
                        arg.push(*c);
                        j += 1;
                    }
                    _ => {
                        valid = false;
                        break;
                    }
                }
            }
            if !valid || j >= tokens.len() {
                i += 1;
                continue;
            }
            if let Some(id_str) = arg.strip_prefix(&from_prefix) {
                if !id_str.is_empty() && id_str.bytes().all(|b| b.is_ascii_digit()) {
                    if let Ok(old_id) = id_str.parse::<usize>() {
                        if old_id < child_ops_len {
                            let new_arg = format!("{to_nonce}:{}", old_id + op_offset);
                            let new_chars: Vec<TexToken> =
                                new_arg.chars().map(TexToken::Char).collect();
                            let new_len = new_chars.len();
                            tokens.splice(arg_start..j, new_chars);
                            i = arg_start + new_len + 1;
                            continue;
                        }
                    }
                }
            }
            i = j + 1;
        }
    }

    pub(crate) fn contains_handle_in(&self, text: &str) -> bool {
        let pattern = format!("\\tylaxop{{{}:", self.nonce);
        text.contains(&pattern)
    }

    pub(crate) fn fragment_is_dynamic(&self, id: FragmentId) -> bool {
        self.str_is_dynamic(self.fragment(id), 0)
    }

    fn str_is_dynamic(&self, s: &str, depth: usize) -> bool {
        if depth > 32 {
            return false;
        }
        let pattern = format!("\\tylaxop{{{}:", self.nonce);
        let mut from = 0usize;
        while let Some(rel) = s[from..].find(&pattern) {
            let digits_start = from + rel + pattern.len();
            if let Some((id, _)) = Self::parse_handle_at(s, digits_start, self.ops.len()) {
                if let Some(op) = self.ops.get(id) {
                    if self.op_is_dynamic(op, depth + 1) {
                        return true;
                    }
                }
            }
            from = digits_start;
        }
        false
    }

    fn op_is_dynamic(&self, op: &ConverterOp, depth: usize) -> bool {
        match op {
            ConverterOp::PageDisplay { .. }
            | ConverterOp::ExprDisplay { .. }
            | ConverterOp::PageBranch { .. }
            | ConverterOp::PageSet { .. }
            | ConverterOp::PageSnapshot { .. }
            | ConverterOp::SyncCounterExpr { .. }
            | ConverterOp::RefAnchor {
                target: ResolvedRefTarget::Page(_),
                ..
            } => true,
            ConverterOp::PageFormatBody { body } | ConverterOp::CounterFormatBody { body, .. } => {
                self.str_is_dynamic(self.fragment(*body), depth + 1)
            }
            ConverterOp::RefAnchor {
                target: ResolvedRefTarget::Fragment(frag),
                ..
            } => self.str_is_dynamic(self.fragment(*frag), depth + 1),
            ConverterOp::NextElementDisplay { display, .. } => match display {
                DisplaySpec::Dynamic(_) | DisplaySpec::DynamicArray(_) => true,
                DisplaySpec::Explicit(frag) => self.str_is_dynamic(self.fragment(*frag), depth + 1),
            },
            ConverterOp::CounterUpdate { .. }
            | ConverterOp::PageFormatSync { .. }
            | ConverterOp::PageFormatArg { .. }
            | ConverterOp::CounterFormatSync { .. }
            | ConverterOp::TheoremDef { .. } => false,
        }
    }

    pub(crate) fn iter_ref_anchor_keys(&self) -> impl Iterator<Item = &str> {
        self.ops.iter().filter_map(|op| match op {
            ConverterOp::RefAnchor { key, .. } => Some(key.as_str()),
            _ => None,
        })
    }

    #[cfg(test)]
    pub(crate) fn iter(&self) -> std::slice::Iter<'_, ConverterOp> {
        self.ops.iter()
    }
}

/// Output of macro expansion for the document converter.
#[derive(Debug, Clone)]
pub(crate) struct ConverterExpansion {
    /// Expanded LaTeX source containing only collision-free `\tylaxop{<nonce>:<id>}` handles
    pub(crate) source: String,
    /// Typed converter operations referenced by those handles
    pub(crate) ops: ConverterOpTable,
    /// Structured warnings emitted during expansion
    pub(crate) warnings: Vec<EngineWarning>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::latex2typst::engine::expand_latex_for_converter;
    use crate::core::latex2typst::engine::expander::Engine;
    use crate::core::latex2typst::engine::lexer::{detokenize_slice, tokenize_marked};

    #[test]
    fn test_spoofed_tylaxop_and_nonce_avoidance() {
        let user_input = r"\documentclass{article}\begin{document}\tylaxop{0} \tylaxop{k0_:0} \tylaxop{k0_s0:0} \setcounter{section}{3}\thesection\end{document}";
        let table = ConverterOpTable::new_for_input(user_input);
        assert_ne!(table.nonce, "k0_");
        assert!(!table.contains_handle_in(user_input));

        let expansion = expand_latex_for_converter(user_input, false);
        assert!(expansion.source.contains(r"\tylaxop{0}"));
        assert!(expansion.source.contains(r"\tylaxop{k0_:0}"));
        assert!(expansion.source.contains(r"\tylaxop{k0_s0:0}"));
        assert!(expansion.ops.contains_handle_in(&expansion.source));
        assert_eq!(expansion.ops.lookup_raw("0"), None);
        assert_eq!(expansion.ops.lookup_raw("k0_:0"), None);
    }

    #[test]
    fn test_checkpoint_undo_truncates_ops_and_fragments() {
        let mut table = ConverterOpTable::default();
        let f0 = table.push_fragment("kept".to_string());
        let op0 = table.push_op(ConverterOp::TheoremDef {
            env_name: "thm".to_string(),
            title: f0,
            starred: false,
        });
        let saved_ops = table.len();
        let saved_frags = table.frags_len();

        let f1 = table.push_fragment("rolled_back".to_string());
        let op1 = table.push_op(ConverterOp::TheoremDef {
            env_name: "lem".to_string(),
            title: f1,
            starred: false,
        });
        assert!(table.lookup_raw(&table.handle_arg_string(op1)).is_some());

        table.truncate(saved_ops, saved_frags);
        assert_eq!(table.len(), saved_ops);
        assert_eq!(table.frags_len(), saved_frags);
        assert!(table.lookup_raw(&table.handle_arg_string(op0)).is_some());
        assert_eq!(table.lookup_raw(&table.handle_arg_string(op1)), None);

        // End-to-end token-limit rollback drops uncommitted ops and fragments from the runaway frame.
        let doc = r"\def\bomb#1{\setcounter{section}{9}\bomb{#1#1}}\begin{document}\setcounter{section}{1}\bomb{a}\end{document}";
        let mut engine = Engine::new().with_max_tokens(30);
        let tokens = tokenize_marked(doc);
        let (_out, ops) =
            engine.process_for_converter(tokens, ConverterOpTable::new_for_input(doc));
        assert!(
            ops.iter().all(|op| !matches!(
                op,
                ConverterOp::CounterUpdate {
                    counter,
                    kind: CounterOpKind::Set(9),
                } if counter == "section"
            )),
            "rolled-back runaway macro must not leave uncommitted CounterUpdate ops in side-table"
        );
    }

    #[test]
    fn test_nested_sandbox_merge_and_reject_isolation() {
        let mut parent = ConverterOpTable::default();
        let parent_op = parent.push_op(ConverterOp::CounterUpdate {
            counter: "section".to_string(),
            kind: CounterOpKind::Set(5),
        });
        let parent_arg = parent.handle_arg_string(parent_op);

        // Rejected sandbox ops never pollute parent and cannot match parent handles.
        let mut rejected = parent.new_sandbox();
        let rejected_op = rejected.push_op(ConverterOp::CounterUpdate {
            counter: "equation".to_string(),
            kind: CounterOpKind::Set(99),
        });
        let rejected_arg = rejected.handle_arg_string(rejected_op);
        let rejected_str = format!("\\tylaxop{{{rejected_arg}}}");
        assert_eq!(parent.lookup_raw(&rejected_arg), None);
        assert!(!parent.contains_handle_in(&rejected_str));
        drop(rejected);

        // Accepted child sandbox remaps child handles in both tokens and fragments while leaving parent handles intact.
        let mut child = parent.new_sandbox();
        let child_op0 = child.push_op(ConverterOp::CounterUpdate {
            counter: "figure".to_string(),
            kind: CounterOpKind::Set(7),
        });
        let child_arg0 = child.handle_arg_string(child_op0);
        child.push_fragment(format!(
            "frag parent=\\tylaxop{{{parent_arg}}} child=\\tylaxop{{{child_arg0}}}"
        ));
        let mut tokens = parent.emit_handle_tokens(parent_op);
        tokens.push(TexToken::Space);
        tokens.extend(child.emit_handle_tokens(child_op0));

        parent.merge_from(child, &mut tokens);
        assert_eq!(parent.len(), 2);
        let merged_text = detokenize_slice(&tokens);
        let remapped_child_arg = parent.handle_arg_string(OpId(1));
        assert!(merged_text.contains(&format!("\\tylaxop{{{parent_arg}}}")));
        assert!(merged_text.contains(&format!("\\tylaxop{{{remapped_child_arg}}}")));
        assert!(!merged_text.contains(&child_arg0));

        let frag_text = parent.fragment(FragmentId(0));
        assert!(frag_text.contains(&format!("parent=\\tylaxop{{{parent_arg}}}")));
        assert!(frag_text.contains(&format!("child=\\tylaxop{{{remapped_child_arg}}}")));
        assert!(!frag_text.contains(&child_arg0));
    }

    #[test]
    fn test_strip_handles_in_str_preserves_literal_user_text() {
        let mut table = ConverterOpTable::default();
        let op0 = table.push_op(ConverterOp::CounterUpdate {
            counter: "section".to_string(),
            kind: CounterOpKind::Set(3),
        });
        let valid = table.handle_arg_string(op0);
        let input = format!(
            "Title\\tylaxop{{{valid}}} literal=\\tylaxop{{0}} bad=\\tylaxop{{{}:99}} ok",
            table.nonce
        );
        let stripped = table.strip_handles_in_str(&input);
        assert_eq!(
            stripped,
            format!(
                "Title literal=\\tylaxop{{0}} bad=\\tylaxop{{{}:99}} ok",
                table.nonce
            )
        );
    }
}
