//! Dynamic macro trees and layout-time `\ifx` resolution.

use crate::core::latex2typst::engine::db::{
    LeveledTokens, MacroDb, MacroEntry, MergedCounterDiff, MergedMacroDiff, ScopeBinding,
};
use crate::core::latex2typst::engine::expander::Engine;
use crate::core::latex2typst::engine::input::{InputStack, Place, BOUNDARY};
use crate::core::latex2typst::engine::ops::{ConverterOp, ConverterOpTable, PageCond};
use crate::core::latex2typst::engine::page_runtime::branch::PageSandboxOutput;
use crate::core::latex2typst::engine::page_runtime::{
    MAX_PAGE_BRANCH_SANDBOX_DEPTH, MAX_PAGE_BRANCH_SANDBOX_RUNS,
};
use crate::core::latex2typst::engine::primitives::MacroSignature;
use crate::core::latex2typst::engine::token::TexToken;
use crate::core::latex2typst::engine::utils::{self, TokenSource};
use std::sync::Arc;

#[derive(Debug, Clone)]
pub(in crate::core::latex2typst::engine) enum DynamicMacroTree {
    Leaf(Option<Arc<MacroEntry>>),
    Branch {
        cond_id: usize,
        true_arm: Arc<DynamicMacroTree>,
        false_arm: Arc<DynamicMacroTree>,
    },
}

impl DynamicMacroTree {
    pub(in crate::core::latex2typst::engine) fn branch(
        cond_id: usize,
        true_arm: Arc<Self>,
        false_arm: Arc<Self>,
    ) -> Arc<Self> {
        if Arc::ptr_eq(&true_arm, &false_arm) {
            return true_arm;
        }
        match (&*true_arm, &*false_arm) {
            (Self::Leaf(None), Self::Leaf(None)) => return true_arm,
            (Self::Leaf(Some(a)), Self::Leaf(Some(b)))
                if Arc::ptr_eq(a, b) || Engine::same_macro_def(&a.def, &b.def) =>
            {
                return true_arm;
            }
            _ => {}
        }
        Arc::new(Self::Branch {
            cond_id,
            true_arm,
            false_arm,
        })
    }

    pub(in crate::core::latex2typst::engine) fn node_count(&self) -> usize {
        match self {
            Self::Leaf(_) => 1,
            Self::Branch {
                true_arm,
                false_arm,
                ..
            } => 1 + true_arm.node_count() + false_arm.node_count(),
        }
    }

    pub(in crate::core::latex2typst::engine) fn resolve_static(
        &self,
        db: &MacroDb,
    ) -> Option<Arc<MacroEntry>> {
        let mut cur = self;
        loop {
            match cur {
                Self::Leaf(entry) => return entry.as_ref().map(Arc::clone),
                Self::Branch {
                    cond_id,
                    true_arm,
                    false_arm,
                } => {
                    cur = if db.page_cond_static(*cond_id) {
                        true_arm
                    } else {
                        false_arm
                    };
                }
            }
        }
    }

    pub(in crate::core::latex2typst::engine) fn all_simple_bounds(&self) -> Option<(u8, bool)> {
        match self {
            Self::Leaf(None) => Some((0, false)),
            Self::Leaf(Some(entry)) => {
                let MacroSignature::Simple(n) = entry.def.signature else {
                    return None;
                };
                let has_opt = entry.def.default_arg.is_some();
                let mandatory = if has_opt { n.saturating_sub(1) } else { n };
                Some((mandatory, has_opt))
            }
            Self::Branch {
                true_arm,
                false_arm,
                ..
            } => {
                let (m1, o1) = true_arm.all_simple_bounds()?;
                let (m2, o2) = false_arm.all_simple_bounds()?;
                Some((m1.max(m2), o1 || o2))
            }
        }
    }

