//! Bounded sandbox execution and branch state merging for dynamic page conditionals.

use crate::core::latex2typst::engine::db::{
    LeveledTokens, MacroDb, MacroDef, MacroEntry, MergedCounterDiff, MergedMacroDiff,
    NativeHeadingWindow, ScopeBinding,
};
use crate::core::latex2typst::engine::expander::{
    Engine, ExpansionConfig, ExpansionContext, ExpansionState, SpecialMacroResult,
};
use crate::core::latex2typst::engine::input::{InputStack, Place};
use crate::core::latex2typst::engine::ops::{ConverterOp, ConverterOpTable, PageCond};
use crate::core::latex2typst::engine::page_runtime::dynamic_macro::DynamicMacroTree;
use crate::core::latex2typst::engine::page_runtime::{
    PageExpr, MAX_DYNAMIC_MACRO_NODES, MAX_PAGE_BRANCH_SANDBOX_DEPTH, MAX_PAGE_BRANCH_SANDBOX_RUNS,
};
use crate::core::latex2typst::engine::primitives::MacroSignature;
use crate::core::latex2typst::engine::token::{TexToken, TokenList};
use crate::core::latex2typst::engine::{numbers, EngineWarning};
use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

pub(super) type PageSandboxOutput = (
    Vec<TexToken>,
    MacroDb,
    Vec<EngineWarning>,
    Option<ConverterOpTable>,
);

impl Engine {
    pub(in crate::core::latex2typst::engine) fn collect_if_branches(
        iter: &mut InputStack,
    ) -> (LeveledTokens, LeveledTokens) {
        let mut true_branch = Vec::new();
        let mut false_branch = Vec::new();
        let mut depth = 1usize;
        let mut in_else = false;

        while let Some(token) = iter.next() {
            if let TexToken::ControlSeq(cmd) = &token {
                match cmd.as_str() {
                    "iftrue" | "iffalse" | "ifmmode" | "ifstrequal" | "ifx" | "if" | "ifnum"
                    | "ifdim" | "ifcat" | "ifvoid" | "ifhbox" | "ifvbox" | "ifinner" | "ifcase" => {
                        depth += 1;
                    }
                    "else" if depth == 1 => {
                        in_else = true;
                        continue;
                    }
                    "fi" => {
                        depth -= 1;
                        if depth == 0 {
                            break;
                        }
                    }
                    _ => {}
                }
            }
            if in_else {
                false_branch.push((token, iter.place()));
            } else {
                true_branch.push((token, iter.place()));
            }
        }
        (true_branch, false_branch)
    }

    pub(in crate::core::latex2typst::engine) fn collect_ifcase_branches(
        iter: &mut InputStack,
    ) -> (Vec<LeveledTokens>, LeveledTokens) {
        let mut cases = vec![Vec::new()];
        let mut else_branch = Vec::new();
        let mut depth = 1usize;
        let mut in_else = false;

        while let Some(token) = iter.next() {
            if let TexToken::ControlSeq(cmd) = &token {
                match cmd.as_str() {
                    "iftrue" | "iffalse" | "ifmmode" | "ifstrequal" | "ifx" | "if" | "ifnum"
                    | "ifdim" | "ifcat" | "ifvoid" | "ifhbox" | "ifvbox" | "ifinner" | "ifcase" => {
                        depth += 1;
                    }
                    "or" if depth == 1 && !in_else => {
                        cases.push(Vec::new());
                        continue;
                    }
                    "else" if depth == 1 => {
                        in_else = true;
                        continue;
                    }
                    "fi" => {
                        depth -= 1;
                        if depth == 0 {
                            break;
                        }
                    }
                    _ => {}
                }
            }
            if in_else {
                else_branch.push((token, iter.place()));
            } else if let Some(slot) = cases.last_mut() {
                slot.push((token, iter.place()));
            }
        }
        (cases, else_branch)
    }

    fn read_braced_env_name_plain(tokens: &[TexToken], mut idx: usize) -> Option<(String, usize)> {
        while matches!(
            tokens.get(idx),
            Some(TexToken::Space | TexToken::Comment(_))
        ) {
            idx += 1;
        }
        if !matches!(tokens.get(idx), Some(TexToken::BeginGroup)) {
            return None;
        }
        idx += 1;
        let mut name = String::new();
        while let Some(tok) = tokens.get(idx) {
            match tok {
                TexToken::EndGroup => return Some((name.trim().to_string(), idx + 1)),
                TexToken::Char(c) => name.push(*c),
                TexToken::Space => name.push(' '),
                _ => return None,
            }
            idx += 1;
        }
        None
    }

    pub(in crate::core::latex2typst::engine) fn read_braced_group_tokens(
        tokens: &[TexToken],
        mut idx: usize,
    ) -> Option<(Vec<TexToken>, usize)> {
        while matches!(
            tokens.get(idx),
            Some(TexToken::Space | TexToken::Comment(_))
        ) {
            idx += 1;
        }
        if !matches!(tokens.get(idx), Some(TexToken::BeginGroup)) {
            return None;
        }
        idx += 1;
        let mut depth = 1usize;
        let mut inner = Vec::new();
        while let Some(tok) = tokens.get(idx) {
            match tok {
                TexToken::BeginGroup => {
                    depth += 1;
                    inner.push(tok.clone());
                }
                TexToken::EndGroup => {
                    depth -= 1;
                    if depth == 0 {
                        return Some((inner, idx + 1));
                    }
                    inner.push(tok.clone());
                }
                _ => inner.push(tok.clone()),
            }
            idx += 1;
        }
        None
    }

