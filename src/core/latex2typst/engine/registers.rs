//! TeX integer registers (`\newcount`, `\countdef`, `\advance`), `\numexpr`, and conditionals.

use super::db::{LeveledTokens, MacroDb};
use super::expander::{Engine, SpecialMacroResult};
use super::input::{InputStack, Place};
use super::numbers;
use super::ops::{ConverterOp, NumberingStyle, PageCmpOp, PageCond};
use super::page_runtime::{PageExpr, MAX_PAGE_EXPR_NODES};
use super::token::TexToken;
use super::utils::TokenSource;

impl Engine {
    pub(in crate::core::latex2typst::engine) fn eval_number_tokens_expr(
        &mut self,
        tokens: Vec<TexToken>,
        place: &Place,
        parent_input: &mut InputStack,
        allow_page_expr: bool,
    ) -> Option<PageExpr> {
        let mut sub_input = InputStack::new(tokens, place.level);
        sub_input.set_at_letter(self.state.at_is_letter);
        let mut max_steps = self.default_number_steps();
        let val = self.read_tex_number_expr_inner(
            &mut sub_input,
            place,
            0,
            &mut max_steps,
            allow_page_expr,
        );
        if sub_input.exceeded {
            parent_input.exceeded = true;
            parent_input.runaway |= sub_input.runaway;
            return None;
        }
        val
    }

    pub(in crate::core::latex2typst::engine) fn eval_full_number_tokens_expr(
        &mut self,
        tokens: Vec<TexToken>,
        place: &Place,
        parent_input: &mut InputStack,
        allow_page_expr: bool,
    ) -> Option<PageExpr> {
        let mut sub_input = InputStack::new(tokens, place.level);
        sub_input.set_at_letter(self.state.at_is_letter);
        let mut max_steps = self.default_number_steps();
        let val = self.read_tex_number_expr_inner(
            &mut sub_input,
            place,
            0,
            &mut max_steps,
            allow_page_expr,
        )?;
        if sub_input.exceeded {
            parent_input.exceeded = true;
            parent_input.runaway |= sub_input.runaway;
            return None;
        }
        while matches!(
            sub_input.peek_token(),
            Some(TexToken::Space | TexToken::Comment(_))
        ) {
            sub_input.next();
        }
        sub_input.peek_token().is_none().then_some(val)
    }

    pub(in crate::core::latex2typst::engine) fn read_reg_control_seq(
        &self,
        iter: &mut InputStack,
        place: &Place,
    ) -> Option<String> {
        while matches!(
            iter.peek_token(),
            Some(TexToken::Space | TexToken::Comment(_))
        ) {
            iter.next();
        }
        match iter.peek_token() {
            Some(TexToken::BeginGroup) => {
                let (inner, _) = self.read_braced_group_with_raw(iter, place)?;
                inner.into_iter().find_map(|t| match t {
                    TexToken::ControlSeq(n) => Some(n),
                    _ => None,
                })
            }
            Some(TexToken::ControlSeq(_)) => match iter.next() {
                Some(TexToken::ControlSeq(n)) => Some(n),
                _ => None,
            },
            _ => None,
        }
    }

    pub(in crate::core::latex2typst::engine) fn handle_newcount(
        &mut self,
        iter: &mut InputStack,
        place: &Place,
    ) {
        if let Some(name) = self.read_reg_control_seq(iter, place) {
            self.state.db.set_count_global(name.clone(), 0);
            self.state.db.bind_count_reg_global(name.clone(), name);
        }
    }

    pub(in crate::core::latex2typst::engine) fn handle_countdef(
        &mut self,
        iter: &mut InputStack,
        is_global: bool,
        place: &Place,
    ) {
        let Some(name) = self.read_reg_control_seq(iter, place) else {
            return;
        };
        while matches!(
            iter.peek_token(),
            Some(TexToken::Space | TexToken::Comment(_))
        ) {
            iter.next();
        }
        if iter.peek_token() == Some(&TexToken::Char('=')) {
            iter.next();
        }
        let Some(idx) = self.read_tex_number(iter, place) else {
            return;
        };
        if iter.exceeded {
            return;
        }
        let slot = format!("count@{}", idx);
        if self.state.db.get_count_slot(&slot).is_none() {
            self.state.db.set_count_global(slot.clone(), 0);
        }
        if is_global {
            self.state.db.bind_count_reg_global(name, slot);
        } else {
            self.state.db.bind_count_reg(name, slot);
        }
    }

    pub(in crate::core::latex2typst::engine) fn snapshot_page_expr_if_needed(
        &mut self,
        expr: PageExpr,
        static_val: i32,
        emit_sync: bool,
        result: &mut Vec<TexToken>,
    ) -> PageExpr {
        if emit_sync && expr.uses_page_var() && self.context.converter_ops.is_some() {
            let id = self.state.db.alloc_page_val_id();
            self.emit_op(ConverterOp::PageSnapshot { id, expr }, result);
            PageExpr::Saved { id, static_val }
        } else {
            expr
        }
    }

    pub(in crate::core::latex2typst::engine) fn handle_count_assign(
        &mut self,
        reg_name: &str,
        iter: &mut InputStack,
        is_global: bool,
        place: &Place,
        emit_sync: bool,
        result: &mut Vec<TexToken>,
    ) {
        while matches!(
            iter.peek_token(),
            Some(TexToken::Space | TexToken::Comment(_))
        ) {
            iter.next();
        }
        if iter.peek_token() == Some(&TexToken::Char('=')) {
            iter.next();
        }
        let counter_opt = reg_name.strip_prefix("c@").map(str::to_string);
        let is_page_counter = counter_opt.as_deref() == Some("page");
        let allow_dynamic = emit_sync && !self.state.db.in_preamble();
        let mut max_steps = self.default_number_steps();
        let Some(expr) =
            self.read_tex_number_expr_inner(iter, place, 0, &mut max_steps, allow_dynamic)
        else {
            return;
        };
        if iter.exceeded {
            return;
        }
        let cur_page = self
            .state
            .db
            .get_count_or_standard_slot("c@page")
            .unwrap_or(1);
        let Some(val) = expr
            .eval_static(cur_page, &self.state.db.page_cond_static)
            .map(numbers::clamp_i32)
        else {
            return;
        };
        if allow_dynamic && expr.is_dynamic() && expr.node_count() <= MAX_PAGE_EXPR_NODES {
            let stored = if is_page_counter {
                expr
            } else {
                self.snapshot_page_expr_if_needed(expr, val, emit_sync, result)
            };
            if is_page_counter {
                if is_global {
                    self.state.db.set_count_global(reg_name.to_string(), val);
                } else {
                    self.state.db.set_count(reg_name.to_string(), val);
                }
            } else if is_global {
                self.state
                    .db
                    .set_count_dynamic_global(reg_name.to_string(), val, stored.clone());
            } else {
                self.state
                    .db
                    .set_count_dynamic(reg_name.to_string(), val, stored.clone());
            }
            if let Some(counter) = counter_opt {
                self.ensure_standard_the_macro(&counter);
                self.emit_counter_sync_expr(emit_sync, &counter, false, &stored, place, result);
                self.maybe_sync_thepage_on_counter(&counter, emit_sync, place, result);
            }
        } else {
            if is_global {
                self.state.db.set_count_global(reg_name.to_string(), val);
            } else {
                self.state.db.set_count(reg_name.to_string(), val);
            }
            if let Some(counter) = counter_opt {
                self.ensure_standard_the_macro(&counter);
                self.emit_counter_sync(emit_sync, &counter, val, false, result);
                self.maybe_sync_thepage_on_counter(&counter, emit_sync, place, result);
            }
        }
    }