    pub(in crate::core::latex2typst::engine) fn has_none_leaf(&self) -> bool {
        match self {
            Self::Leaf(entry) => entry.is_none(),
            Self::Branch {
                true_arm,
                false_arm,
                ..
            } => true_arm.has_none_leaf() || false_arm.has_none_leaf(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
enum IfxLeaf {
    Macro {
        signature: MacroSignature,
        body: Vec<TexToken>,
    },
    Undefined {
        name: String,
        count_slot: Option<String>,
    },
    Token(TexToken),
}

#[derive(Debug, Clone)]
enum IfxMeaningTree {
    Leaf(IfxLeaf),
    Branch {
        cond_id: usize,
        true_arm: Box<IfxMeaningTree>,
        false_arm: Box<IfxMeaningTree>,
    },
}

impl Engine {
    fn read_balanced_braced_leveled(input: &mut InputStack, out: &mut LeveledTokens) -> bool {
        let Some(open) = input.next() else {
            return false;
        };
        let open_place = input.place();
        if open != TexToken::BeginGroup {
            input.push(vec![open], open_place);
            return false;
        }
        out.push((open, open_place));
        let mut depth = 1usize;
        while let Some(tok) = input.next() {
            let tok_place = input.place();
            match tok {
                TexToken::BeginGroup => depth += 1,
                TexToken::EndGroup => {
                    depth -= 1;
                    out.push((tok, tok_place));
                    if depth == 0 {
                        return true;
                    }
                    continue;
                }
                _ => {}
            }
            out.push((tok, tok_place));
        }
        false
    }

    fn read_dynamic_macro_raw_args(
        input: &mut InputStack,
        max_mandatory: u8,
        any_optional: bool,
    ) -> Option<(LeveledTokens, bool)> {
        let mut raw_args = Vec::new();
        let mut hit_eof = false;
        if any_optional {
            if let Some((_inner, opt_raw)) = Self::read_balanced_bracket_opt_with_raw(input) {
                raw_args.extend(opt_raw);
            } else if Self::next_significant_token_is_char(input, '[') {
                return None;
            }
        }
        for _ in 0..max_mandatory {
            while matches!(
                input.peek_token(),
                Some(TexToken::Space | TexToken::Comment(_))
            ) {
                let tok = input.next().expect("peek succeeded");
                raw_args.push((tok, input.place()));
            }
            match input.peek_token() {
                None | Some(TexToken::EndGroup) => {
                    hit_eof = true;
                    break;
                }
                Some(TexToken::BeginGroup) => {
                    if !Self::read_balanced_braced_leveled(input, &mut raw_args) {
                        input.push_leveled(raw_args);
                        return None;
                    }
                }
                Some(_) => {
                    let tok = input.next().expect("peek succeeded");
                    raw_args.push((tok, input.place()));
                }
            }
        }
        Some((raw_args, hit_eof))
    }

    fn sandbox_expand_dynamic_macro_tree(
        &mut self,
        name: &str,
        tree: &DynamicMacroTree,
        raw_args: &LeveledTokens,
        hit_eof: bool,
        place: &Place,
        seed_page_state: Option<(&[bool], usize)>,
    ) -> Option<PageSandboxOutput> {
        match tree {
            DynamicMacroTree::Leaf(opt_entry) => {
                if self.state.db.page_branch_sandbox_depth >= MAX_PAGE_BRANCH_SANDBOX_DEPTH
                    || self.context.page_branch_sandboxes_used >= MAX_PAGE_BRANCH_SANDBOX_RUNS
                {
                    return None;
                }
                let arg_tokens: Vec<TexToken> = raw_args.iter().map(|(t, _)| t.clone()).collect();
                if !self.check_page_tokens_safe(
                    &arg_tokens,
                    false,
                    self.context.converter_ops.as_ref(),
                ) {
                    return None;
                }
                let mut sandbox = self.new_page_branch_sandbox(seed_page_state);
                let mut sub_input = InputStack::new(arg_tokens, place.level + 1);
                sub_input.set_at_letter(self.state.at_is_letter);
                let out = match opt_entry {
                    Some(entry) => match sandbox.read_use(&mut sub_input, entry, place, name) {
                        Some((Ok(args), _)) => {
                            sandbox.push_replacement(name, &entry.def, args, place, &mut sub_input);
                            sandbox.expand_input(&mut sub_input, true).into_inner()
                        }
                        Some((Err(_), _)) if hit_eof => {
                            self.context.page_branch_sandboxes_used =
                                sandbox.context.page_branch_sandboxes_used;
                            return Some((
                                Vec::new(),
                                sandbox.state.db,
                                Vec::new(),
                                sandbox.context.converter_ops,
                            ));
                        }
                        _ => return None,
                    },
                    None => {
                        if !sandbox.charge(name.len() + 2, name, place, &mut sub_input) {
                            return None;
                        }
                        let mut out = Vec::with_capacity(1);
                        out.push(TexToken::ControlSeq(name.to_string()));
                        out.extend(sandbox.expand_input(&mut sub_input, true).into_inner());
                        out
                    }
                };
                self.finish_page_sandbox(sandbox, out)
            }
            DynamicMacroTree::Branch {
                cond_id,
                true_arm,
                false_arm,
            } => {
                let (mut t_out, t_db, mut t_warns, t_ops) = self
                    .sandbox_expand_dynamic_macro_tree(
                        name,
                        true_arm,
                        raw_args,
                        hit_eof,
                        place,
                        seed_page_state,
                    )?;
                let (mut f_out, f_db, f_warns, f_ops) = self.sandbox_expand_dynamic_macro_tree(
                    name,
                    false_arm,
                    raw_args,
                    hit_eof,
                    place,
                    Some((&t_db.page_cond_static, t_db.next_page_val_id)),
                )?;
                let branch_dbs = [&t_db, &f_db];
                let macro_diffs = self.collect_macro_scope_diffs(&branch_dbs)?;
                let counter_diffs = Self::collect_counter_scope_diffs(&self.state.db, &branch_dbs)?;
                let prepared_macros =
                    self.prepare_merged_macros(&macro_diffs, &branch_dbs, &[*cond_id])?;
                let static_idx = usize::from(!self.state.db.page_cond_static(*cond_id));
                let prepared_counters = Self::prepare_merged_counters(
                    &counter_diffs,
                    &branch_dbs,
                    &[*cond_id],
                    static_idx,
                )?;
                let mut merged_db = self.state.db.clone();
                merged_db.recording = false;
                merged_db.undo_log.clear();
                merged_db.sync_page_conds_from(&f_db);
                merged_db.apply_merged_state(prepared_macros, prepared_counters);
                let both_ops_empty = t_ops.as_ref().is_none_or(ConverterOpTable::is_empty)
                    && f_ops.as_ref().is_none_or(ConverterOpTable::is_empty);
                let mut branch_ops = self
                    .context
                    .converter_ops
                    .as_mut()
                    .map(ConverterOpTable::new_sandbox);
                let combined_out = if let Some(ref mut ops) = branch_ops {
                    if t_out == f_out && both_ops_empty {
                        if let Some(c) = t_ops {
                            ops.merge_from(c, &mut t_out);
                        }
                        t_out
                    } else {
                        if let Some(c) = t_ops {
                            ops.merge_from(c, &mut t_out);
                        }
                        if let Some(c) = f_ops {
                            ops.merge_from(c, &mut f_out);
                        }
                        let then_frag = ops.push_fragment(
                            crate::core::latex2typst::engine::lexer::detokenize_slice(&t_out),
                        );
                        let else_frag = ops.push_fragment(
                            crate::core::latex2typst::engine::lexer::detokenize_slice(&f_out),
                        );
                        let op_id = ops.push_op(ConverterOp::PageBranch {
                            cond: PageCond::Saved(*cond_id),
                            then_frag,
                            else_frag,
                        });
                        ops.emit_handle_tokens(op_id)
                    }
                } else if t_out == f_out || self.state.db.page_cond_static(*cond_id) {
                    t_out
                } else {
                    f_out
                };
                t_warns.extend(f_warns);
                Some((combined_out, merged_db, t_warns, branch_ops))
            }
        }
    }

    fn collect_single_db_state_diffs(
        &self,
        db: &MacroDb,
    ) -> Option<(Vec<MergedMacroDiff>, Vec<MergedCounterDiff>)> {
        let macro_diffs = self.collect_macro_scope_diffs(&[db])?;
        let counter_diffs = Self::collect_counter_scope_diffs(&self.state.db, &[db])?;
        let mut macro_updates = Vec::with_capacity(macro_diffs.len());
        for (mname, is_global) in &macro_diffs {
            let binding = if *is_global {
                db.scopes.first().and_then(|s| s.get(mname)).cloned()
            } else {
                db.get_binding(mname).cloned()
            };
            macro_updates.push((mname.clone(), *is_global, binding?));
        }
        let counter_updates = counter_diffs
            .iter()
            .map(|(slot, is_global)| {
                let (expr, static_val) = Self::branch_slot_expr_and_val(db, slot, *is_global);
                (slot.clone(), *is_global, static_val, expr)
            })
            .collect();
        Some((macro_updates, counter_updates))
    }

    fn expand_dynamic_macro_static(
        &mut self,
        name: &str,
        tree: &DynamicMacroTree,
        token: &TexToken,
        input: &mut InputStack,
        place: &Place,
        result: &mut Vec<TexToken>,
    ) {
        self.warn_page_conditional_fallback(name);
        if let Some(entry) = tree.resolve_static(&self.state.db) {
            self.expand_macro_entry(name, token, &entry, input, place, result);
        } else if place.doc {
            result.push(token.clone());
        }
    }

    pub(in crate::core::latex2typst::engine) fn expand_dynamic_macro_call(
        &mut self,
        name: &str,
        tree: &DynamicMacroTree,
        token: &TexToken,
        input: &mut InputStack,
        place: &Place,
        result: &mut Vec<TexToken>,
    ) {
        if !self.may_expand(place, Some(name), true, input) {
            if place.doc {
                result.push(token.clone());
            }
            return;
        }
        let Some((max_mandatory, any_optional)) = tree.all_simple_bounds() else {
            self.expand_dynamic_macro_static(name, tree, token, input, place, result);
            return;
        };
        let Some((raw_args, hit_eof)) =
            Self::read_dynamic_macro_raw_args(input, max_mandatory, any_optional)
        else {
            self.expand_dynamic_macro_static(name, tree, token, input, place, result);
            return;
        };
        if let Some((mut out, final_db, warns, child_ops)) =
            self.sandbox_expand_dynamic_macro_tree(name, tree, &raw_args, hit_eof, place, None)
        {
            if let Some((macro_updates, counter_updates)) =
                self.collect_single_db_state_diffs(&final_db)
            {
                let cost = out.len().max(1) + (macro_updates.len() + counter_updates.len()) * 4;
                if !self.charge(cost, name, place, input) {
                    return;
                }
                for w in warns {
                    self.push_warning(w);
                }
                self.state.db.sync_page_conds_from(&final_db);
                self.install_merged_state(macro_updates, counter_updates);
                if let Some(c_ops) = child_ops {
                    if let Some(ref mut ops) = self.context.converter_ops {
                        ops.merge_from(c_ops, &mut out);
                    }
                }
                let raw_place = Self::raw_page_place(place);
                let raw: LeveledTokens = out.into_iter().map(|t| (t, raw_place.clone())).collect();
                self.promote_heading_before_dynamic_page_tokens(&raw);
                input.push_leveled(raw);
                return;
            }
        }
        input.push_leveled(raw_args);
        self.expand_dynamic_macro_static(name, tree, token, input, place, result);
    }

    fn parse_ifx_branch_body(
        &self,
        signature: &MacroSignature,
        tokens: &[TexToken],
    ) -> IfxMeaningTree {
        let stripped: Vec<TexToken> = tokens.iter().filter(|t| **t != BOUNDARY).cloned().collect();
        if let Some((id_str, t_toks, f_toks)) =
            Self::split_single_three_arg_marker(&stripped, "tylaxpagebranch")
        {
            if let Ok(cond_id) = id_str.trim().parse::<usize>() {
                let true_arm = self.parse_ifx_branch_body(signature, &t_toks);
                let false_arm = self.parse_ifx_branch_body(signature, &f_toks);
                return IfxMeaningTree::Branch {
                    cond_id,
                    true_arm: Box::new(true_arm),
                    false_arm: Box::new(false_arm),
                };
            }
        }
        if let Some(name) = Self::split_single_one_arg_marker(&stripped, "tylaxrawcs") {
            let trimmed = name.trim().to_string();
            return IfxMeaningTree::Leaf(IfxLeaf::Undefined {
                count_slot: self.state.db.resolve_count_register(&trimmed),
                name: trimmed,
            });
        }
        IfxMeaningTree::Leaf(IfxLeaf::Macro {
            signature: signature.clone(),
            body: stripped,
        })
    }

    fn dynamic_macro_to_ifx_tree(&self, name: &str, tree: &DynamicMacroTree) -> IfxMeaningTree {
        match tree {
            DynamicMacroTree::Leaf(Some(entry)) => {
                self.parse_ifx_branch_body(&entry.def.signature, entry.def.body.as_slice())
            }
            DynamicMacroTree::Leaf(None) => IfxMeaningTree::Leaf(IfxLeaf::Undefined {
                name: name.to_string(),
                count_slot: None,
            }),
            DynamicMacroTree::Branch {
                cond_id,
                true_arm,
                false_arm,
            } => IfxMeaningTree::Branch {
                cond_id: *cond_id,
                true_arm: Box::new(self.dynamic_macro_to_ifx_tree(name, true_arm)),
                false_arm: Box::new(self.dynamic_macro_to_ifx_tree(name, false_arm)),
            },
        }
    }

    fn ifx_meaning_tree(&self, tok: &TexToken) -> IfxMeaningTree {
        if let TexToken::ControlSeq(name) = tok {
            match self.state.db.get_binding(name) {
                Some(ScopeBinding::Macro(entry)) => {
                    return self
                        .parse_ifx_branch_body(&entry.def.signature, entry.def.body.as_slice());
                }
                Some(ScopeBinding::DynamicMacro(tree)) => {
                    return self.dynamic_macro_to_ifx_tree(name, tree);
                }
                _ => {}
            }
            return IfxMeaningTree::Leaf(IfxLeaf::Undefined {
                name: name.clone(),
                count_slot: self.state.db.resolve_count_register(name),
            });
        }
        IfxMeaningTree::Leaf(IfxLeaf::Token(tok.clone()))
    }

    fn ifx_leaf_eq(a: &IfxLeaf, b: &IfxLeaf) -> bool {
        match (a, b) {
            (
                IfxLeaf::Macro {
                    signature: s1,
                    body: b1,
                },
                IfxLeaf::Macro {
                    signature: s2,
                    body: b2,
                },
            ) => s1 == s2 && b1 == b2,
            (
                IfxLeaf::Undefined {
                    name: n1,
                    count_slot: s1,
                },
                IfxLeaf::Undefined {
                    name: n2,
                    count_slot: s2,
                },
            ) => {
                n1 == n2
                    || matches!(
                        (s1.as_deref(), s2.as_deref()),
                        (Some(c1), Some(c2)) if c1 == c2
                    )
            }
            (IfxLeaf::Token(t1), IfxLeaf::Token(t2)) => t1 == t2,
            _ => false,
        }
    }

    fn eval_ifx_tree_static(t1: &IfxMeaningTree, t2: &IfxMeaningTree, db: &MacroDb) -> bool {
        fn resolve<'a>(mut t: &'a IfxMeaningTree, db: &MacroDb) -> &'a IfxLeaf {
            loop {
                match t {
                    IfxMeaningTree::Leaf(leaf) => return leaf,
                    IfxMeaningTree::Branch {
                        cond_id,
                        true_arm,
                        false_arm,
                    } => {
                        t = if db.page_cond_static(*cond_id) {
                            true_arm
                        } else {
                            false_arm
                        };
                    }
                }
            }
        }
        Self::ifx_leaf_eq(resolve(t1, db), resolve(t2, db))
    }

    fn resolve_ifx_tree<'a>(
        mut tree: &'a IfxMeaningTree,
        env: &[(usize, bool)],
    ) -> &'a IfxMeaningTree {
        while let IfxMeaningTree::Branch {
            cond_id,
            true_arm,
            false_arm,
        } = tree
        {
            if let Some(&(_, known)) = env.iter().rev().find(|&&(id, _)| id == *cond_id) {
                tree = if known { true_arm } else { false_arm };
            } else {
                break;
            }
        }
        tree
    }