    pub(in crate::core::latex2typst::engine) fn tokens_as_plain_text(
        tokens: &[TexToken],
    ) -> Option<String> {
        let mut s = String::new();
        for tok in tokens {
            match tok {
                TexToken::Char(c) => s.push(*c),
                TexToken::Space => s.push(' '),
                TexToken::Comment(_) => {}
                _ => return None,
            }
        }
        Some(s)
    }

    pub(in crate::core::latex2typst::engine) fn split_single_one_arg_marker(
        tokens: &[TexToken],
        cmd: &str,
    ) -> Option<String> {
        let mut idx = 0usize;
        while matches!(
            tokens.get(idx),
            Some(TexToken::Space | TexToken::Comment(_))
        ) {
            idx += 1;
        }
        let Some(TexToken::ControlSeq(name)) = tokens.get(idx) else {
            return None;
        };
        if name != cmd {
            return None;
        }
        let (arg1, mut next_idx) = Self::read_braced_group_tokens(tokens, idx + 1)?;
        while matches!(
            tokens.get(next_idx),
            Some(TexToken::Space | TexToken::Comment(_))
        ) {
            next_idx += 1;
        }
        if next_idx != tokens.len() {
            return None;
        }
        Self::tokens_as_plain_text(&arg1).map(|s| s.trim().to_string())
    }

    pub(in crate::core::latex2typst::engine) fn split_single_three_arg_marker(
        tokens: &[TexToken],
        cmd: &str,
    ) -> Option<(String, Vec<TexToken>, Vec<TexToken>)> {
        let Some(TexToken::ControlSeq(name)) = tokens.first() else {
            return None;
        };
        if name != cmd {
            return None;
        }
        let (arg1, idx1) = Self::read_braced_group_tokens(tokens, 1)?;
        let (arg2, idx2) = Self::read_braced_group_tokens(tokens, idx1)?;
        let (arg3, idx3) = Self::read_braced_group_tokens(tokens, idx2)?;
        if idx3 != tokens.len() {
            return None;
        }
        let s1 = Self::tokens_as_plain_text(&arg1)?;
        Some((s1.trim().to_string(), arg2, arg3))
    }

    fn is_safe_synced_counter_name(name: &str) -> bool {
        numbers::counter_spec(name).is_some_and(|spec| {
            matches!(
                spec.sync,
                numbers::CounterSyncKind::Heading
                    | numbers::CounterSyncKind::Equation
                    | numbers::CounterSyncKind::Figure
                    | numbers::CounterSyncKind::Table
                    | numbers::CounterSyncKind::Footnote
                    | numbers::CounterSyncKind::Part
            )
        })
    }

    pub(in crate::core::latex2typst::engine) fn check_page_tokens_safe(
        &self,
        tokens: &[TexToken],
        reject_side_effects: bool,
        ops: Option<&ConverterOpTable>,
    ) -> bool {
        let mut brace_depth = 0usize;
        let mut group_depth = 0usize;
        let mut math_shift_count = 0usize;
        let mut paren_math_depth = 0usize;
        let mut bracket_math_depth = 0usize;
        let mut env_stack: Vec<String> = Vec::new();
        let mut i = 0usize;

        while let Some(tok) = tokens.get(i) {
            match tok {
                TexToken::BeginGroup => brace_depth += 1,
                TexToken::EndGroup => {
                    if brace_depth == 0 {
                        return false;
                    }
                    brace_depth -= 1;
                }
                TexToken::MathShift => {
                    math_shift_count += 1;
                }
                TexToken::ControlSeq(name) => {
                    let s = name.as_str();
                    if reject_side_effects
                        && self.state.db.in_math_env()
                        && matches!(s, "\\" | "cr")
                    {
                        return false;
                    }
                    match s {
                        "begingroup" => group_depth += 1,
                        "endgroup" => {
                            if group_depth == 0 {
                                return false;
                            }
                            group_depth -= 1;
                        }
                        "(" => paren_math_depth += 1,
                        ")" => {
                            if paren_math_depth == 0 {
                                return false;
                            }
                            paren_math_depth -= 1;
                        }
                        "[" => bracket_math_depth += 1,
                        "]" => {
                            if bracket_math_depth == 0 {
                                return false;
                            }
                            bracket_math_depth -= 1;
                        }
                        "begin" => {
                            let Some((env_name, next_i)) =
                                Self::read_braced_env_name_plain(tokens, i + 1)
                            else {
                                return false;
                            };
                            if matches!(
                                env_name.as_str(),
                                "document"
                                    | "figure"
                                    | "figure*"
                                    | "table"
                                    | "table*"
                                    | "enumerate"
                                    | "equation"
                                    | "align"
                                    | "gather"
                                    | "multline"
                                    | "flalign"
                                    | "alignat"
                                    | "eqnarray"
                            ) {
                                return false;
                            }
                            env_stack.push(env_name);
                            i = next_i;
                            continue;
                        }
                        "end" => {
                            let Some((env_name, next_i)) =
                                Self::read_braced_env_name_plain(tokens, i + 1)
                            else {
                                return false;
                            };
                            if env_stack.pop().as_deref() != Some(env_name.as_str()) {
                                return false;
                            }
                            i = next_i;
                            continue;
                        }
                        "tylaxop" => {
                            let Some((arg_toks, next_i)) =
                                Self::read_braced_group_tokens(tokens, i + 1)
                            else {
                                if reject_side_effects {
                                    return false;
                                }
                                i += 1;
                                continue;
                            };
                            if let Some(arg) = Self::tokens_as_plain_text(&arg_toks) {
                                let resolved_op =
                                    ops.and_then(|t| t.lookup_raw(&arg)).or_else(|| {
                                        self.context
                                            .converter_ops
                                            .as_ref()
                                            .and_then(|t| t.lookup_raw(&arg))
                                    });
                                if let Some(op) = resolved_op {
                                    if reject_side_effects {
                                        match op {
                                            ConverterOp::CounterUpdate { counter, .. }
                                            | ConverterOp::SyncCounterExpr { counter, .. } => {
                                                if !Self::is_safe_synced_counter_name(
                                                    counter.trim(),
                                                ) {
                                                    return false;
                                                }
                                            }
                                            ConverterOp::PageFormatSync { .. }
                                            | ConverterOp::PageFormatBody { .. }
                                            | ConverterOp::CounterFormatSync { .. }
                                            | ConverterOp::CounterFormatBody { .. }
                                            | ConverterOp::RefAnchor { .. }
                                            | ConverterOp::TheoremDef { .. }
                                            | ConverterOp::NextElementDisplay { .. } => {
                                                return false
                                            }
                                            ConverterOp::PageDisplay { .. }
                                            | ConverterOp::PageFormatArg { .. }
                                            | ConverterOp::ExprDisplay { .. }
                                            | ConverterOp::PageSet { .. }
                                            | ConverterOp::PageSnapshot { .. }
                                            | ConverterOp::PageBranch { .. } => {}
                                        }
                                    }
                                    i = next_i;
                                    continue;
                                }
                            }
                        }
                        "appendix" | "documentclass" | "pagenumbering" | "part" | "chapter"
                        | "section" | "subsection" | "subsubsection" | "paragraph"
                        | "subparagraph" | "footnote" | "footnotemark" | "footnotetext"
                        | "caption" | "item" | "newpage" | "clearpage" | "cleardoublepage"
                        | "pagebreak" | "label" | "tag" | "nonumber" | "notag"
                            if reject_side_effects =>
                        {
                            return false
                        }
                        _ => {}
                    }
                }
                _ => {}
            }
            i += 1;
        }

        brace_depth == 0
            && group_depth == 0
            && math_shift_count.is_multiple_of(2)
            && paren_math_depth == 0
            && bracket_math_depth == 0
            && env_stack.is_empty()
    }

