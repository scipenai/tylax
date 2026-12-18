//! Layout-time page expression AST, dynamic macro branches, and execution budgets.

pub(super) mod branch;
pub(super) mod dynamic_macro;

use super::numbers;

/// Maximum recursive nesting of layout-time page-conditional sandboxes
/// (`branch::sandbox_expand_page_branch` and `dynamic_macro::sandbox_expand_dynamic_macro_tree`).
pub(in crate::core::latex2typst::engine) const MAX_PAGE_BRANCH_SANDBOX_DEPTH: usize = 16;

/// Maximum total sandbox expansions permitted within a single engine run
/// (`ExpansionContext::page_branch_sandboxes_used`).
pub(in crate::core::latex2typst::engine) const MAX_PAGE_BRANCH_SANDBOX_RUNS: usize = 256;

/// Maximum AST nodes retained in a symbolic [`PageExpr`] before register/counter
/// storage degrades to static evaluation (`registers.rs`, `counters.rs`).
pub(in crate::core::latex2typst::engine) const MAX_PAGE_EXPR_NODES: usize = 64;

/// Maximum decision-tree nodes retained for a `DynamicMacroTree` before falling
/// back to static evaluation (`branch.rs`).
pub(in crate::core::latex2typst::engine) const MAX_DYNAMIC_MACRO_NODES: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PageExpr {
    Const(i64),
    Page,
    Saved {
        id: usize,
        static_val: i32,
    },
    Cond {
        cond_id: usize,
        then_expr: Box<PageExpr>,
        else_expr: Box<PageExpr>,
    },
    Neg(Box<PageExpr>),
    Add(Box<PageExpr>, Box<PageExpr>),
    Sub(Box<PageExpr>, Box<PageExpr>),
    Mul(Box<PageExpr>, Box<PageExpr>),
    DivRound(Box<PageExpr>, Box<PageExpr>),
    DivTrunc(Box<PageExpr>, Box<PageExpr>),
}

pub(in crate::core::latex2typst::engine) fn page_cond_static_at(conds: &[bool], id: usize) -> bool {
    id.checked_sub(1)
        .and_then(|idx| conds.get(idx).copied())
        .unwrap_or(false)
}

impl PageExpr {
    pub(in crate::core::latex2typst::engine) fn cond(
        cond_id: usize,
        then_expr: Self,
        else_expr: Self,
    ) -> Self {
        if then_expr == else_expr {
            then_expr
        } else {
            Self::Cond {
                cond_id,
                then_expr: Box::new(then_expr),
                else_expr: Box::new(else_expr),
            }
        }
    }

    pub(in crate::core::latex2typst::engine) fn is_dynamic(&self) -> bool {
        match self {
            Self::Const(_) => false,
            Self::Page | Self::Saved { .. } | Self::Cond { .. } => true,
            Self::Neg(a) => a.is_dynamic(),
            Self::Add(a, b)
            | Self::Sub(a, b)
            | Self::Mul(a, b)
            | Self::DivRound(a, b)
            | Self::DivTrunc(a, b) => a.is_dynamic() || b.is_dynamic(),
        }
    }

    pub(in crate::core::latex2typst::engine) fn has_page(&self) -> bool {
        self.is_dynamic()
    }

    pub(in crate::core::latex2typst::engine) fn node_count(&self) -> usize {
        match self {
            Self::Const(_) | Self::Page | Self::Saved { .. } => 1,
            Self::Cond {
                then_expr,
                else_expr,
                ..
            } => 1 + then_expr.node_count() + else_expr.node_count(),
            Self::Neg(a) => 1 + a.node_count(),
            Self::Add(a, b)
            | Self::Sub(a, b)
            | Self::Mul(a, b)
            | Self::DivRound(a, b)
            | Self::DivTrunc(a, b) => 1 + a.node_count() + b.node_count(),
        }
    }

    pub(in crate::core::latex2typst::engine) fn may_be_non_positive(&self) -> bool {
        match self {
            Self::Const(v) => *v <= 0,
            Self::Page | Self::Saved { .. } | Self::Neg(_) | Self::Sub(_, _) => true,
            Self::Cond {
                then_expr,
                else_expr,
                ..
            } => then_expr.may_be_non_positive() || else_expr.may_be_non_positive(),
            Self::Add(a, b) | Self::Mul(a, b) | Self::DivRound(a, b) | Self::DivTrunc(a, b) => {
                a.may_be_non_positive() || b.may_be_non_positive()
            }
        }
    }