    fn build_ifx_typst_cond(
        t1: &IfxMeaningTree,
        t2: &IfxMeaningTree,
        env: &mut Vec<(usize, bool)>,
    ) -> PageCond {
        let t1 = Self::resolve_ifx_tree(t1, env);
        let t2 = Self::resolve_ifx_tree(t2, env);
        if let (IfxMeaningTree::Leaf(l1), IfxMeaningTree::Leaf(l2)) = (t1, t2) {
            return PageCond::Bool(Self::ifx_leaf_eq(l1, l2));
        }
        let cond_id = match (t1, t2) {
            (IfxMeaningTree::Branch { cond_id, .. }, _)
            | (_, IfxMeaningTree::Branch { cond_id, .. }) => *cond_id,
            _ => unreachable!(),
        };
        env.push((cond_id, true));
        let tc = Self::build_ifx_typst_cond(t1, t2, env);
        env.pop();
        env.push((cond_id, false));
        let fc = Self::build_ifx_typst_cond(t1, t2, env);
        env.pop();
        if tc == fc {
            return tc;
        }
        let var = PageCond::Saved(cond_id);
        match (tc.is_static_bool(), fc.is_static_bool()) {
            (Some(true), Some(false)) => var,
            (Some(false), Some(true)) => PageCond::Not(Box::new(var)),
            (Some(true), _) => PageCond::Or(Box::new(var), Box::new(fc)),
            (Some(false), _) => PageCond::And(Box::new(PageCond::Not(Box::new(var))), Box::new(fc)),
            (_, Some(true)) => PageCond::Or(Box::new(PageCond::Not(Box::new(var))), Box::new(tc)),
            (_, Some(false)) => PageCond::And(Box::new(var), Box::new(tc)),
            _ => PageCond::IfThenElse {
                cond_id,
                then_cond: Box::new(tc),
                else_cond: Box::new(fc),
            },
        }
    }