    pub(in crate::core::latex2typst::engine) fn is_page_fallback_warning(
        w: &EngineWarning,
    ) -> bool {
        matches!(
            w,
            EngineWarning::UnsupportedPrimitive { name }
                if name.contains("page-dependent conditional")
        )
    }

    pub(in crate::core::latex2typst::engine) fn warn_page_conditional_fallback(
        &mut self,
        cmd_name: &str,
    ) {
        self.push_warning(EngineWarning::UnsupportedPrimitive {
            name: format!("{cmd_name} (page-dependent conditional fell back to static evaluation)"),
        });
    }

    pub(in crate::core::latex2typst::engine) fn new_page_branch_sandbox(
        &mut self,
        seed_page_state: Option<(&[bool], usize)>,
    ) -> Engine {
        self.context.page_branch_sandboxes_used += 1;
        let mut cloned_db = self.state.db.clone();
        cloned_db.recording = false;
        cloned_db.undo_log.clear();
        match seed_page_state {
            Some((conds, next_val_id)) => {
                cloned_db.page_cond_static = conds.to_vec();
                cloned_db.next_page_val_id = next_val_id;
            }
            None => {
                cloned_db.page_cond_static = self.state.db.page_cond_static.clone();
            }
        }
        cloned_db.page_branch_sandbox_depth += 1;
        let sandbox_ops = self
            .context
            .converter_ops
            .as_mut()
            .map(ConverterOpTable::new_sandbox);

        Engine {
            config: ExpansionConfig {
                max_tokens: self.config.max_tokens.min(10_000),
                ..self.config.clone()
            },
            state: ExpansionState {
                db: cloned_db,
                at_is_letter: self.state.at_is_letter,
            },
            context: ExpansionContext {
                current_token_count: 0,
                structured_warnings: Vec::new(),
                page_branch_sandboxes_used: self.context.page_branch_sandboxes_used,
                converter_ops: sandbox_ops,
            },
        }
    }

    pub(in crate::core::latex2typst::engine) fn finish_page_sandbox(
        &mut self,
        mut sandbox: Engine,
        out: Vec<TexToken>,
    ) -> Option<PageSandboxOutput> {
        self.context.page_branch_sandboxes_used = sandbox.context.page_branch_sandboxes_used;
        let has_fatal_warning = sandbox.context.structured_warnings.iter().any(|w| {
            matches!(
                w,
                EngineWarning::DepthExceeded { .. }
                    | EngineWarning::TokenLimitExceeded { .. }
                    | EngineWarning::ArgumentParsingFailed { .. }
            )
        });
        let sandbox_ops = sandbox.context.converter_ops.take();
        if has_fatal_warning
            || sandbox.config.math_mode != self.config.math_mode
            || sandbox.state.at_is_letter != self.state.at_is_letter
            || !self.state.db.non_macro_state_eq(&sandbox.state.db)
            || !self.check_page_tokens_safe(&out, true, sandbox_ops.as_ref())
        {
            return None;
        }
        let propagated_warnings = sandbox
            .context
            .structured_warnings
            .into_iter()
            .filter(Self::is_page_fallback_warning)
            .collect();
        Some((out, sandbox.state.db, propagated_warnings, sandbox_ops))
    }