    pub(in crate::core::latex2typst::engine) fn may_be_negative(&self) -> bool {
        match self {
            Self::Const(v) => *v < 0,
            Self::Page | Self::Saved { .. } | Self::Neg(_) | Self::Sub(_, _) => true,
            Self::Cond {
                then_expr,
                else_expr,
                ..
            } => then_expr.may_be_negative() || else_expr.may_be_negative(),
            Self::Add(a, b) | Self::Mul(a, b) | Self::DivRound(a, b) | Self::DivTrunc(a, b) => {
                a.may_be_negative() || b.may_be_negative()
            }
        }
    }

    pub(in crate::core::latex2typst::engine) fn eval_static(
        &self,
        page_val: i32,
        page_cond_static: &[bool],
    ) -> Option<i64> {
        let v = match self {
            Self::Const(c) => *c,
            Self::Page => i64::from(page_val),
            Self::Saved { static_val, .. } => i64::from(*static_val),
            Self::Cond {
                cond_id,
                then_expr,
                else_expr,
            } => {
                if page_cond_static_at(page_cond_static, *cond_id) {
                    then_expr.eval_static(page_val, page_cond_static)?
                } else {
                    else_expr.eval_static(page_val, page_cond_static)?
                }
            }
            Self::Neg(a) => -a.eval_static(page_val, page_cond_static)?,
            Self::Add(a, b) => a
                .eval_static(page_val, page_cond_static)?
                .saturating_add(b.eval_static(page_val, page_cond_static)?),
            Self::Sub(a, b) => a
                .eval_static(page_val, page_cond_static)?
                .saturating_sub(b.eval_static(page_val, page_cond_static)?),
            Self::Mul(a, b) => a
                .eval_static(page_val, page_cond_static)?
                .saturating_mul(b.eval_static(page_val, page_cond_static)?),
            Self::DivRound(a, b) => numbers::etex_div_round(
                a.eval_static(page_val, page_cond_static)?,
                b.eval_static(page_val, page_cond_static)?,
            )?,
            Self::DivTrunc(a, b) => {
                let lv = a.eval_static(page_val, page_cond_static)?;
                let rv = b.eval_static(page_val, page_cond_static)?;
                if rv != 0 {
                    lv / rv
                } else {
                    lv
                }
            }
        };
        Some(i64::from(numbers::clamp_i32(v)))
    }

    pub(in crate::core::latex2typst::engine) fn neg(self) -> Self {
        match self {
            Self::Const(c) => Self::Const(i64::from(numbers::clamp_i32(-c))),
            Self::Cond {
                cond_id,
                then_expr,
                else_expr,
            } => Self::cond(cond_id, then_expr.neg(), else_expr.neg()),
            other => Self::Neg(Box::new(other)),
        }
    }

    pub(in crate::core::latex2typst::engine) fn add(self, rhs: Self) -> Self {
        match (self, rhs) {
            (Self::Const(a), Self::Const(b)) => {
                Self::Const(i64::from(numbers::clamp_i32(a.saturating_add(b))))
            }
            (
                Self::Cond {
                    cond_id,
                    then_expr,
                    else_expr,
                },
                Self::Const(b),
            ) => Self::cond(
                cond_id,
                then_expr.add(Self::Const(b)),
                else_expr.add(Self::Const(b)),
            ),
            (
                Self::Const(a),
                Self::Cond {
                    cond_id,
                    then_expr,
                    else_expr,
                },
            ) => Self::cond(
                cond_id,
                Self::Const(a).add(*then_expr),
                Self::Const(a).add(*else_expr),
            ),
            (a, b) => Self::Add(Box::new(a), Box::new(b)),
        }
    }

    pub(in crate::core::latex2typst::engine) fn sub(self, rhs: Self) -> Self {
        match (self, rhs) {
            (Self::Const(a), Self::Const(b)) => {
                Self::Const(i64::from(numbers::clamp_i32(a.saturating_sub(b))))
            }
            (
                Self::Cond {
                    cond_id,
                    then_expr,
                    else_expr,
                },
                Self::Const(b),
            ) => Self::cond(
                cond_id,
                then_expr.sub(Self::Const(b)),
                else_expr.sub(Self::Const(b)),
            ),
            (
                Self::Const(a),
                Self::Cond {
                    cond_id,
                    then_expr,
                    else_expr,
                },
            ) => Self::cond(
                cond_id,
                Self::Const(a).sub(*then_expr),
                Self::Const(a).sub(*else_expr),
            ),
            (a, b) => Self::Sub(Box::new(a), Box::new(b)),
        }
    }