    pub(in crate::core::latex2typst::engine) fn handle_numbered_count_assign(
        &mut self,
        iter: &mut InputStack,
        is_global: bool,
        place: &Place,
        emit_sync: bool,
        result: &mut Vec<TexToken>,
    ) {
        let Some(idx) = self.read_tex_number(iter, place) else {
            return;
        };
        if iter.exceeded {
            return;
        }
        let reg_name = format!("count@{}", idx);
        self.handle_count_assign(&reg_name, iter, is_global, place, emit_sync, result);
    }

    pub(in crate::core::latex2typst::engine) fn handle_register_arith(
        &mut self,
        op: &str,
        iter: &mut InputStack,
        is_global: bool,
        place: &Place,
        emit_sync: bool,
        result: &mut Vec<TexToken>,
    ) {
        let mut max_steps = self.default_number_steps();
        loop {
            while matches!(
                iter.peek_token(),
                Some(TexToken::Space | TexToken::Comment(_))
            ) {
                iter.next();
            }
            if !self.expand_for_number(iter, &mut max_steps) {
                break;
            }
        }
        if iter.exceeded {
            return;
        }
        let reg_name = match iter.peek_token() {
            Some(TexToken::ControlSeq(name)) if name == "count" => {
                iter.next();
                let Some(idx) = self.read_tex_number_inner(iter, place, 0, &mut max_steps) else {
                    return;
                };
                format!("count@{}", idx)
            }
            Some(TexToken::ControlSeq(name)) if !self.state.db.has_macro(name) => {
                let Some(slot) = self.state.db.resolve_count_register(name) else {
                    return;
                };
                iter.next();
                slot
            }
            _ => return,
        };

        // Optional case-insensitive `by` keyword
        while matches!(
            iter.peek_token(),
            Some(TexToken::Space | TexToken::Comment(_))
        ) {
            iter.next();
        }
        if matches!(iter.peek_token(), Some(TexToken::Char('b' | 'B'))) {
            let tok_b = iter.next().expect("peek succeeded");
            let place_b = iter.place();
            if matches!(iter.peek_token(), Some(TexToken::Char('y' | 'Y'))) {
                iter.next();
            } else {
                iter.push(vec![tok_b], place_b);
            }
        }

        let counter_opt = reg_name.strip_prefix("c@").map(str::to_string);
        let is_page_counter = counter_opt.as_deref() == Some("page");
        let allow_dynamic = emit_sync && !self.state.db.in_preamble();
        let Some(rhs_expr) =
            self.read_tex_number_expr_inner(iter, place, 0, &mut max_steps, allow_dynamic)
        else {
            return;
        };
        if iter.exceeded {
            return;
        }
        let cur_page = self
            .state
            .db
            .get_count_or_standard_slot("c@page")
            .unwrap_or(1);
        let Some(rhs) = rhs_expr
            .eval_static(cur_page, &self.state.db.page_cond_static)
            .map(numbers::clamp_i32)
        else {
            return;
        };
        let cur_static = self
            .state
            .db
            .get_count_or_standard_slot(&reg_name)
            .unwrap_or(0);
        let rhs_is_dynamic = rhs_expr.is_dynamic();
        let cur_expr = if is_page_counter {
            PageExpr::Page
        } else {
            self.state
                .db
                .get_count_expr_slot(&reg_name)
                .unwrap_or_else(|| PageExpr::Const(i64::from(cur_static)))
        };
        let updated_expr_opt = match op {
            "advance" => Some(cur_expr.add(rhs_expr)),
            "multiply" => Some(cur_expr.mul(rhs_expr)),
            "divide" => cur_expr.div_trunc(rhs_expr),
            _ => return,
        };
        let Some(updated_expr) = updated_expr_opt else {
            return;
        };
        let cur = i64::from(cur_static);
        let rhs64 = i64::from(rhs);
        let updated = match op {
            "advance" => numbers::clamp_i32(cur.saturating_add(rhs64)),
            "multiply" => numbers::clamp_i32(cur.saturating_mul(rhs64)),
            "divide" => {
                if rhs64 != 0 {
                    numbers::clamp_i32(cur / rhs64)
                } else {
                    cur as i32
                }
            }
            _ => return,
        };
        let needs_dynamic_sync = if is_page_counter {
            rhs_is_dynamic || op != "advance"
        } else {
            updated_expr.is_dynamic()
        };
        if allow_dynamic && needs_dynamic_sync && updated_expr.node_count() <= MAX_PAGE_EXPR_NODES {
            let stored = if is_page_counter {
                updated_expr
            } else {
                self.snapshot_page_expr_if_needed(updated_expr, updated, emit_sync, result)
            };
            if is_page_counter {
                if is_global {
                    self.state.db.set_count_global(reg_name.clone(), updated);
                } else {
                    self.state.db.set_count(reg_name.clone(), updated);
                }
            } else if is_global {
                self.state
                    .db
                    .set_count_dynamic_global(reg_name.clone(), updated, stored.clone());
            } else {
                self.state
                    .db
                    .set_count_dynamic(reg_name.clone(), updated, stored.clone());
            }
            if let Some(counter) = counter_opt {
                self.ensure_standard_the_macro(&counter);
                self.emit_counter_sync_expr(emit_sync, &counter, false, &stored, place, result);
                self.maybe_sync_thepage_on_counter(&counter, emit_sync, place, result);
            }
        } else {
            if is_global {
                self.state.db.set_count_global(reg_name.clone(), updated);
            } else {
                self.state.db.set_count(reg_name.clone(), updated);
            }
            if let Some(counter) = counter_opt {
                self.ensure_standard_the_macro(&counter);
                if counter == "page" && op == "advance" {
                    self.emit_counter_add(emit_sync, &counter, rhs, result);
                } else {
                    self.emit_counter_sync(emit_sync, &counter, updated, false, result);
                }
                self.maybe_sync_thepage_on_counter(&counter, emit_sync, place, result);
            }
        }
    }