    pub(in crate::core::latex2typst::engine) fn sandbox_expand_page_branch(
        &mut self,
        branch: &[(TexToken, Place)],
        place: &Place,
        seed_page_state: Option<(&[bool], usize)>,
    ) -> Option<PageSandboxOutput> {
        if self.state.db.page_branch_sandbox_depth >= MAX_PAGE_BRANCH_SANDBOX_DEPTH
            || self.context.page_branch_sandboxes_used >= MAX_PAGE_BRANCH_SANDBOX_RUNS
        {
            return None;
        }
        let raw_tokens: Vec<TexToken> = branch.iter().map(|(t, _)| t.clone()).collect();
        if !self.check_page_tokens_safe(&raw_tokens, false, self.context.converter_ops.as_ref()) {
            return None;
        }
        let mut sandbox = self.new_page_branch_sandbox(seed_page_state);
        let mut sub_input = InputStack::new(raw_tokens, place.level + 1);
        let out = sandbox.expand_input(&mut sub_input, true).into_inner();
        self.finish_page_sandbox(sandbox, out)
    }

    pub(in crate::core::latex2typst::engine) fn collect_macro_scope_diffs(
        &self,
        branches: &[&MacroDb],
    ) -> Option<Vec<(String, bool)>> {
        let base = &self.state.db;
        let top_scope = base.scopes.len().checked_sub(1)?;
        let mut changed: BTreeMap<String, bool> = BTreeMap::new();
        for scope_idx in 0..base.scopes.len() {
            let is_global = base.scopes.len() > 1 && scope_idx == 0;
            let mut names: HashSet<&str> =
                base.scopes[scope_idx].keys().map(String::as_str).collect();
            for b in branches {
                if b.scopes.len() != base.scopes.len() {
                    return None;
                }
                names.extend(b.scopes[scope_idx].keys().map(String::as_str));
            }
            for name in names {
                let base_bind = base.scopes[scope_idx].get(name);
                let mut differs = false;
                for b in branches {
                    let b_bind = b.scopes[scope_idx].get(name);
                    if !MacroDb::same_scope_binding(base_bind, b_bind) {
                        differs = true;
                        if matches!(base_bind, Some(ScopeBinding::CountReg(_)))
                            || matches!(b_bind, Some(ScopeBinding::CountReg(_)))
                        {
                            return None;
                        }
                    }
                }
                if !differs {
                    continue;
                }
                if scope_idx == 0 && base_bind.is_none() {
                    if let Some(implicit_def) = self.implicit_the_macro_def(name) {
                        let all_implicit_equivalent =
                            branches.iter().all(|b| match b.scopes[0].get(name) {
                                None => true,
                                Some(ScopeBinding::Macro(entry)) => {
                                    Self::same_macro_def(&entry.def, &implicit_def)
                                }
                                Some(ScopeBinding::DynamicMacro(_) | ScopeBinding::CountReg(_)) => {
                                    false
                                }
                            });
                        if all_implicit_equivalent {
                            continue;
                        }
                    }
                }
                if scope_idx != 0 && scope_idx != top_scope {
                    return None;
                }
                if !is_global && base.resolve_count_register(name).is_some() {
                    return None;
                }
                if let Some(&prev_global) = changed.get(name) {
                    if prev_global != is_global {
                        return None;
                    }
                }
                changed.insert(name.to_string(), is_global);
            }
        }
        Some(changed.into_iter().collect())
    }

    pub(in crate::core::latex2typst::engine) fn collect_counter_scope_diffs(
        base: &MacroDb,
        branches: &[&MacroDb],
    ) -> Option<Vec<(String, bool)>> {
        let top_scope = base.counts.len().checked_sub(1)?;
        let mut changed: BTreeMap<String, bool> = BTreeMap::new();
        for scope_idx in 0..base.counts.len() {
            let is_global = base.counts.len() > 1 && scope_idx == 0;
            let mut slots: HashSet<&str> = base.counts[scope_idx]
                .keys()
                .chain(base.dynamic_counts[scope_idx].keys())
                .map(String::as_str)
                .collect();
            for b in branches {
                if b.counts.len() != base.counts.len()
                    || b.dynamic_counts.len() != base.counts.len()
                {
                    return None;
                }
                slots.extend(b.counts[scope_idx].keys().map(String::as_str));
                slots.extend(b.dynamic_counts[scope_idx].keys().map(String::as_str));
            }
            for slot in slots {
                let base_val = base.counts[scope_idx].get(slot);
                let base_dyn = base.dynamic_counts[scope_idx].get(slot);
                let mut differs = false;
                for b in branches {
                    if b.counts[scope_idx].get(slot) != base_val
                        || b.dynamic_counts[scope_idx].get(slot) != base_dyn
                    {
                        differs = true;
                        break;
                    }
                }
                if !differs {
                    continue;
                }
                if scope_idx != 0 && scope_idx != top_scope {
                    return None;
                }
                if let Some(&prev_global) = changed.get(slot) {
                    if prev_global != is_global {
                        return None;
                    }
                }
                if let Some(ctr) = slot.strip_prefix("c@") {
                    if let Some(spec) = numbers::counter_spec(ctr) {
                        match spec.sync {
                            numbers::CounterSyncKind::None => {}
                            numbers::CounterSyncKind::Heading
                            | numbers::CounterSyncKind::Equation
                            | numbers::CounterSyncKind::Figure
                            | numbers::CounterSyncKind::Table
                            | numbers::CounterSyncKind::Footnote
                            | numbers::CounterSyncKind::Part => {}
                            numbers::CounterSyncKind::Page
                            | numbers::CounterSyncKind::Enum(_)
                            | numbers::CounterSyncKind::Secnumdepth => return None,
                        }
                    }
                }
                changed.insert(slot.to_string(), is_global);
            }
        }
        Some(changed.into_iter().collect())
    }