    pub(in crate::core::latex2typst::engine) fn mul(self, rhs: Self) -> Self {
        match (self, rhs) {
            (Self::Const(a), Self::Const(b)) => {
                Self::Const(i64::from(numbers::clamp_i32(a.saturating_mul(b))))
            }
            (
                Self::Cond {
                    cond_id,
                    then_expr,
                    else_expr,
                },
                Self::Const(b),
            ) => Self::cond(
                cond_id,
                then_expr.mul(Self::Const(b)),
                else_expr.mul(Self::Const(b)),
            ),
            (
                Self::Const(a),
                Self::Cond {
                    cond_id,
                    then_expr,
                    else_expr,
                },
            ) => Self::cond(
                cond_id,
                Self::Const(a).mul(*then_expr),
                Self::Const(a).mul(*else_expr),
            ),
            (a, b) => Self::Mul(Box::new(a), Box::new(b)),
        }
    }

    pub(in crate::core::latex2typst::engine) fn div_round(self, rhs: Self) -> Option<Self> {
        match (self, rhs) {
            (Self::Const(a), Self::Const(b)) => Some(Self::Const(i64::from(numbers::clamp_i32(
                numbers::etex_div_round(a, b)?,
            )))),
            (
                Self::Cond {
                    cond_id,
                    then_expr,
                    else_expr,
                },
                Self::Const(b),
            ) => Some(Self::cond(
                cond_id,
                then_expr.div_round(Self::Const(b))?,
                else_expr.div_round(Self::Const(b))?,
            )),
            (
                Self::Const(a),
                Self::Cond {
                    cond_id,
                    then_expr,
                    else_expr,
                },
            ) => Some(Self::cond(
                cond_id,
                Self::Const(a).div_round(*then_expr)?,
                Self::Const(a).div_round(*else_expr)?,
            )),
            (a, b) => Some(Self::DivRound(Box::new(a), Box::new(b))),
        }
    }

    pub(in crate::core::latex2typst::engine) fn div_trunc(self, rhs: Self) -> Option<Self> {
        match (self, rhs) {
            (Self::Const(a), Self::Const(b)) => {
                let v = if b != 0 { a / b } else { a };
                Some(Self::Const(i64::from(numbers::clamp_i32(v))))
            }
            (
                Self::Cond {
                    cond_id,
                    then_expr,
                    else_expr,
                },
                Self::Const(b),
            ) => Some(Self::cond(
                cond_id,
                then_expr.div_trunc(Self::Const(b))?,
                else_expr.div_trunc(Self::Const(b))?,
            )),
            (
                Self::Const(a),
                Self::Cond {
                    cond_id,
                    then_expr,
                    else_expr,
                },
            ) => Some(Self::cond(
                cond_id,
                Self::Const(a).div_trunc(*then_expr)?,
                Self::Const(a).div_trunc(*else_expr)?,
            )),
            (a, b) => Some(Self::DivTrunc(Box::new(a), Box::new(b))),
        }
    }

    pub(crate) fn uses_page_var(&self) -> bool {
        match self {
            Self::Const(_) | Self::Saved { .. } => false,
            Self::Page => true,
            Self::Cond {
                then_expr,
                else_expr,
                ..
            } => then_expr.uses_page_var() || else_expr.uses_page_var(),
            Self::Neg(a) => a.uses_page_var(),
            Self::Add(a, b)
            | Self::Sub(a, b)
            | Self::Mul(a, b)
            | Self::DivRound(a, b)
            | Self::DivTrunc(a, b) => a.uses_page_var() || b.uses_page_var(),
        }
    }