    pub(in crate::core::latex2typst::engine) fn handle_the(
        &mut self,
        iter: &mut InputStack,
        place: &Place,
        emit_sync: bool,
    ) -> SpecialMacroResult {
        let mut max_steps = self.default_number_steps();
        while self.expand_for_number(iter, &mut max_steps) {}
        if iter.exceeded {
            return Some(Ok(Vec::new()));
        }
        let target_kind = {
            let mut found = None;
            for tok in iter.upcoming_tokens() {
                if matches!(tok.as_ref(), TexToken::Space | TexToken::Comment(_)) {
                    continue;
                }
                if let TexToken::ControlSeq(name) = tok.as_ref() {
                    if name == "numexpr"
                        || name == "count"
                        || (!self.state.db.has_macro(name)
                            && self.state.db.resolve_count_register(name).is_some())
                    {
                        found = Some(name.clone());
                    }
                }
                break;
            }
            found
        };
        let target = target_kind?;
        while matches!(
            iter.peek_token(),
            Some(TexToken::Space | TexToken::Comment(_))
        ) {
            iter.next();
        }
        iter.next();
        let fmt_target = self.state.db.fmt_arg_counter;
        let emit_page_dynamic = emit_sync && !self.state.db.in_preamble();
        let allow_dynamic = fmt_target.is_some() || emit_page_dynamic;
        let (expr, is_page, is_fmt_arg_target) = match target.as_str() {
            "numexpr" => {
                match self.read_numexpr_expr_inner(iter, place, 0, &mut max_steps, allow_dynamic) {
                    Some(e) => {
                        let is_target = fmt_target == Some("footnote") && e == PageExpr::Page;
                        (e, false, is_target)
                    }
                    None => return Some(Ok(Vec::new())),
                }
            }
            "count" => match self.read_tex_number_inner(iter, place, 0, &mut max_steps) {
                Some(idx) => {
                    let slot = format!("count@{}", idx);
                    let e = if allow_dynamic {
                        self.state
                            .db
                            .get_count_expr_slot(&slot)
                            .unwrap_or(PageExpr::Const(0))
                    } else {
                        PageExpr::Const(i64::from(self.state.db.get_count_slot(&slot).unwrap_or(0)))
                    };
                    (e, false, false)
                }
                None => return Some(Ok(Vec::new())),
            },
            reg => {
                if let Some(slot) = self.state.db.resolve_count_register(reg) {
                    let is_page = slot == "c@page";
                    let is_target = fmt_target.is_some_and(|c| {
                        (c == "page" && is_page) || (c == "footnote" && slot == "c@footnote")
                    });
                    let e = if allow_dynamic {
                        if is_page {
                            PageExpr::Page
                        } else {
                            self.state
                                .db
                                .get_count_expr_slot(&slot)
                                .unwrap_or(PageExpr::Const(0))
                        }
                    } else {
                        PageExpr::Const(i64::from(
                            self.state.db.get_count_or_standard_slot(&slot).unwrap_or(0),
                        ))
                    };
                    (e, is_page, is_target)
                } else {
                    (PageExpr::Const(0), false, false)
                }
            }
        };
        let matches_fmt_arg = match fmt_target {
            Some("page") => is_fmt_arg_target || expr == PageExpr::Page,
            Some(_) => is_fmt_arg_target,
            None => false,
        };
        if matches_fmt_arg {
            return Some(Ok(self.emit_op_leveled(
                ConverterOp::PageFormatArg {
                    style: NumberingStyle::Arabic,
                },
                place,
            )));
        }
        if emit_page_dynamic
            && self.context.converter_ops.is_some()
            && (is_page || expr.is_dynamic())
        {
            if is_page || expr == PageExpr::Page {
                return Some(Ok(self.emit_op_leveled(
                    ConverterOp::PageDisplay {
                        style: NumberingStyle::Arabic,
                    },
                    place,
                )));
            }
            return Some(Ok(self.emit_op_leveled(
                ConverterOp::ExprDisplay {
                    style: NumberingStyle::Arabic,
                    expr,
                },
                place,
            )));
        }
        let cur_page = self
            .state
            .db
            .get_count_or_standard_slot("c@page")
            .unwrap_or(1);
        let val = expr
            .eval_static(cur_page, &self.state.db.page_cond_static)
            .map(numbers::clamp_i32)
            .unwrap_or(0);
        let tokens = numbers::int_to_tokens(val);
        if !self.charge(tokens.len(), "the", place, iter) {
            return Some(Ok(Vec::new()));
        }
        Some(Ok(tokens.into_iter().map(|t| (t, place.clone())).collect()))
    }

    pub(in crate::core::latex2typst::engine) fn handle_number_cmd(
        &mut self,
        iter: &mut InputStack,
        place: &Place,
        emit_sync: bool,
    ) -> Vec<(TexToken, Place)> {
        let emit_page_dynamic = emit_sync && !self.state.db.in_preamble();
        let allow_dynamic = self.state.db.fmt_arg_counter.is_some() || emit_page_dynamic;
        let mut max_steps = self.default_number_steps();
        let Some(expr) =
            self.read_tex_number_expr_inner(iter, place, 0, &mut max_steps, allow_dynamic)
        else {
            return Vec::new();
        };
        if iter.exceeded {
            return Vec::new();
        }
        if self.state.db.fmt_arg_counter.is_some() && expr == PageExpr::Page {
            return self.emit_op_leveled(
                ConverterOp::PageFormatArg {
                    style: NumberingStyle::Arabic,
                },
                place,
            );
        }
        if emit_page_dynamic && self.context.converter_ops.is_some() && expr.is_dynamic() {
            if expr == PageExpr::Page {
                return self.emit_op_leveled(
                    ConverterOp::PageDisplay {
                        style: NumberingStyle::Arabic,
                    },
                    place,
                );
            }
            return self.emit_op_leveled(
                ConverterOp::ExprDisplay {
                    style: NumberingStyle::Arabic,
                    expr,
                },
                place,
            );
        }
        let cur_page = self
            .state
            .db
            .get_count_or_standard_slot("c@page")
            .unwrap_or(1);
        let Some(val) = expr
            .eval_static(cur_page, &self.state.db.page_cond_static)
            .map(numbers::clamp_i32)
        else {
            return Vec::new();
        };
        let tokens = numbers::int_to_tokens(val);
        if !self.charge(tokens.len(), "number", place, iter) {
            return Vec::new();
        }
        tokens.into_iter().map(|t| (t, place.clone())).collect()
    }

    pub(in crate::core::latex2typst::engine) fn handle_romannumeral(
        &mut self,
        iter: &mut InputStack,
        place: &Place,
        emit_sync: bool,
    ) -> Vec<(TexToken, Place)> {
        let emit_page_dynamic = emit_sync && !self.state.db.in_preamble();
        let allow_dynamic = self.state.db.fmt_arg_counter.is_some() || emit_page_dynamic;
        let mut max_steps = self.default_number_steps();
        let Some(expr) =
            self.read_tex_number_expr_inner(iter, place, 0, &mut max_steps, allow_dynamic)
        else {
            return Vec::new();
        };
        if iter.exceeded {
            return Vec::new();
        }
        if self.state.db.fmt_arg_counter.is_some() && expr == PageExpr::Page {
            return self.emit_op_leveled(
                ConverterOp::PageFormatArg {
                    style: NumberingStyle::RomanLower,
                },
                place,
            );
        }
        if emit_page_dynamic && self.context.converter_ops.is_some() && expr.is_dynamic() {
            if expr == PageExpr::Page {
                return self.emit_op_leveled(
                    ConverterOp::PageDisplay {
                        style: NumberingStyle::RomanLower,
                    },
                    place,
                );
            }
            return self.emit_op_leveled(
                ConverterOp::ExprDisplay {
                    style: NumberingStyle::RomanLower,
                    expr,
                },
                place,
            );
        }
        let cur_page = self
            .state
            .db
            .get_count_or_standard_slot("c@page")
            .unwrap_or(1);
        let Some(val) = expr
            .eval_static(cur_page, &self.state.db.page_cond_static)
            .map(numbers::clamp_i32)
        else {
            return Vec::new();
        };
        if iter.exceeded {
            return Vec::new();
        }
        let Some(s) = numbers::format_roman(val, false) else {
            self.charge(
                ((val.max(0) / 1000) as usize).max(self.config.max_tokens + 1),
                "romannumeral",
                place,
                iter,
            );
            return Vec::new();
        };
        if !self.charge(s.len(), "romannumeral", place, iter) {
            return Vec::new();
        }
        s.chars()
            .map(|c| (TexToken::Char(c), place.clone()))
            .collect()
    }