    pub(in crate::core::latex2typst::engine) fn branch_slot_expr_and_val(
        db: &MacroDb,
        slot: &str,
        is_global: bool,
    ) -> (PageExpr, i32) {
        if is_global && db.counts.len() > 1 {
            let static_val = db.counts[0]
                .get(slot)
                .copied()
                .or_else(|| {
                    slot.strip_prefix("c@")
                        .and_then(|c| numbers::standard_counter_default(c, db.has_chapters))
                })
                .unwrap_or(0);
            let expr = db.dynamic_counts[0]
                .get(slot)
                .cloned()
                .unwrap_or_else(|| PageExpr::Const(i64::from(static_val)));
            (expr, static_val)
        } else {
            let static_val = db.get_count_or_standard_slot(slot).unwrap_or(0);
            let expr = db
                .get_count_expr_slot(slot)
                .unwrap_or_else(|| PageExpr::Const(i64::from(static_val)));
            (expr, static_val)
        }
    }

    pub(in crate::core::latex2typst::engine) fn prepare_merged_counters(
        diffs: &[(String, bool)],
        branch_dbs: &[&MacroDb],
        cond_ids: &[usize],
        static_branch_idx: usize,
    ) -> Option<Vec<(String, bool, i32, PageExpr)>> {
        if branch_dbs.len() != cond_ids.len() + 1 {
            return None;
        }
        let mut prepared = Vec::with_capacity(diffs.len());
        for (slot, is_global) in diffs {
            let pairs: Vec<(PageExpr, i32)> = branch_dbs
                .iter()
                .map(|db| Self::branch_slot_expr_and_val(db, slot, *is_global))
                .collect();
            let mut acc = pairs.last()?.0.clone();
            for (idx, &cond_id) in cond_ids.iter().enumerate().rev() {
                acc = PageExpr::cond(cond_id, pairs[idx].0.clone(), acc);
            }
            if acc.node_count() > MAX_DYNAMIC_MACRO_NODES {
                return None;
            }
            let static_val = pairs
                .get(static_branch_idx)
                .or_else(|| pairs.last())
                .map(|p| p.1)
                .unwrap_or(0);
            prepared.push((slot.clone(), *is_global, static_val, acc));
        }
        Some(prepared)
    }

    pub(in crate::core::latex2typst::engine) fn install_merged_state(
        &mut self,
        merged_macros: Vec<MergedMacroDiff>,
        merged_counters: Vec<MergedCounterDiff>,
    ) {
        self.state
            .db
            .apply_merged_state(merged_macros, merged_counters);
    }

    pub(in crate::core::latex2typst::engine) fn is_reserved_for_partial_merge(
        &self,
        name: &str,
    ) -> bool {
        name.starts_with("tylax")
            || self.is_expandable_special(name)
            || matches!(
                name,
                "def"
                    | "edef"
                    | "gdef"
                    | "xdef"
                    | "let"
                    | "futurelet"
                    | "newcommand"
                    | "renewcommand"
                    | "providecommand"
                    | "DeclareRobustCommand"
                    | "NewDocumentCommand"
                    | "RenewDocumentCommand"
                    | "ProvideDocumentCommand"
                    | "DeclareDocumentCommand"
                    | "newenvironment"
                    | "renewenvironment"
                    | "newif"
                    | "newcount"
                    | "countdef"
                    | "count"
                    | "advance"
                    | "multiply"
                    | "divide"
                    | "global"
                    | "long"
                    | "protected"
                    | "outer"
                    | "newcounter"
                    | "setcounter"
                    | "addtocounter"
                    | "stepcounter"
                    | "refstepcounter"
                    | "makeatletter"
                    | "makeatother"
                    | "documentclass"
                    | "appendix"
                    | "pagenumbering"
                    | "part"
                    | "chapter"
                    | "section"
                    | "subsection"
                    | "subsubsection"
                    | "paragraph"
                    | "subparagraph"
                    | "footnote"
                    | "footnotemark"
                    | "footnotetext"
                    | "item"
                    | "caption"
                    | "begin"
                    | "end"
                    | "label"
                    | "ref"
                    | "eqref"
                    | "pageref"
                    | "tag"
                    | "nonumber"
                    | "notag"
                    | "relax"
                    | "noexpand"
                    | "string"
                    | "expandafter"
                    | "csname"
                    | "endcsname"
                    | "if"
                    | "ifx"
                    | "ifnum"
                    | "ifcase"
                    | "iftrue"
                    | "iffalse"
                    | "ifmmode"
                    | "else"
                    | "or"
                    | "fi"
                    | "par"
                    | "newpage"
                    | "clearpage"
                    | "cleardoublepage"
                    | "pagebreak"
            )
    }