    pub(crate) fn to_typst_at(&self, state_loc: &str) -> String {
        match self {
            Self::Const(n) => {
                if *n < 0 {
                    format!("({n})")
                } else {
                    n.to_string()
                }
            }
            Self::Page => "p".to_string(),
            Self::Saved { id, .. } => format!("state(\"_tylax_pv_{id}\", 0).{state_loc}"),
            Self::Cond {
                cond_id,
                then_expr,
                else_expr,
            } => format!(
                "(if state(\"_tylax_pc_{cond_id}\", false).{state_loc} {{ {} }} else {{ {} }})",
                then_expr.to_typst_at(state_loc),
                else_expr.to_typst_at(state_loc)
            ),
            Self::Neg(a) => format!("(-({}))", a.to_typst_at(state_loc)),
            Self::Add(a, b) => format!(
                "({} + {})",
                a.to_typst_at(state_loc),
                b.to_typst_at(state_loc)
            ),
            Self::Sub(a, b) => format!(
                "({} - {})",
                a.to_typst_at(state_loc),
                b.to_typst_at(state_loc)
            ),
            Self::Mul(a, b) => format!(
                "({} * {})",
                a.to_typst_at(state_loc),
                b.to_typst_at(state_loc)
            ),
            Self::DivRound(a, b) => format!(
                "_tylax_div({}, {})",
                a.to_typst_at(state_loc),
                b.to_typst_at(state_loc)
            ),
            Self::DivTrunc(a, b) => {
                let lhs = a.to_typst_at(state_loc);
                let rhs = b.to_typst_at(state_loc);
                format!("(if ({rhs}) != 0 {{ calc.trunc(({lhs}) / ({rhs})) }} else {{ ({lhs}) }})")
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{PageExpr, MAX_PAGE_EXPR_NODES};
    use crate::core::latex2typst::engine::expand_latex_for_converter;
    use crate::core::latex2typst::engine::ops::ConverterOp;

    #[test]
    fn test_page_expr_to_typst_at_and_uses_page_var() {
        let constant = PageExpr::Const(-3);
        assert!(!constant.uses_page_var());
        assert_eq!(constant.to_typst_at("get()"), "(-3)");

        let static_cond = PageExpr::cond(2, PageExpr::Const(1), PageExpr::Const(4));
        assert!(!static_cond.uses_page_var());
        assert_eq!(
            static_cond.to_typst_at("at(_loc)"),
            "(if state(\"_tylax_pc_2\", false).at(_loc) { 1 } else { 4 })"
        );

        let saved_expr = PageExpr::Saved {
            id: 7,
            static_val: 2,
        };
        assert!(!saved_expr.uses_page_var());
        assert_eq!(
            saved_expr.to_typst_at("get()"),
            "state(\"_tylax_pv_7\", 0).get()"
        );
        assert_eq!(
            saved_expr.to_typst_at("at(_loc)"),
            "state(\"_tylax_pv_7\", 0).at(_loc)"
        );

        let expr = PageExpr::Cond {
            cond_id: 1,
            then_expr: Box::new(PageExpr::Add(
                Box::new(PageExpr::Page),
                Box::new(PageExpr::Neg(Box::new(PageExpr::Const(2)))),
            )),
            else_expr: Box::new(PageExpr::DivTrunc(
                Box::new(PageExpr::DivRound(
                    Box::new(PageExpr::Mul(
                        Box::new(PageExpr::Sub(
                            Box::new(PageExpr::Page),
                            Box::new(PageExpr::Const(1)),
                        )),
                        Box::new(PageExpr::Const(3)),
                    )),
                    Box::new(PageExpr::Const(2)),
                )),
                Box::new(PageExpr::Const(5)),
            )),
        };
        assert!(expr.uses_page_var());
        assert_eq!(
            expr.to_typst_at("get()"),
            "(if state(\"_tylax_pc_1\", false).get() { (p + (-(2))) } else { (if (5) != 0 { calc.trunc((_tylax_div(((p - 1) * 3), 2)) / (5)) } else { (_tylax_div(((p - 1) * 3), 2)) }) })"
        );
    }

    #[test]
    fn test_max_page_expr_nodes_cap_enforced_through_engine() {
        let mut expr = PageExpr::Page;
        for _ in 0..MAX_PAGE_EXPR_NODES {
            expr = expr.add(PageExpr::Page);
        }
        assert!(expr.node_count() > MAX_PAGE_EXPR_NODES);

        // A single `\numexpr` summing `33` copies of `\value{page}` builds 65 AST nodes
        // (> `MAX_PAGE_EXPR_NODES` == 64), verifying the cap before counter storage/sync.
        let terms = vec!["\\value{page}"; (MAX_PAGE_EXPR_NODES / 2) + 1];
        let expr_src = terms.join("+");
        let doc = format!(
            "\\documentclass{{article}}\n\\begin{{document}}\n\\setcounter{{section}}{{\\numexpr {expr_src}\\relax}}\n\\end{{document}}\n"
        );

        let expansion = expand_latex_for_converter(&doc, false);
        assert!(
            expansion
                .ops
                .iter()
                .all(|op| !matches!(op, ConverterOp::SyncCounterExpr { counter, .. } if counter == "section")),
            "oversized PageExpr (> MAX_PAGE_EXPR_NODES) should degrade to static sync"
        );
        assert!(
            expansion
                .ops
                .iter()
                .any(|op| matches!(op, ConverterOp::CounterUpdate { counter, .. } if counter == "section")),
            "expected static CounterUpdate fallback after exceeding MAX_PAGE_EXPR_NODES"
        );
    }
}