    pub(in crate::core::latex2typst::engine) fn should_defer_page_expansion(
        &self,
        iter: &mut InputStack,
        allow_page_expr: bool,
    ) -> bool {
        if !allow_page_expr {
            return false;
        }
        let Some(TexToken::ControlSeq(name)) = iter.peek_token() else {
            return false;
        };
        if self.state.db.has_macro(name) {
            return false;
        }
        matches!(name.as_str(), "thepage" | "arabic" | "number" | "the")
    }

    pub(in crate::core::latex2typst::engine) fn handle_ifnum(
        &mut self,
        iter: &mut InputStack,
        place: &Place,
        emit_sync: bool,
    ) -> Vec<(TexToken, Place)> {
        let emit_page_dynamic = emit_sync && !self.state.db.in_preamble();
        let mut max_steps = self.default_number_steps();
        let lhs =
            self.read_tex_number_expr_inner(iter, place, 0, &mut max_steps, emit_page_dynamic);
        if iter.exceeded {
            return Vec::new();
        }
        loop {
            while matches!(
                iter.peek_token(),
                Some(TexToken::Space | TexToken::Comment(_))
            ) {
                iter.next();
            }
            if !self.expand_for_number(iter, &mut max_steps) {
                break;
            }
        }
        if iter.exceeded {
            return Vec::new();
        }
        let op = match iter.peek_token() {
            Some(TexToken::Char(c @ ('<' | '=' | '>'))) => {
                let c = *c;
                iter.next();
                Some(c)
            }
            _ => None,
        };
        let Some(op) = op else {
            return self.handle_if_conditional(false, iter);
        };
        let rhs =
            self.read_tex_number_expr_inner(iter, place, 0, &mut max_steps, emit_page_dynamic);
        if iter.exceeded {
            return Vec::new();
        }
        let (Some(lhs_expr), Some(rhs_expr)) = (lhs, rhs) else {
            return self.handle_if_conditional(false, iter);
        };

        let cur_page = self
            .state
            .db
            .get_count_or_standard_slot("c@page")
            .unwrap_or(1);
        let static_cond = match (
            lhs_expr.eval_static(cur_page, &self.state.db.page_cond_static),
            rhs_expr.eval_static(cur_page, &self.state.db.page_cond_static),
        ) {
            (Some(l), Some(r)) => match op {
                '<' => l < r,
                '=' => l == r,
                '>' => l > r,
                _ => false,
            },
            _ => false,
        };

        if emit_page_dynamic
            && self.context.converter_ops.is_some()
            && (lhs_expr.has_page() || rhs_expr.has_page())
        {
            let (true_branch, false_branch) = Self::collect_if_branches(iter);
            let cmp_op = match op {
                '<' => PageCmpOp::Lt,
                '=' => PageCmpOp::Eq,
                '>' => PageCmpOp::Gt,
                _ => PageCmpOp::Eq,
            };
            let cond = PageCond::Compare {
                lhs: lhs_expr,
                op: cmp_op,
                rhs: rhs_expr,
            };
            if let Some(raw) = self.lower_dynamic_if_branches(
                "ifnum",
                cond,
                static_cond,
                &true_branch,
                &false_branch,
                (iter, place),
            ) {
                return raw;
            }
            self.warn_page_conditional_fallback("ifnum");
            return if static_cond {
                true_branch
            } else {
                false_branch
            };
        }

        self.handle_if_conditional(static_cond, iter)
    }