    pub(in crate::core::latex2typst::engine) fn build_merged_macro_def(
        &self,
        name: &str,
        entries: &[Option<Arc<MacroEntry>>],
        cond_ids: &[usize],
    ) -> Option<MacroDef> {
        if entries.len() != cond_ids.len() + 1 {
            return None;
        }
        let implicit_default = self.implicit_the_macro_def(name);
        let defs: Vec<Option<&MacroDef>> = entries
            .iter()
            .map(|entry| {
                entry
                    .as_deref()
                    .map(|e| &e.def)
                    .or(implicit_default.as_ref())
            })
            .collect();
        let mut arity: Option<u8> = None;
        let mut default_arg: Option<Option<&TokenList>> = None;
        for def in defs.iter().flatten() {
            let MacroSignature::Simple(n) = def.signature else {
                return None;
            };
            match arity {
                None => arity = Some(n),
                Some(prev) if prev != n => return None,
                _ => {}
            }
            let cur_default = def.default_arg.as_ref();
            match default_arg {
                None => default_arg = Some(cur_default),
                Some(prev) => {
                    let same_default = match (prev, cur_default) {
                        (None, None) => true,
                        (Some(a), Some(b)) => a.as_slice() == b.as_slice(),
                        _ => false,
                    };
                    if !same_default {
                        return None;
                    }
                }
            }
        }
        let arity = arity?;
        let default_owned = default_arg.flatten().cloned();
        if defs.iter().all(Option::is_some) {
            if let Some(first) = defs[0] {
                let all_same = defs[1..]
                    .iter()
                    .all(|d| d.is_some_and(|d| Self::same_macro_def(first, d)));
                if all_same {
                    return Some(first.clone());
                }
            }
        }
        if defs.iter().any(Option::is_none)
            && !(arity == 0 && default_owned.is_none() && !self.is_reserved_for_partial_merge(name))
        {
            return None;
        }
        let branch_body = |def: Option<&MacroDef>| -> Vec<TexToken> {
            match def {
                Some(d) => d.body.as_slice().to_vec(),
                None => {
                    let mut raw = Vec::with_capacity(name.len() + 3);
                    raw.push(TexToken::ControlSeq("tylaxrawcs".to_string()));
                    raw.push(TexToken::BeginGroup);
                    for c in name.chars() {
                        raw.push(TexToken::Char(c));
                    }
                    raw.push(TexToken::EndGroup);
                    raw
                }
            }
        };
        let mut acc = branch_body(defs.last().copied().flatten());
        for (idx, &cond_id) in cond_ids.iter().enumerate().rev() {
            let body_i = branch_body(defs[idx]);
            let mut wrapped = Vec::with_capacity(body_i.len() + acc.len() + 10);
            wrapped.push(TexToken::ControlSeq("tylaxpagebranch".to_string()));
            wrapped.push(TexToken::BeginGroup);
            for c in cond_id.to_string().chars() {
                wrapped.push(TexToken::Char(c));
            }
            wrapped.push(TexToken::EndGroup);
            wrapped.push(TexToken::BeginGroup);
            wrapped.extend(body_i);
            wrapped.push(TexToken::EndGroup);
            wrapped.push(TexToken::BeginGroup);
            wrapped.extend(acc);
            wrapped.push(TexToken::EndGroup);
            acc = wrapped;
        }
        Some(MacroDef {
            signature: MacroSignature::Simple(arity),
            default_arg: default_owned,
            body: TokenList::from_vec(acc),
        })
    }

    pub(in crate::core::latex2typst::engine) fn binding_to_dynamic_tree(
        &self,
        name: &str,
        binding: Option<&ScopeBinding>,
    ) -> Option<Arc<DynamicMacroTree>> {
        match binding {
            Some(ScopeBinding::Macro(entry)) => {
                Some(Arc::new(DynamicMacroTree::Leaf(Some(Arc::clone(entry)))))
            }
            Some(ScopeBinding::DynamicMacro(tree)) => Some(Arc::clone(tree)),
            Some(ScopeBinding::CountReg(_)) => None,
            None => {
                let entry = self.implicit_the_macro_def(name).map(|def| {
                    let mut dummy_id = 0u64;
                    Arc::new(MacroEntry::new(def, &mut dummy_id))
                });
                Some(Arc::new(DynamicMacroTree::Leaf(entry)))
            }
        }
    }

    pub(in crate::core::latex2typst::engine) fn prepare_merged_macros(
        &self,
        diffs: &[(String, bool)],
        branch_dbs: &[&MacroDb],
        cond_ids: &[usize],
    ) -> Option<Vec<(String, bool, ScopeBinding)>> {
        if branch_dbs.len() != cond_ids.len() + 1 {
            return None;
        }
        let mut prepared = Vec::with_capacity(diffs.len());
        for &(ref name, is_global) in diffs {
            let bindings: Vec<Option<&ScopeBinding>> = branch_dbs
                .iter()
                .map(|db| {
                    if is_global {
                        db.scopes.first().and_then(|m| m.get(name))
                    } else {
                        db.get_binding(name)
                    }
                })
                .collect();
            let all_simple = bindings
                .iter()
                .all(|b| matches!(b, None | Some(ScopeBinding::Macro(_))));
            if all_simple {
                let entries: Vec<Option<Arc<MacroEntry>>> = bindings
                    .iter()
                    .map(|b| match b {
                        Some(ScopeBinding::Macro(e)) => Some(Arc::clone(e)),
                        _ => None,
                    })
                    .collect();
                if let Some(def) = self.build_merged_macro_def(name, &entries, cond_ids) {
                    let mut dummy_id = 0u64;
                    let entry = Arc::new(MacroEntry::new(def, &mut dummy_id));
                    prepared.push((name.clone(), is_global, ScopeBinding::Macro(entry)));
                    continue;
                }
            }
            let mut trees = Vec::with_capacity(bindings.len());
            for b in bindings {
                trees.push(self.binding_to_dynamic_tree(name, b)?);
            }
            let mut acc = trees.pop()?;
            for (idx, &cond_id) in cond_ids.iter().enumerate().rev() {
                acc = DynamicMacroTree::branch(cond_id, Arc::clone(&trees[idx]), acc);
            }
            if (acc.has_none_leaf() && self.is_reserved_for_partial_merge(name))
                || acc.node_count() > MAX_DYNAMIC_MACRO_NODES
            {
                return None;
            }
            prepared.push((name.clone(), is_global, ScopeBinding::DynamicMacro(acc)));
        }
        Some(prepared)
    }