    /// Handle `\ifx` conditional: compares the *next two tokens* for equality.
    pub(in crate::core::latex2typst::engine) fn handle_ifx(
        &mut self,
        iter: &mut InputStack,
        place: &Place,
        emit_sync: bool,
    ) -> Option<Vec<(TexToken, Place)>> {
        utils::skip_spaces_in(iter);
        let tok1 = iter.next()?;
        utils::skip_spaces_in(iter);
        let tok2 = iter.next()?;
        if tok1 == tok2 {
            return Some(self.handle_if_conditional(true, iter));
        }
        let tree1 = self.ifx_meaning_tree(&tok1);
        let tree2 = self.ifx_meaning_tree(&tok2);
        let static_equal = Self::eval_ifx_tree_static(&tree1, &tree2, &self.state.db);
        let has_branch = matches!(tree1, IfxMeaningTree::Branch { .. })
            || matches!(tree2, IfxMeaningTree::Branch { .. });
        if has_branch
            && emit_sync
            && !self.state.db.in_preamble()
            && self.context.converter_ops.is_some()
        {
            let cond = Self::build_ifx_typst_cond(&tree1, &tree2, &mut Vec::new());
            if let Some(static_bool) = cond.is_static_bool() {
                return Some(self.handle_if_conditional(static_bool, iter));
            }
            let (true_branch, false_branch) = Self::collect_if_branches(iter);
            if let Some(raw) = self.lower_dynamic_if_branches(
                "ifx",
                cond,
                static_equal,
                &true_branch,
                &false_branch,
                (iter, place),
            ) {
                return Some(raw);
            }
            self.warn_page_conditional_fallback("ifx");
            return Some(if static_equal {
                true_branch
            } else {
                false_branch
            });
        }
        Some(self.handle_if_conditional(static_equal, iter))
    }
}