    pub(in crate::core::latex2typst::engine) fn handle_ifcase(
        &mut self,
        iter: &mut InputStack,
        place: &Place,
        emit_sync: bool,
    ) -> Vec<(TexToken, Place)> {
        let emit_page_dynamic = emit_sync && !self.state.db.in_preamble();
        let mut max_steps = self.default_number_steps();
        let target_expr =
            self.read_tex_number_expr_inner(iter, place, 0, &mut max_steps, emit_page_dynamic);
        if iter.exceeded {
            return Vec::new();
        }
        let cur_page = self
            .state
            .db
            .get_count_or_standard_slot("c@page")
            .unwrap_or(1);

        if emit_page_dynamic
            && self.context.converter_ops.is_some()
            && target_expr.as_ref().is_some_and(PageExpr::has_page)
        {
            let expr = target_expr.expect("checked has_page");
            let (cases, else_branch) = Self::collect_ifcase_branches(iter);
            let static_target = expr
                .eval_static(cur_page, &self.state.db.page_cond_static)
                .map(numbers::clamp_i32)
                .unwrap_or(-1);
            if cases.len() <= 64 {
                let mut seed = self.state.db.page_cond_static.clone();
                let mut seed_val_id = self.state.db.next_page_val_id;
                let mut expanded_cases = Vec::with_capacity(cases.len());
                let mut branch_warns = Vec::new();
                let mut all_ok = true;
                for branch in &cases {
                    if let Some((toks, db, warns, c_ops)) =
                        self.sandbox_expand_page_branch(branch, place, Some((&seed, seed_val_id)))
                    {
                        seed = db.page_cond_static.clone();
                        seed_val_id = db.next_page_val_id;
                        branch_warns.extend(warns);
                        expanded_cases.push((toks, db, c_ops));
                    } else {
                        all_ok = false;
                        break;
                    }
                }
                let expanded_else = if all_ok {
                    self.sandbox_expand_page_branch(&else_branch, place, Some((&seed, seed_val_id)))
                } else {
                    None
                };
                if let Some((mut else_toks, else_db, else_warns, else_ops)) = expanded_else {
                    branch_warns.extend(else_warns);
                    let mut db_refs: Vec<&MacroDb> =
                        expanded_cases.iter().map(|(_, db, _)| db).collect();
                    db_refs.push(&else_db);
                    if let (Some(macro_diffs), Some(counter_diffs)) = (
                        self.collect_macro_scope_diffs(&db_refs),
                        Self::collect_counter_scope_diffs(&self.state.db, &db_refs),
                    ) {
                        if macro_diffs.is_empty() && counter_diffs.is_empty() {
                            if !self.charge(cases.len() * 12, "ifcase", place, iter) {
                                return Vec::new();
                            }
                            for w in branch_warns {
                                self.push_warning(w);
                            }
                            self.state.db.sync_page_conds_from(&else_db);
                            if let Some(c_ops) = else_ops {
                                if let Some(ref mut ops) = self.context.converter_ops {
                                    ops.merge_from(c_ops, &mut else_toks);
                                }
                            }
                            let mut acc: Vec<TexToken> = else_toks;
                            for (idx, (toks, _, case_ops)) in
                                expanded_cases.into_iter().enumerate().rev()
                            {
                                let then_frag = self
                                    .merge_and_push_fragment(case_ops, toks)
                                    .expect("checked converter_ops");
                                let else_frag = self
                                    .push_converter_fragment(&acc)
                                    .expect("checked converter_ops");
                                let cond = PageCond::Compare {
                                    lhs: expr.clone(),
                                    op: PageCmpOp::Eq,
                                    rhs: PageExpr::Const(idx as i64),
                                };
                                let ops = self
                                    .context
                                    .converter_ops
                                    .as_mut()
                                    .expect("checked converter_ops");
                                let id = ops.push_op(ConverterOp::PageBranch {
                                    cond,
                                    then_frag,
                                    else_frag,
                                });
                                acc = ops.emit_handle_tokens(id);
                            }
                            let raw_place = Self::raw_page_place(place);
                            let raw: LeveledTokens =
                                acc.into_iter().map(|t| (t, raw_place.clone())).collect();
                            self.promote_heading_before_dynamic_page_tokens(&raw);
                            return raw;
                        }
                        if cases.len() <= 16 {
                            let base_id = else_db.page_cond_static.len() + 1;
                            let cond_ids: Vec<usize> = (base_id..base_id + cases.len()).collect();
                            let static_idx =
                                if static_target >= 0 && (static_target as usize) < cases.len() {
                                    static_target as usize
                                } else {
                                    cases.len()
                                };
                            if let (Some(prepared_macros), Some(prepared_counters)) = (
                                self.prepare_merged_macros(&macro_diffs, &db_refs, &cond_ids),
                                Self::prepare_merged_counters(
                                    &counter_diffs,
                                    &db_refs,
                                    &cond_ids,
                                    static_idx,
                                ),
                            ) {
                                let has_output = Self::has_visible_tokens(&else_toks)
                                    || expanded_cases
                                        .iter()
                                        .any(|(toks, _, _)| Self::has_visible_tokens(toks));
                                let charge_len = cases.len() * 10
                                    + (macro_diffs.len() + counter_diffs.len()) * 6
                                    + if has_output { 12 } else { 0 };
                                if !self.charge(charge_len, "ifcase", place, iter) {
                                    return Vec::new();
                                }
                                for w in branch_warns {
                                    self.push_warning(w);
                                }
                                self.state.db.sync_page_conds_from(&else_db);
                                let mut raw = Vec::new();
                                for (idx, &expected_id) in cond_ids.iter().enumerate() {
                                    let static_match = static_target == idx as i32;
                                    let id = self.state.db.alloc_page_cond_id(static_match);
                                    debug_assert_eq!(id, expected_id);
                                    let cond = PageCond::Compare {
                                        lhs: expr.clone(),
                                        op: PageCmpOp::Eq,
                                        rhs: PageExpr::Const(idx as i64),
                                    };
                                    raw.extend(self.emit_op_leveled(
                                        ConverterOp::PageSet { cond_id: id, cond },
                                        place,
                                    ));
                                }
                                self.install_merged_state(prepared_macros, prepared_counters);
                                if has_output {
                                    if let Some(c_ops) = else_ops {
                                        if let Some(ref mut ops) = self.context.converter_ops {
                                            ops.merge_from(c_ops, &mut else_toks);
                                        }
                                    }
                                    let mut acc: Vec<TexToken> = else_toks;
                                    for (idx, (toks, _, case_ops)) in
                                        expanded_cases.into_iter().enumerate().rev()
                                    {
                                        let then_frag = self
                                            .merge_and_push_fragment(case_ops, toks)
                                            .expect("checked converter_ops");
                                        let else_frag = self
                                            .push_converter_fragment(&acc)
                                            .expect("checked converter_ops");
                                        let ops = self
                                            .context
                                            .converter_ops
                                            .as_mut()
                                            .expect("checked converter_ops");
                                        let id = ops.push_op(ConverterOp::PageBranch {
                                            cond: PageCond::Saved(cond_ids[idx]),
                                            then_frag,
                                            else_frag,
                                        });
                                        acc = ops.emit_handle_tokens(id);
                                    }
                                    let raw_place = Self::raw_page_place(place);
                                    raw.extend(acc.into_iter().map(|t| (t, raw_place.clone())));
                                }
                                self.promote_heading_before_dynamic_page_tokens(&raw);
                                return raw;
                            }
                        }
                    }
                }
            }
            self.warn_page_conditional_fallback("ifcase");
            if static_target >= 0 {
                if let Some(branch) = cases.into_iter().nth(static_target as usize) {
                    return branch;
                }
            }
            return else_branch;
        }

        let target = target_expr
            .and_then(|e| e.eval_static(cur_page, &self.state.db.page_cond_static))
            .map(numbers::clamp_i32)
            .unwrap_or(-1);
        let mut branch = Vec::new();
        let mut depth = 1usize;
        let mut case_idx: i32 = 0;
        let mut in_else = false;

        while let Some(token) = iter.next() {
            if let TexToken::ControlSeq(cmd) = &token {
                match cmd.as_str() {
                    "iftrue" | "iffalse" | "ifmmode" | "ifstrequal" | "ifx" | "if" | "ifnum"
                    | "ifdim" | "ifcat" | "ifvoid" | "ifhbox" | "ifvbox" | "ifinner" | "ifcase" => {
                        depth += 1;
                    }
                    "or" if depth == 1 && !in_else => {
                        case_idx = case_idx.saturating_add(1);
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
            let keep = (!in_else && target >= 0 && target == case_idx)
                || (in_else && (target < 0 || target > case_idx));
            if keep {
                branch.push((token, iter.place()));
            }
        }
        branch
    }

    pub(in crate::core::latex2typst::engine) fn expand_for_number(
        &mut self,
        iter: &mut InputStack,
        max_steps: &mut usize,
    ) -> bool {
        self.expand_for_number_impl(iter, max_steps, false)
    }

    pub(in crate::core::latex2typst::engine) fn expand_for_number_impl(
        &mut self,
        iter: &mut InputStack,
        max_steps: &mut usize,
        emit_format_sync: bool,
    ) -> bool {
        if iter.exceeded || *max_steps == 0 || iter.top_is_raw() {
            return false;
        }
        let name = match iter.peek_token() {
            Some(TexToken::ControlSeq(name)) => name.clone(),
            _ => return false,
        };
        if matches!(name.as_str(), "else" | "or" | "fi" | "relax") {
            return false;
        }
        if name == "expandafter" {
            *max_steps -= 1;
            iter.next();
            if !self.expand_after(iter) {
                return false;
            }
            if iter.in_name() {
                return self.finish_open_csname_sync(iter, max_steps);
            }
            return true;
        }
        if name == "csname" {
            *max_steps -= 1;
            iter.next();
            let cs_place = iter.place();
            return self.expand_csname_sync(iter, &cs_place, max_steps);
        }
        if !self.state.db.has_macro(&name) && !self.is_expandable_special(&name) {
            return false;
        }
        *max_steps -= 1;
        let tok = iter.next().expect("peek succeeded");
        let tok_place = iter.place();
        let mut ignored = Vec::new();
        if !self.expand_once_with_sync(&tok, &tok_place, iter, &mut ignored, emit_format_sync) {
            iter.push(vec![tok], tok_place);
            return false;
        }
        true
    }

    pub(in crate::core::latex2typst::engine) fn expand_csname_sync(
        &mut self,
        iter: &mut InputStack,
        place: &Place,
        max_steps: &mut usize,
    ) -> bool {
        let mut cs_name = String::new();
        let mut deepest_place = place.clone();
        let mut closed = false;
        while *max_steps > 0 && !iter.exceeded {
            if matches!(iter.peek_token(), Some(TexToken::ControlSeq(n)) if n == "endcsname") {
                iter.next();
                closed = true;
                break;
            }
            if self.expand_for_number(iter, max_steps) {
                continue;
            }
            let Some(tok) = iter.next() else {
                break;
            };
            *max_steps -= 1;
            deepest_place = deepest_place.join(&iter.place());
            match tok {
                TexToken::Char(c) => cs_name.push(c),
                TexToken::Space => cs_name.push(' '),
                TexToken::ControlSeq(n) => cs_name.push_str(&n),
                _ => {}
            }
        }
        if !closed {
            return false;
        }
        iter.push(vec![TexToken::ControlSeq(cs_name)], deepest_place);
        true
    }

    pub(in crate::core::latex2typst::engine) fn finish_open_csname_sync(
        &mut self,
        iter: &mut InputStack,
        max_steps: &mut usize,
    ) -> bool {
        let mut collected = Vec::new();
        let mut closed = false;
        while *max_steps > 0 && !iter.exceeded && iter.in_name() {
            if matches!(iter.peek_token(), Some(TexToken::ControlSeq(n)) if n == "endcsname") {
                iter.next();
                closed = true;
                break;
            }
            if self.expand_for_number(iter, max_steps) {
                continue;
            }
            let Some(tok) = iter.next() else {
                break;
            };
            *max_steps -= 1;
            collected.push(tok);
        }
        if !closed {
            return false;
        }
        self.finish_name(collected, iter);
        true
    }

    pub(in crate::core::latex2typst::engine) fn consume_one_optional_space(
        &self,
        iter: &mut InputStack,
    ) {
        if matches!(iter.peek_token(), Some(TexToken::Space)) {
            iter.next();
        }
    }

    pub(in crate::core::latex2typst::engine) fn read_tex_number(
        &mut self,
        iter: &mut InputStack,
        place: &Place,
    ) -> Option<i32> {
        let mut max_steps = self.default_number_steps();
        self.read_tex_number_inner(iter, place, 0, &mut max_steps)
    }

    pub(in crate::core::latex2typst::engine) fn read_tex_number_inner(
        &mut self,
        iter: &mut InputStack,
        place: &Place,
        depth: usize,
        max_steps: &mut usize,
    ) -> Option<i32> {
        let expr = self.read_tex_number_expr_inner(iter, place, depth, max_steps, false)?;
        let cur_page = self
            .state
            .db
            .get_count_or_standard_slot("c@page")
            .unwrap_or(1);
        expr.eval_static(cur_page, &self.state.db.page_cond_static)
            .map(numbers::clamp_i32)
    }

    pub(in crate::core::latex2typst::engine) fn read_tex_number_expr_inner(
        &mut self,
        iter: &mut InputStack,
        place: &Place,
        depth: usize,
        max_steps: &mut usize,
        allow_page_expr: bool,
    ) -> Option<PageExpr> {
        if depth > self.config.max_depth || iter.exceeded {
            return None;
        }
        let mut neg = false;
        loop {
            if iter.exceeded {
                return None;
            }
            match iter.peek_token() {
                Some(TexToken::Space | TexToken::Comment(_)) => {
                    iter.next();
                }
                Some(TexToken::Char('+')) => {
                    iter.next();
                }
                Some(TexToken::Char('-')) => {
                    iter.next();
                    neg = !neg;
                }
                Some(TexToken::ControlSeq(_)) => {
                    if self.should_defer_page_expansion(iter, allow_page_expr)
                        || !self.expand_for_number(iter, max_steps)
                    {
                        break;
                    }
                }
                _ => break,
            }
        }
        let unsigned =
            self.read_unsigned_tex_number_expr(iter, place, depth, max_steps, allow_page_expr)?;
        Some(if neg {
            unsigned.neg()
        } else {
            match unsigned {
                PageExpr::Const(v) => PageExpr::Const(i64::from(numbers::clamp_i32(v))),
                other => other,
            }
        })
    }

    fn read_unsigned_tex_number_expr(
        &mut self,
        iter: &mut InputStack,
        place: &Place,
        depth: usize,
        max_steps: &mut usize,
        allow_page_expr: bool,
    ) -> Option<PageExpr> {
        if depth > self.config.max_depth || iter.exceeded {
            return None;
        }
        while !iter.exceeded && *max_steps > 0 {
            if allow_page_expr {
                if let Some(TexToken::ControlSeq(cs)) = iter.peek_token().cloned() {
                    if !self.state.db.has_macro(&cs) {
                        match cs.as_str() {
                            "thepage" if matches!(self.state.db.page_numbering(), "auto" | "1") => {
                                let next_is_digit = {
                                    let mut upcoming = iter.upcoming_tokens();
                                    upcoming.next();
                                    matches!(
                                        upcoming.next().as_deref(),
                                        Some(TexToken::Char(c)) if c.is_ascii_digit()
                                    )
                                };
                                if !next_is_digit {
                                    iter.next();
                                    self.consume_one_optional_space(iter);
                                    return Some(PageExpr::Page);
                                }
                            }
                            "arabic" => {
                                let cs_tok = iter.next().expect("peek succeeded");
                                let cs_place = iter.place();
                                if let Some((content, raw)) =
                                    self.read_braced_group_with_raw(iter, place)
                                {
                                    let next_is_digit = matches!(
                                        iter.peek_token(),
                                        Some(TexToken::Char(c)) if c.is_ascii_digit()
                                    );
                                    if !next_is_digit {
                                        if let Some(ctr) =
                                            self.tokens_to_counter_name(&content, iter, place)
                                        {
                                            if ctr == "page" {
                                                self.consume_one_optional_space(iter);
                                                return Some(PageExpr::Page);
                                            }
                                            if let Some(expr) = self
                                                .state
                                                .db
                                                .get_count_expr_slot(&format!("c@{ctr}"))
                                            {
                                                if expr.is_dynamic() {
                                                    self.consume_one_optional_space(iter);
                                                    return Some(expr);
                                                }
                                            }
                                        }
                                    }
                                    iter.push(raw, place.clone());
                                }
                                iter.push(vec![cs_tok], cs_place);
                            }
                            "number" => {
                                iter.next();
                                let expr = self.read_tex_number_expr_inner(
                                    iter,
                                    place,
                                    depth + 1,
                                    max_steps,
                                    true,
                                )?;
                                let next_is_digit = matches!(
                                    iter.peek_token(),
                                    Some(TexToken::Char(c)) if c.is_ascii_digit()
                                );
                                if expr.has_page() && !next_is_digit {
                                    return Some(expr);
                                }
                                let cur_page = self
                                    .state
                                    .db
                                    .get_count_or_standard_slot("c@page")
                                    .unwrap_or(1);
                                let val = numbers::clamp_i32(
                                    expr.eval_static(cur_page, &self.state.db.page_cond_static)?,
                                );
                                if !next_is_digit {
                                    return Some(PageExpr::Const(i64::from(val)));
                                }
                                iter.push(numbers::int_to_tokens(val), place.clone());
                                break;
                            }
                            "the" => {
                                iter.next();
                                loop {
                                    while matches!(
                                        iter.peek_token(),
                                        Some(TexToken::Space | TexToken::Comment(_))
                                    ) {
                                        iter.next();
                                    }
                                    if !self.expand_for_number(iter, max_steps) {
                                        break;
                                    }
                                }
                                if iter.exceeded {
                                    return None;
                                }
                                let target = match iter.peek_token() {
                                    Some(TexToken::ControlSeq(n)) => n.clone(),
                                    _ => return None,
                                };
                                let expr = match target.as_str() {
                                    "numexpr" => {
                                        iter.next();
                                        self.read_numexpr_expr_inner(
                                            iter,
                                            place,
                                            depth + 1,
                                            max_steps,
                                            true,
                                        )?
                                    }
                                    "count" => {
                                        iter.next();
                                        let idx = self.read_tex_number_inner(
                                            iter,
                                            place,
                                            depth + 1,
                                            max_steps,
                                        )?;
                                        self.state
                                            .db
                                            .get_count_expr_slot(&format!("count@{idx}"))
                                            .unwrap_or(PageExpr::Const(0))
                                    }
                                    reg if !self.state.db.has_macro(reg) => {
                                        let slot = self.state.db.resolve_count_register(reg)?;
                                        iter.next();
                                        let is_fmt_placeholder = match self.state.db.fmt_arg_counter
                                        {
                                            Some("footnote") => slot == "c@footnote",
                                            _ => slot == "c@page",
                                        };
                                        if is_fmt_placeholder {
                                            PageExpr::Page
                                        } else {
                                            self.state
                                                .db
                                                .get_count_expr_slot(&slot)
                                                .unwrap_or(PageExpr::Const(0))
                                        }
                                    }
                                    _ => return None,
                                };
                                let next_is_digit = matches!(
                                    iter.peek_token(),
                                    Some(TexToken::Char(c)) if c.is_ascii_digit()
                                );
                                if expr.has_page() && !next_is_digit {
                                    return Some(expr);
                                }
                                let cur_page = self
                                    .state
                                    .db
                                    .get_count_or_standard_slot("c@page")
                                    .unwrap_or(1);
                                let val = numbers::clamp_i32(
                                    expr.eval_static(cur_page, &self.state.db.page_cond_static)?,
                                );
                                if !next_is_digit {
                                    return Some(PageExpr::Const(i64::from(val)));
                                }
                                iter.push(numbers::int_to_tokens(val), place.clone());
                                break;
                            }
                            _ => {}
                        }
                    }
                }
            }
            if !self.expand_for_number(iter, max_steps) {
                break;
            }
        }
        if iter.exceeded {
            return None;
        }
        match iter.peek_token()? {
            TexToken::ControlSeq(name) if name == "numexpr" => {
                iter.next();
                self.read_numexpr_expr_inner(iter, place, depth + 1, max_steps, allow_page_expr)
            }
            TexToken::ControlSeq(name) if name == "count" => {
                iter.next();
                let idx = self.read_tex_number_inner(iter, place, depth + 1, max_steps)?;
                if allow_page_expr {
                    if let Some(expr) = self.state.db.get_count_expr_slot(&format!("count@{idx}")) {
                        if expr.is_dynamic() {
                            return Some(expr);
                        }
                    }
                }
                Some(PageExpr::Const(i64::from(
                    self.state
                        .db
                        .get_count_slot(&format!("count@{}", idx))
                        .unwrap_or(0),
                )))
            }
            TexToken::ControlSeq(name) if !self.state.db.has_macro(name) => {
                if allow_page_expr {
                    if let Some(slot) = self.state.db.resolve_count_register(name) {
                        let is_fmt_placeholder = match self.state.db.fmt_arg_counter {
                            Some("footnote") => slot == "c@footnote",
                            _ => slot == "c@page",
                        };
                        if is_fmt_placeholder {
                            iter.next();
                            return Some(PageExpr::Page);
                        }
                        if let Some(expr) = self.state.db.get_count_expr_slot(&slot) {
                            if expr.is_dynamic() {
                                iter.next();
                                return Some(expr);
                            }
                        }
                    }
                }
                let val = self.state.db.get_count_or_standard(name)?;
                iter.next();
                Some(PageExpr::Const(i64::from(val)))
            }
            TexToken::Char('\'') => {
                iter.next();
                let val = self.read_radix_digits(iter, 8, max_steps)?;
                self.consume_one_optional_space(iter);
                Some(PageExpr::Const(val))
            }
            TexToken::Char('"') => {
                iter.next();
                let val = self.read_radix_digits(iter, 16, max_steps)?;
                self.consume_one_optional_space(iter);
                Some(PageExpr::Const(val))
            }
            TexToken::Char('`') => {
                iter.next();
                let tok = iter.next()?;
                let code = match tok {
                    TexToken::Char(c) => i64::from(c as u32),
                    TexToken::ControlSeq(s) => i64::from(s.chars().next()? as u32),
                    TexToken::Space => 32,
                    TexToken::BeginGroup => i64::from('{' as u32),
                    TexToken::EndGroup => i64::from('}' as u32),
                    TexToken::MathShift => i64::from('$' as u32),
                    TexToken::AlignTab => i64::from('&' as u32),
                    TexToken::Superscript => i64::from('^' as u32),
                    TexToken::Subscript => i64::from('_' as u32),
                    TexToken::ActiveChar(c) => i64::from(c as u32),
                    _ => return None,
                };
                self.consume_one_optional_space(iter);
                Some(PageExpr::Const(code))
            }
            TexToken::Char(c) if c.is_ascii_digit() => {
                let val = self.read_radix_digits(iter, 10, max_steps)?;
                self.consume_one_optional_space(iter);
                Some(PageExpr::Const(val))
            }
            _ => None,
        }
    }

    fn read_radix_digits(
        &mut self,
        iter: &mut InputStack,
        radix: i64,
        max_steps: &mut usize,
    ) -> Option<i64> {
        let mut val: i64 = 0;
        let mut has_digit = false;
        loop {
            if iter.exceeded {
                return None;
            }
            while self.expand_for_number(iter, max_steps) {}
            if iter.exceeded {
                return None;
            }
            let digit = match iter.peek_token() {
                Some(TexToken::Char(c)) => match (radix, *c) {
                    (8, '0'..='7') => Some(i64::from(*c as u8 - b'0')),
                    (10, '0'..='9') => Some(i64::from(*c as u8 - b'0')),
                    (16, '0'..='9') => Some(i64::from(*c as u8 - b'0')),
                    (16, 'A'..='F') => Some(i64::from(*c as u8 - b'A' + 10)),
                    _ => None,
                },
                _ => None,
            };
            let Some(d) = digit else {
                break;
            };
            iter.next();
            has_digit = true;
            val = val.saturating_mul(radix).saturating_add(d);
        }
        has_digit.then_some(val)
    }

    fn read_numexpr_expr_inner(
        &mut self,
        iter: &mut InputStack,
        place: &Place,
        depth: usize,
        max_steps: &mut usize,
        allow_page_expr: bool,
    ) -> Option<PageExpr> {
        if depth > self.config.max_depth || iter.exceeded {
            return None;
        }
        let val =
            self.parse_numexpr_add_expr(iter, place, depth, false, max_steps, allow_page_expr)?;
        if iter.exceeded {
            return None;
        }
        // Optional trailing `\relax` consumes preceding spaces inside `\numexpr`.
        let has_relax = self.upcoming_non_ws_matches(
            iter,
            |tok| matches!(tok, TexToken::ControlSeq(n) if n == "relax"),
        );
        if has_relax {
            while matches!(
                iter.peek_token(),
                Some(TexToken::Space | TexToken::Comment(_))
            ) {
                iter.next();
            }
            if matches!(iter.peek_token(), Some(TexToken::ControlSeq(n)) if n == "relax") {
                iter.next();
            }
        }
        Some(match val {
            PageExpr::Const(v) => PageExpr::Const(i64::from(numbers::clamp_i32(v))),
            other => other,
        })
    }

    fn upcoming_non_ws_matches<F>(&self, iter: &InputStack, pred: F) -> bool
    where
        F: Fn(&TexToken) -> bool,
    {
        for tok in iter.upcoming_tokens() {
            if matches!(tok.as_ref(), TexToken::Space | TexToken::Comment(_)) {
                continue;
            }
            return pred(tok.as_ref());
        }
        false
    }

    fn advance_numexpr_to_op(
        &mut self,
        iter: &mut InputStack,
        in_parens: bool,
        max_steps: &mut usize,
    ) {
        let should_skip_ws = self.upcoming_non_ws_matches(iter, |tok| match tok {
            TexToken::Char(c) => matches!(c, '+' | '-' | '*' | '/') || (in_parens && *c == ')'),
            TexToken::ControlSeq(name) => {
                !matches!(name.as_str(), "else" | "or" | "fi" | "relax")
                    && (self.state.db.has_macro(name) || self.is_expandable_special(name))
            }
            _ => false,
        });
        if should_skip_ws {
            while matches!(
                iter.peek_token(),
                Some(TexToken::Space | TexToken::Comment(_))
            ) {
                iter.next();
            }
        }
        while self.expand_for_number(iter, max_steps) {}
    }

    fn parse_numexpr_add_expr(
        &mut self,
        iter: &mut InputStack,
        place: &Place,
        depth: usize,
        in_parens: bool,
        max_steps: &mut usize,
        allow_page_expr: bool,
    ) -> Option<PageExpr> {
        let mut acc =
            self.parse_numexpr_mul_expr(iter, place, depth, in_parens, max_steps, allow_page_expr)?;
        loop {
            if iter.exceeded {
                return None;
            }
            self.advance_numexpr_to_op(iter, in_parens, max_steps);
            match iter.peek_token() {
                Some(TexToken::Char('+')) => {
                    iter.next();
                    let rhs = self.parse_numexpr_mul_expr(
                        iter,
                        place,
                        depth,
                        in_parens,
                        max_steps,
                        allow_page_expr,
                    )?;
                    acc = acc.add(rhs);
                }
                Some(TexToken::Char('-')) => {
                    iter.next();
                    let rhs = self.parse_numexpr_mul_expr(
                        iter,
                        place,
                        depth,
                        in_parens,
                        max_steps,
                        allow_page_expr,
                    )?;
                    acc = acc.sub(rhs);
                }
                _ => break,
            }
        }
        Some(acc)
    }

    fn parse_numexpr_mul_expr(
        &mut self,
        iter: &mut InputStack,
        place: &Place,
        depth: usize,
        in_parens: bool,
        max_steps: &mut usize,
        allow_page_expr: bool,
    ) -> Option<PageExpr> {
        let mut acc =
            self.parse_numexpr_factor_expr(iter, place, depth, max_steps, allow_page_expr)?;
        loop {
            if iter.exceeded {
                return None;
            }
            self.advance_numexpr_to_op(iter, in_parens, max_steps);
            match iter.peek_token() {
                Some(TexToken::Char('*')) => {
                    iter.next();
                    let rhs = self.parse_numexpr_factor_expr(
                        iter,
                        place,
                        depth,
                        max_steps,
                        allow_page_expr,
                    )?;
                    acc = acc.mul(rhs);
                }
                Some(TexToken::Char('/')) => {
                    iter.next();
                    let rhs = self.parse_numexpr_factor_expr(
                        iter,
                        place,
                        depth,
                        max_steps,
                        allow_page_expr,
                    )?;
                    acc = acc.div_round(rhs)?;
                }
                _ => break,
            }
        }
        Some(acc)
    }

    fn parse_numexpr_factor_expr(
        &mut self,
        iter: &mut InputStack,
        place: &Place,
        depth: usize,
        max_steps: &mut usize,
        allow_page_expr: bool,
    ) -> Option<PageExpr> {
        if depth > self.config.max_depth || iter.exceeded {
            return None;
        }
        let mut neg = false;
        loop {
            if iter.exceeded {
                return None;
            }
            match iter.peek_token() {
                Some(TexToken::Space | TexToken::Comment(_)) => {
                    iter.next();
                }
                Some(TexToken::Char('+')) => {
                    iter.next();
                }
                Some(TexToken::Char('-')) => {
                    iter.next();
                    neg = !neg;
                }
                Some(TexToken::ControlSeq(_)) => {
                    if self.should_defer_page_expansion(iter, allow_page_expr)
                        || !self.expand_for_number(iter, max_steps)
                    {
                        break;
                    }
                }
                _ => break,
            }
        }
        let val = if iter.peek_token() == Some(&TexToken::Char('(')) {
            iter.next();
            let inner = self.parse_numexpr_add_expr(
                iter,
                place,
                depth + 1,
                true,
                max_steps,
                allow_page_expr,
            )?;
            loop {
                while matches!(
                    iter.peek_token(),
                    Some(TexToken::Space | TexToken::Comment(_))
                ) {
                    iter.next();
                }
                if !self.expand_for_number(iter, max_steps) {
                    break;
                }
            }
            if iter.peek_token() == Some(&TexToken::Char(')')) {
                iter.next();
            } else {
                return None;
            }
            inner
        } else {
            self.read_unsigned_tex_number_expr(iter, place, depth + 1, max_steps, allow_page_expr)?
        };
        Some(if neg {
            val.neg()
        } else {
            match val {
                PageExpr::Const(v) => PageExpr::Const(i64::from(numbers::clamp_i32(v))),
                other => other,
            }
        })
    }
}