    pub(in crate::core::latex2typst::engine) fn raw_page_place(place: &Place) -> Place {
        Place {
            level: place.level,
            raw: true,
            ..Place::default()
        }
    }

    pub(in crate::core::latex2typst::engine) fn has_visible_tokens(tokens: &[TexToken]) -> bool {
        tokens
            .iter()
            .any(|t| !matches!(t, TexToken::Space | TexToken::Comment(_)))
    }

    pub(in crate::core::latex2typst::engine) fn promote_heading_before_dynamic_page_tokens(
        &mut self,
        tokens: &[(TexToken, Place)],
    ) {
        if !tokens.is_empty()
            && self.state.db.native_heading_window() == Some(NativeHeadingWindow::AfterTitle)
        {
            self.state.db.set_native_heading_window(None);
            self.state.db.promote_active_native_ref();
        }
    }

    pub(in crate::core::latex2typst::engine) fn lower_dynamic_if_branches(
        &mut self,
        cmd_name: &str,
        cond: PageCond,
        static_cond: bool,
        true_branch: &[(TexToken, Place)],
        false_branch: &[(TexToken, Place)],
        iter_place: (&mut InputStack, &Place),
    ) -> Option<LeveledTokens> {
        let (iter, place) = iter_place;
        self.context.converter_ops.as_ref()?;
        let (t_tokens, t_db, t_warns, t_ops) =
            self.sandbox_expand_page_branch(true_branch, place, None)?;
        let (f_tokens, f_db, f_warns, f_ops) = self.sandbox_expand_page_branch(
            false_branch,
            place,
            Some((&t_db.page_cond_static, t_db.next_page_val_id)),
        )?;
        let branch_dbs = [&t_db, &f_db];
        let macro_diffs = self.collect_macro_scope_diffs(&branch_dbs)?;
        let counter_diffs = Self::collect_counter_scope_diffs(&self.state.db, &branch_dbs)?;
        if macro_diffs.is_empty() && counter_diffs.is_empty() {
            if !self.charge(12, cmd_name, place, iter) {
                return Some(Vec::new());
            }
            for w in t_warns.into_iter().chain(f_warns) {
                self.push_warning(w);
            }
            self.state.db.sync_page_conds_from(&f_db);
            let then_frag = self.merge_and_push_fragment(t_ops, t_tokens)?;
            let else_frag = self.merge_and_push_fragment(f_ops, f_tokens)?;
            let raw = self.emit_op_leveled(
                ConverterOp::PageBranch {
                    cond,
                    then_frag,
                    else_frag,
                },
                place,
            );
            self.promote_heading_before_dynamic_page_tokens(&raw);
            return Some(raw);
        }
        let next_id = f_db.page_cond_static.len() + 1;
        let prepared_macros = self.prepare_merged_macros(&macro_diffs, &branch_dbs, &[next_id])?;
        let static_idx = if static_cond { 0 } else { 1 };
        let prepared_counters =
            Self::prepare_merged_counters(&counter_diffs, &branch_dbs, &[next_id], static_idx)?;
        let has_output = Self::has_visible_tokens(&t_tokens) || Self::has_visible_tokens(&f_tokens);
        let charge_len =
            8 + (macro_diffs.len() + counter_diffs.len()) * 6 + if has_output { 10 } else { 5 };
        if !self.charge(charge_len, cmd_name, place, iter) {
            return Some(Vec::new());
        }
        for w in t_warns.into_iter().chain(f_warns) {
            self.push_warning(w);
        }
        self.state.db.sync_page_conds_from(&f_db);
        let id = self.state.db.alloc_page_cond_id(static_cond);
        debug_assert_eq!(id, next_id);
        self.install_merged_state(prepared_macros, prepared_counters);
        let mut raw = self.emit_op_leveled(ConverterOp::PageSet { cond_id: id, cond }, place);
        if has_output {
            let then_frag = self.merge_and_push_fragment(t_ops, t_tokens)?;
            let else_frag = self.merge_and_push_fragment(f_ops, f_tokens)?;
            raw.extend(self.emit_op_leveled(
                ConverterOp::PageBranch {
                    cond: PageCond::Saved(id),
                    then_frag,
                    else_frag,
                },
                place,
            ));
        }
        self.promote_heading_before_dynamic_page_tokens(&raw);
        Some(raw)
    }

    pub(in crate::core::latex2typst::engine) fn handle_tylaxpagebranch(
        &mut self,
        iter: &mut InputStack,
        place: &Place,
        emit_sync: bool,
    ) -> SpecialMacroResult {
        let (id_tokens, raw_id) = self.read_braced_group_with_raw(iter, place)?;
        let Some((t_tokens, raw_t)) = self.read_braced_group_with_raw(iter, place) else {
            iter.push(raw_id, place.clone());
            return None;
        };
        let Some((f_tokens, raw_f)) = self.read_braced_group_with_raw(iter, place) else {
            iter.push(raw_t, place.clone());
            iter.push(raw_id, place.clone());
            return None;
        };
        let id_str: String = id_tokens
            .iter()
            .filter_map(|t| match t {
                TexToken::Char(c) => Some(*c),
                _ => None,
            })
            .collect();
        let Ok(id) = id_str.trim().parse::<usize>() else {
            iter.push(raw_f, place.clone());
            iter.push(raw_t, place.clone());
            iter.push(raw_id, place.clone());
            return None;
        };

        let static_val = self.state.db.page_cond_static(id);
        let t_leveled: LeveledTokens = t_tokens.into_iter().map(|t| (t, place.clone())).collect();
        let f_leveled: LeveledTokens = f_tokens.into_iter().map(|t| (t, place.clone())).collect();
        let emit_page_dynamic =
            emit_sync && !self.state.db.in_preamble() && self.context.converter_ops.is_some();
        if !emit_page_dynamic {
            return Some(Ok(if static_val { t_leveled } else { f_leveled }));
        }

        if let Some((t_out, t_db, t_warns, t_ops)) =
            self.sandbox_expand_page_branch(&t_leveled, place, None)
        {
            if let Some((f_out, f_db, f_warns, f_ops)) = self.sandbox_expand_page_branch(
                &f_leveled,
                place,
                Some((&t_db.page_cond_static, t_db.next_page_val_id)),
            ) {
                let branch_dbs = [&t_db, &f_db];
                if let (Some(macro_diffs), Some(counter_diffs)) = (
                    self.collect_macro_scope_diffs(&branch_dbs),
                    Self::collect_counter_scope_diffs(&self.state.db, &branch_dbs),
                ) {
                    if macro_diffs.is_empty() && counter_diffs.is_empty() {
                        if !self.charge(6, "tylaxpagebranch", place, iter) {
                            return Some(Ok(Vec::new()));
                        }
                        for w in t_warns.into_iter().chain(f_warns) {
                            self.push_warning(w);
                        }
                        self.state.db.sync_page_conds_from(&f_db);
                        if let (Some(then_frag), Some(else_frag)) = (
                            self.merge_and_push_fragment(t_ops, t_out),
                            self.merge_and_push_fragment(f_ops, f_out),
                        ) {
                            let raw = self.emit_op_leveled(
                                ConverterOp::PageBranch {
                                    cond: PageCond::Saved(id),
                                    then_frag,
                                    else_frag,
                                },
                                place,
                            );
                            self.promote_heading_before_dynamic_page_tokens(&raw);
                            return Some(Ok(raw));
                        }
                    } else {
                        let static_idx = if static_val { 0 } else { 1 };
                        if let (Some(prepared_macros), Some(prepared_counters)) = (
                            self.prepare_merged_macros(&macro_diffs, &branch_dbs, &[id]),
                            Self::prepare_merged_counters(
                                &counter_diffs,
                                &branch_dbs,
                                &[id],
                                static_idx,
                            ),
                        ) {
                            let charge_len = (macro_diffs.len() + counter_diffs.len()) * 6 + 6;
                            if !self.charge(charge_len, "tylaxpagebranch", place, iter) {
                                return Some(Ok(Vec::new()));
                            }
                            for w in t_warns.into_iter().chain(f_warns) {
                                self.push_warning(w);
                            }
                            self.state.db.sync_page_conds_from(&f_db);
                            self.install_merged_state(prepared_macros, prepared_counters);
                            let has_output = Self::has_visible_tokens(&t_out)
                                || Self::has_visible_tokens(&f_out);
                            if !has_output {
                                return Some(Ok(Vec::new()));
                            }
                            if let (Some(then_frag), Some(else_frag)) = (
                                self.merge_and_push_fragment(t_ops, t_out),
                                self.merge_and_push_fragment(f_ops, f_out),
                            ) {
                                let raw = self.emit_op_leveled(
                                    ConverterOp::PageBranch {
                                        cond: PageCond::Saved(id),
                                        then_frag,
                                        else_frag,
                                    },
                                    place,
                                );
                                self.promote_heading_before_dynamic_page_tokens(&raw);
                                return Some(Ok(raw));
                            }
                        }
                    }
                }
            }
        }

        self.warn_page_conditional_fallback("tylaxpagebranch");
        Some(Ok(if static_val { t_leveled } else { f_leveled }))
    }

    pub(in crate::core::latex2typst::engine) fn handle_tylaxrawcs(
        &mut self,
        iter: &mut InputStack,
        place: &Place,
    ) -> SpecialMacroResult {
        let (name_tokens, raw_name) = self.read_braced_group_with_raw(iter, place)?;
        let name: String = name_tokens
            .iter()
            .filter_map(|t| match t {
                TexToken::Char(c) => Some(*c),
                _ => None,
            })
            .collect();
        if name.is_empty() {
            iter.push(raw_name, place.clone());
            return None;
        }
        Some(Ok(vec![(
            TexToken::ControlSeq(name),
            Self::raw_page_place(place),
        )]))
    }
}
