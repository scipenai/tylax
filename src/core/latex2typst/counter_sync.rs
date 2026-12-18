//! Counter, enum, theorem, and dynamic page synchronization state & Typst emitters.

use mitex_parser::syntax::CmdItem;
use std::collections::{HashMap, HashSet};
use std::fmt::Write;

use super::context::{ConversionMode, LatexConverter};
use super::engine::ops::{
    ConverterOp, ConverterOpTable, CounterFormatTarget, CounterOpKind, DisplaySpec, DisplayTarget,
    FragmentId, NumberingStyle, ResolvedRefTarget,
};
use super::engine::{format_alph, format_fnsymbol, format_roman, CounterSyncKind};
use super::utils::sanitize_label;
use crate::features::refs::label_to_typst;

/// Counter update operation communicated from the macro engine to Typst sync.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CounterUpdateOp {
    Set(i32),
    Step(i32),
    Add(i32),
}

impl CounterUpdateOp {
    pub(crate) fn value(self) -> i32 {
        match self {
            Self::Set(v) | Self::Step(v) | Self::Add(v) => v,
        }
    }
}

/// Active `enumerate` nesting state in Typst output.
#[derive(Debug, Clone, Copy)]
pub(crate) struct EnumLevelState {
    pub(crate) level: u8,
    pub(crate) typst_next: i32,
    pub(crate) override_current: Option<i32>,
    pub(crate) force_explicit_number: bool,
}

/// Location at which layout-time Typst page expressions are evaluated.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) enum EvaluationPoint {
    #[default]
    Here,
    AtLabel(String),
}

/// Active LaTeX `\thefootnote` format: a built-in style or a custom Typst numbering closure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum FootnoteFormat {
    Style(NumberingStyle),
    CustomBody(String),
}

impl Default for FootnoteFormat {
    fn default() -> Self {
        Self::Style(NumberingStyle::Arabic)
    }
}

impl FootnoteFormat {
    pub(crate) fn typst_numbering_arg(&self) -> Option<String> {
        match self {
            Self::Style(NumberingStyle::Auto | NumberingStyle::Arabic) => None,
            Self::Style(s) => Some(format!("\"{}\"", s.to_typst_str())),
            Self::CustomBody(closure) => Some(closure.clone()),
        }
    }

    pub(crate) fn format_value_expr(&self, val_expr: &str, in_document_mode: bool) -> String {
        match self {
            Self::Style(style) => {
                if in_document_mode {
                    let fmt = match style {
                        NumberingStyle::Auto | NumberingStyle::Arabic => "1",
                        _ => style.to_typst_str(),
                    };
                    format!("_tylax_fmt_v({val_expr}, \"{fmt}\")")
                } else {
                    match style {
                        NumberingStyle::Auto | NumberingStyle::Arabic => {
                            format!(
                                "if ({val_expr}) < 0 {{ \"-\" + str(-({val_expr})) }} else {{ str({val_expr}) }}"
                            )
                        }
                        _ => {
                            let fmt = style.to_typst_str();
                            format!(
                                "if ({val_expr}) > 0 {{ numbering(\"{fmt}\", {val_expr}) }} else {{ \"\" }}"
                            )
                        }
                    }
                }
            }
            Self::CustomBody(closure) => format!("({closure})({val_expr})"),
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) enum PendingFootnotetextSpec {
    ExplicitFragment(FragmentId),
    RawOptional {
        num: String,
        is_typst_content: bool,
    },
    DynamicExpr {
        expr: String,
        format: FootnoteFormat,
    },
    SignedCounter {
        value: i32,
        format: FootnoteFormat,
    },
    Normal {
        format: FootnoteFormat,
    },
}

#[derive(Debug, Clone)]
pub(crate) struct PendingFootnotetext {
    pub(crate) spec: PendingFootnotetextSpec,
}

/// Converter-side counter, list, theorem, and dynamic page synchronization state.
#[derive(Debug, Clone)]
pub(crate) struct CounterSyncState {
    /// Typed side-table produced by the macro engine for the current conversion.
    pub(crate) ops: ConverterOpTable,
    /// Current Typst page-evaluation point (`Here` in normal body, `AtLabel` inside `RefAnchor`).
    pub(crate) eval_point: EvaluationPoint,
    /// Counter updates emitted inside the preamble before `\begin{document}`
    /// (flushed at the top of the Typst document body).
    pub(crate) preamble_counter_updates: Vec<(String, CounterUpdateOp)>,
    /// Open `enumerate` list nesting stack for syncing explicit item numbers.
    pub(crate) enum_levels: Vec<EnumLevelState>,
    /// Labels backed by synthetic `#metadata((tylax-ref*: ...))` anchors, which do
    /// not insert a Typst supplement and therefore must keep surrounding prose words.
    pub(crate) synthetic_ref_labels: HashSet<String>,
    /// Explicit `secnumdepth` override (if set by the LaTeX document).
    pub(crate) secnumdepth: Option<i32>,
    /// Signed heading counter tracker (`[chapter/sec, ...]`) for handling `<= 0` numbers.
    pub(crate) signed_heading_counters: [i32; 5],
    /// Deferred `#counter(heading).update(...)` emitted after a non-positive heading's label.
    pub(crate) pending_heading_counter_sync: Option<(usize, u32)>,
    /// Whether `\appendix` has been seen in the current document.
    pub(crate) in_appendix: bool,
    /// Active signed equation counter when non-positive (`None` when > 0 / default).
    pub(crate) signed_equation_counter: Option<i32>,
    /// Whether the previous equation used an explicit non-positive override and needs counter reset.
    pub(crate) pending_equation_counter_reset: bool,
    /// Active signed figure counter when non-positive.
    pub(crate) signed_figure_counter: Option<i32>,
    /// Whether the previous figure used an explicit non-positive override and needs counter reset.
    pub(crate) pending_figure_counter_reset: bool,
    /// Active signed table counter when non-positive.
    pub(crate) signed_table_counter: Option<i32>,
    /// Whether the previous table used an explicit non-positive override and needs counter reset.
    pub(crate) pending_table_counter_reset: bool,
    /// Whether the active document class uses two-sided page breaks (`book`/`memoir`/`[twoside]`).
    pub(crate) is_twoside: bool,
    /// Whether the document contains any nested `enumerate` environment (`level > 0`).
    pub(crate) has_nested_enumerate: bool,
    /// Signed LaTeX `footnote` counter tracker when negative (`None` once positive).
    pub(crate) signed_footnote_counter: Option<i32>,
    /// Active LaTeX `\thefootnote` format in body text.
    pub(crate) footnote_format: FootnoteFormat,
    /// Current nesting depth inside top-level `\footnote` / `\footnotetext`.
    pub(crate) footnote_depth: usize,
    /// Raw (op-handle-stripped) LaTeX `\title` argument deferred until `build_document`.
    pub(crate) metadata_title_raw: Option<String>,
    /// Raw (op-handle-stripped) LaTeX `\author` argument deferred until `build_document`.
    pub(crate) metadata_author_raw: Option<String>,
    /// Raw (op-handle-stripped) LaTeX `\date` argument deferred until `build_document`.
    pub(crate) metadata_date_raw: Option<String>,
    /// Pending `\footnotetext` whose sibling `[...]`/`{...}` group follows in AST.
    pub(crate) pending_footnotetext: Option<PendingFootnotetext>,
    /// Pre-formatted explicit mark (from `\footnote[...]` in engine) for the next `\footnote`.
    pub(crate) pending_explicit_footnote_label: Option<FragmentId>,
    /// Whether the most recently closed block was a top-level list (ignoring trivia/syncs).
    pub(crate) after_top_level_list: bool,
    /// Monotonic count of `enumerate` environments entered during conversion.
    pub(crate) enum_env_counter: usize,
    /// Number of enclosing custom `#list` wrappers (`\item[X]` / negative markers) around the cursor.
    pub(crate) custom_enum_wrapper_depth: usize,
    /// Whether conversion is emitting a full Typst document (`convert_document`)
    /// where on-demand top-level `#let _tylax_*` helpers are emitted by `build_document`.
    pub(crate) in_document_mode: bool,
    /// Active Typst page-numbering format recorded during preamble `\pagenumbering`.
    pub(crate) preamble_page_numbering: Option<String>,
    /// Whether conversion is currently inside a dynamic page-conditional branch body.
    pub(crate) in_dynamic_page_branch: bool,
    /// Whether the `part` counter has entered layout-time Typst tracking.
    pub(crate) part_counter_dynamic: bool,
    /// Pending formatted theorem number supplied right before `\begin{...}`.
    pub(crate) pending_theorem_number: Option<String>,
    /// Custom theorem environments declared via `\newtheorem` (`env -> (title, starred)`).
    pub(crate) custom_theorems: HashMap<String, (String, bool)>,
    /// Dynamic Typst array expression for the next sectioning heading when `<= 0` is possible.
    pub(crate) pending_dynamic_heading_expr: Option<String>,
    /// Deferred `#context { counter(heading).update(...) }` flushed after dynamic negative heading.
    pub(crate) pending_dynamic_heading_counter_sync: Option<String>,
    /// Dynamic Typst expression for the next `\part` when `<= 0` is possible.
    pub(crate) pending_dynamic_part_expr: Option<String>,
    /// Dynamic Typst expression for the next single display equation when `<= 0` is possible.
    pub(crate) pending_dynamic_equation_expr: Option<String>,
    /// Active base expression + numbered row offset for multi-row math environments when `<= 0` is possible.
    pub(crate) active_dynamic_equation_base: Option<(String, i32)>,
    /// Dynamic Typst expression for the next figure caption when `<= 0` is possible.
    pub(crate) pending_dynamic_figure_expr: Option<String>,
    /// Dynamic Typst expression for the next table caption when `<= 0` is possible.
    pub(crate) pending_dynamic_table_expr: Option<String>,
    /// Dynamic Typst expression for the next footnote when `<= 0` is possible.
    pub(crate) pending_dynamic_footnote_expr: Option<String>,
}

impl Default for CounterSyncState {
    fn default() -> Self {
        Self::new()
    }
}

impl CounterSyncState {
    pub(crate) fn new() -> Self {
        Self {
            ops: ConverterOpTable::default(),
            eval_point: EvaluationPoint::Here,
            preamble_counter_updates: Vec::new(),
            enum_levels: Vec::new(),
            synthetic_ref_labels: HashSet::new(),
            secnumdepth: None,
            signed_heading_counters: [0; 5],
            pending_heading_counter_sync: None,
            in_appendix: false,
            signed_equation_counter: None,
            pending_equation_counter_reset: false,
            signed_figure_counter: None,
            pending_figure_counter_reset: false,
            signed_table_counter: None,
            pending_table_counter_reset: false,
            is_twoside: false,
            has_nested_enumerate: false,
            signed_footnote_counter: None,
            footnote_format: FootnoteFormat::default(),
            footnote_depth: 0,
            metadata_title_raw: None,
            metadata_author_raw: None,
            metadata_date_raw: None,
            pending_footnotetext: None,
            pending_explicit_footnote_label: None,
            after_top_level_list: false,
            enum_env_counter: 0,
            custom_enum_wrapper_depth: 0,
            in_document_mode: false,
            preamble_page_numbering: None,
            in_dynamic_page_branch: false,
            part_counter_dynamic: false,
            pending_theorem_number: None,
            custom_theorems: HashMap::new(),
            pending_dynamic_heading_expr: None,
            pending_dynamic_heading_counter_sync: None,
            pending_dynamic_part_expr: None,
            pending_dynamic_equation_expr: None,
            active_dynamic_equation_base: None,
            pending_dynamic_figure_expr: None,
            pending_dynamic_table_expr: None,
            pending_dynamic_footnote_expr: None,
        }
    }

    pub(crate) fn reset(&mut self) {
        self.ops = ConverterOpTable::default();
        self.eval_point = EvaluationPoint::Here;
        self.preamble_counter_updates.clear();
        self.enum_levels.clear();
        self.synthetic_ref_labels.clear();
        self.secnumdepth = None;
        self.signed_heading_counters = [0; 5];
        self.pending_heading_counter_sync = None;
        self.in_appendix = false;
        self.signed_equation_counter = None;
        self.pending_equation_counter_reset = false;
        self.signed_figure_counter = None;
        self.pending_figure_counter_reset = false;
        self.signed_table_counter = None;
        self.pending_table_counter_reset = false;
        self.is_twoside = false;
        self.has_nested_enumerate = false;
        self.signed_footnote_counter = None;
        self.footnote_format = FootnoteFormat::default();
        self.footnote_depth = 0;
        self.metadata_title_raw = None;
        self.metadata_author_raw = None;
        self.metadata_date_raw = None;
        self.pending_footnotetext = None;
        self.pending_explicit_footnote_label = None;
        self.after_top_level_list = false;
        self.enum_env_counter = 0;
        self.custom_enum_wrapper_depth = 0;
        self.in_document_mode = false;
        self.preamble_page_numbering = None;
        self.in_dynamic_page_branch = false;
        self.part_counter_dynamic = false;
        self.pending_theorem_number = None;
        self.custom_theorems.clear();
        self.pending_dynamic_heading_expr = None;
        self.pending_dynamic_heading_counter_sync = None;
        self.pending_dynamic_part_expr = None;
        self.pending_dynamic_equation_expr = None;
        self.active_dynamic_equation_base = None;
        self.pending_dynamic_figure_expr = None;
        self.pending_dynamic_table_expr = None;
        self.pending_dynamic_footnote_expr = None;
    }
}

pub(crate) fn typst_page_expr_here(in_document_mode: bool) -> &'static str {
    if in_document_mode {
        "_tylax_p(here())"
    } else {
        "counter(page).get().first() + state(\"_tylax_poff\", 0).get()"
    }
}

pub(crate) fn typst_page_expr_at_loc(in_document_mode: bool) -> &'static str {
    if in_document_mode {
        "_tylax_p(_loc)"
    } else {
        "counter(page).at(_loc).first() + state(\"_tylax_poff\", 0).at(_loc)"
    }
}

pub(crate) fn eval_point_parts(
    conv: &LatexConverter,
) -> (
    &'static str,
    &'static str,
    &'static str,
    String,
    &'static str,
) {
    let ctx = if conv.counter_sync.in_dynamic_page_branch {
        "#"
    } else {
        "#context "
    };
    let in_doc = conv.counter_sync.in_document_mode;
    match conv.counter_sync.eval_point {
        EvaluationPoint::Here => (
            ctx,
            "get()",
            typst_page_expr_here(in_doc),
            String::new(),
            "here()",
        ),
        EvaluationPoint::AtLabel(ref typst_lbl) => {
            let loc_bind = if conv.counter_sync.in_dynamic_page_branch {
                String::new()
            } else {
                format!(
                    "let _m = query({typst_lbl}); let _loc = if _m.len() > 0 {{ _m.first().location() }} else {{ here() }}; "
                )
            };
            (
                ctx,
                "at(_loc)",
                typst_page_expr_at_loc(in_doc),
                loc_bind,
                "_loc",
            )
        }
    }
}

fn format_display_spec(display: DisplaySpec) -> Option<String> {
    match display {
        DisplaySpec::Dynamic(expr) => {
            let s = expr.to_typst_at("get()");
            (!s.is_empty()).then_some(s)
        }
        DisplaySpec::DynamicArray(exprs) => {
            let items: Vec<String> = exprs.into_iter().map(|e| e.to_typst_at("get()")).collect();
            Some(format!("({},)", items.join(", ")))
        }
        DisplaySpec::Explicit(_) => None,
    }
}

pub(crate) fn handle_tylax_command(
    conv: &mut LatexConverter,
    base_name: &str,
    cmd: &CmdItem,
    output: &mut String,
) -> bool {
    if base_name != "tylaxop" {
        return false;
    }
    let Some(arg) = conv.get_required_arg(cmd, 0) else {
        return false;
    };
    let Some(op) = conv.counter_sync.ops.lookup_raw(&arg).cloned() else {
        return false;
    };
    apply_converter_op(conv, op, output);
    true
}

pub(crate) fn emit_page_display(
    conv: &LatexConverter,
    style: NumberingStyle,
    monospace: bool,
    output: &mut String,
) {
    if conv.state.in_preamble {
        return;
    }
    let (default_ctx, state_loc, p_expr, loc_bind, loc_arg) = eval_point_parts(conv);
    let ctx = if monospace && matches!(conv.counter_sync.eval_point, EvaluationPoint::Here) {
        "#context "
    } else {
        default_ctx
    };
    if conv.counter_sync.in_document_mode {
        match style {
            NumberingStyle::Auto => {
                if monospace {
                    let _ = write!(
                        output,
                        "{ctx}{{ {loc_bind}let _v = _tylax_fmt_p({loc_arg}); if type(_v) == str {{ raw(_v) }} else {{ text(font: \"DejaVu Sans Mono\", _v) }} }}"
                    );
                } else {
                    let _ = write!(output, "{ctx}{{ {loc_bind}_tylax_fmt_p({loc_arg}) }}");
                }
            }
            _ => {
                let fmt = style.to_typst_str();
                if monospace {
                    let _ = write!(
                        output,
                        "{ctx}{{ {loc_bind}raw(_tylax_fmt_v({p_expr}, \"{fmt}\")) }}"
                    );
                } else {
                    let _ = write!(
                        output,
                        "{ctx}{{ {loc_bind}_tylax_fmt_v({p_expr}, \"{fmt}\") }}"
                    );
                }
            }
        }
    } else {
        let page_num = match conv.counter_sync.eval_point {
            EvaluationPoint::Here => "here().page-numbering()",
            EvaluationPoint::AtLabel(_) => "_loc.page-numbering()",
        };
        match style {
            NumberingStyle::Auto => {
                let ar = if monospace {
                    "raw(if p < 0 { \"-\" + str(-p) } else { str(p) })"
                } else {
                    "if p < 0 { \"-\" + str(-p) } else { str(p) }"
                };
                let num = if monospace {
                    "raw(numbering(pfmt, p))"
                } else {
                    "numbering(pfmt, p)"
                };
                let fn_wrap = if monospace {
                    "text(font: \"DejaVu Sans Mono\", pfmt(p))"
                } else {
                    "pfmt(p)"
                };
                let _ = write!(
                    output,
                    "{ctx}{{ {loc_bind}let p = {p_expr}; let pfmt = state(\"_tylax_pfmt\", none).{state_loc}; let pfmt = if pfmt != none {{ pfmt }} else {{ {page_num} }}; if pfmt == none or pfmt == \"1\" {{ {ar} }} else if type(pfmt) == function {{ {fn_wrap} }} else if p > 0 {{ {num} }} }}"
                );
            }
            NumberingStyle::Arabic => {
                let body = if monospace {
                    "raw(if p < 0 { \"-\" + str(-p) } else { str(p) })"
                } else {
                    "if p < 0 { \"-\" + str(-p) } else { str(p) }"
                };
                let _ = write!(output, "{ctx}{{ {loc_bind}let p = {p_expr}; {body} }}");
            }
            NumberingStyle::RomanLower
            | NumberingStyle::RomanUpper
            | NumberingStyle::AlphLower
            | NumberingStyle::AlphUpper
            | NumberingStyle::FnSymbol => {
                let fmt = style.to_typst_str();
                let body = if monospace {
                    format!("raw(numbering(\"{fmt}\", p))")
                } else {
                    format!("numbering(\"{fmt}\", p)")
                };
                let _ = write!(
                    output,
                    "{ctx}{{ {loc_bind}let p = {p_expr}; if p > 0 {{ {body} }} }}"
                );
            }
        }
    }
}

pub(crate) fn emit_expr_display(
    conv: &LatexConverter,
    style: NumberingStyle,
    expr: &super::engine::ops::PageExpr,
    monospace: bool,
    output: &mut String,
) {
    if conv.state.in_preamble {
        return;
    }
    let (default_ctx, state_loc, p_expr, loc_bind, _) = eval_point_parts(conv);
    let ctx = if monospace && matches!(conv.counter_sync.eval_point, EvaluationPoint::Here) {
        "#context "
    } else {
        default_ctx
    };
    let expr_s = expr.to_typst_at(state_loc);
    let p_bind = if expr.uses_page_var() {
        format!("let p = {p_expr}; ")
    } else {
        String::new()
    };
    if conv.counter_sync.in_document_mode {
        let fmt = match style {
            NumberingStyle::Auto | NumberingStyle::Arabic => "1",
            _ => style.to_typst_str(),
        };
        if monospace {
            let _ = write!(
                output,
                "{ctx}{{ {loc_bind}{p_bind}raw(_tylax_fmt_v({expr_s}, \"{fmt}\")) }}"
            );
        } else {
            let _ = write!(
                output,
                "{ctx}{{ {loc_bind}{p_bind}_tylax_fmt_v({expr_s}, \"{fmt}\") }}"
            );
        }
    } else {
        match style {
            NumberingStyle::Arabic | NumberingStyle::Auto => {
                let body = if monospace {
                    "raw(if _v < 0 { \"-\" + str(-_v) } else { str(_v) })"
                } else {
                    "if _v < 0 { \"-\" + str(-_v) } else { str(_v) }"
                };
                let _ = write!(
                    output,
                    "{ctx}{{ {loc_bind}{p_bind}let _v = {expr_s}; {body} }}"
                );
            }
            NumberingStyle::RomanLower
            | NumberingStyle::RomanUpper
            | NumberingStyle::AlphLower
            | NumberingStyle::AlphUpper
            | NumberingStyle::FnSymbol => {
                let fmt = style.to_typst_str();
                let body = if monospace {
                    format!("raw(numbering(\"{fmt}\", _v))")
                } else {
                    format!("numbering(\"{fmt}\", _v)")
                };
                let _ = write!(
                    output,
                    "{ctx}{{ {loc_bind}{p_bind}let _v = {expr_s}; if _v > 0 {{ {body} }} }}"
                );
            }
        }
    }
}

pub(crate) fn apply_converter_op(conv: &mut LatexConverter, op: ConverterOp, output: &mut String) {
    match op {
        ConverterOp::CounterUpdate { counter, kind } => {
            let op = match kind {
                CounterOpKind::Set(v) => CounterUpdateOp::Set(v),
                CounterOpKind::Step(v) => CounterUpdateOp::Step(v),
                CounterOpKind::Add(v) => CounterUpdateOp::Add(v),
            };
            if conv.state.in_preamble {
                conv.counter_sync
                    .preamble_counter_updates
                    .push((counter, op));
            } else {
                emit_typst_counter_update(conv, &counter, op, output);
            }
        }
        ConverterOp::SyncCounterExpr {
            counter,
            reset_children,
            expr,
        } => {
            if !conv.state.in_preamble {
                let expr_s = expr.to_typst_at("get()");
                if !expr_s.is_empty() {
                    emit_typst_dynamic_counter_update(
                        conv,
                        &counter,
                        reset_children,
                        &expr_s,
                        output,
                    );
                }
            }
        }
        ConverterOp::PageDisplay { style } => {
            emit_page_display(conv, style, false, output);
        }
        ConverterOp::PageFormatSync { style } => {
            let expr = style.to_fmt_expr();
            if conv.state.in_preamble {
                conv.counter_sync.preamble_page_numbering = Some(expr.to_string());
            } else {
                let _ = write!(
                    output,
                    "#state(\"_tylax_pfmt\", none).update({expr});#metadata(none)<_tylax_pm>"
                );
            }
        }
        ConverterOp::PageFormatArg { style } => match style {
            NumberingStyle::Arabic | NumberingStyle::Auto => {
                output.push_str(
                    "#{ let _v = _n.pos().first(); if _v < 0 { \"-\" + str(-_v) } else { str(_v) } }",
                );
            }
            NumberingStyle::RomanLower
            | NumberingStyle::RomanUpper
            | NumberingStyle::AlphLower
            | NumberingStyle::AlphUpper
            | NumberingStyle::FnSymbol => {
                let fmt = style.to_typst_str();
                let _ = write!(
                    output,
                    "#{{ if _n.pos().first() > 0 {{ numbering(\"{fmt}\", .._n) }} }}"
                );
            }
        },
        ConverterOp::PageFormatBody { body } => {
            let was_preamble = conv.state.in_preamble;
            let prev_mode = conv.state.mode;
            conv.state.in_preamble = false;
            conv.state.mode = ConversionMode::Text;
            let converted = conv.convert_fragment(body);
            conv.state.in_preamble = was_preamble;
            conv.state.mode = prev_mode;
            let safe_body = super::context::escape_unmatched_content_brackets(&converted);
            let update_expr = format!("_ => (.._n) => [{safe_body}]");
            if was_preamble {
                conv.counter_sync.preamble_page_numbering = Some(update_expr);
            } else {
                let _ = write!(
                    output,
                    "#state(\"_tylax_pfmt\", none).update({update_expr});#metadata(none)<_tylax_pm>"
                );
            }
        }
        ConverterOp::CounterFormatSync {
            target: CounterFormatTarget::Footnote,
            style,
        } => {
            conv.counter_sync.footnote_format = FootnoteFormat::Style(style);
        }
        ConverterOp::CounterFormatBody {
            target: CounterFormatTarget::Footnote,
            body,
        } => {
            let was_preamble = conv.state.in_preamble;
            let prev_mode = conv.state.mode;
            conv.state.in_preamble = false;
            conv.state.mode = ConversionMode::Text;
            let converted = conv.convert_fragment(body);
            conv.state.in_preamble = was_preamble;
            conv.state.mode = prev_mode;
            let safe_body = super::context::escape_unmatched_content_brackets(&converted);
            conv.counter_sync.footnote_format =
                FootnoteFormat::CustomBody(format!("(.._n) => [{safe_body}]"));
        }
        ConverterOp::ExprDisplay { style, expr } => {
            emit_expr_display(conv, style, &expr, false, output);
        }
        ConverterOp::PageSet { cond_id, cond } => {
            if !conv.state.in_preamble {
                let cond_s = cond.to_typst_at("get()");
                let p_bind = if cond.uses_page_var() {
                    format!(
                        "let p = {}; ",
                        typst_page_expr_here(conv.counter_sync.in_document_mode)
                    )
                } else {
                    String::new()
                };
                let _ = write!(
                    output,
                    "#context {{ {p_bind}state(\"_tylax_pc_{cond_id}\", false).update({cond_s}) }}"
                );
            }
        }
        ConverterOp::PageSnapshot { id, expr } => {
            if !conv.state.in_preamble {
                let expr_s = expr.to_typst_at("get()");
                let p_bind = if expr.uses_page_var() {
                    format!(
                        "let p = {}; ",
                        typst_page_expr_here(conv.counter_sync.in_document_mode)
                    )
                } else {
                    String::new()
                };
                let _ = write!(
                    output,
                    "#context {{ {p_bind}state(\"_tylax_pv_{id}\", 0).update({expr_s}) }}"
                );
            }
        }
        ConverterOp::PageBranch {
            cond,
            then_frag,
            else_frag,
        } => {
            if !conv.state.in_preamble {
                if !conv.counter_sync.in_dynamic_page_branch {
                    flush_pending_heading_counter_sync(conv, output);
                }
                let (_, state_loc, p_expr, loc_bind, _) = eval_point_parts(conv);
                let cond_s = cond.to_typst_at(state_loc);
                let p_bind = if cond.uses_page_var() {
                    format!("let p = {p_expr}; ")
                } else {
                    String::new()
                };
                let reuse_context = conv.counter_sync.in_dynamic_page_branch;
                let header = if reuse_context {
                    format!("{p_bind}if {cond_s}")
                } else {
                    format!("{loc_bind}{p_bind}if {cond_s}")
                };
                emit_dynamic_page_conditional_frags(
                    conv,
                    &header,
                    then_frag,
                    else_frag,
                    reuse_context,
                    output,
                );
            }
        }
        ConverterOp::RefAnchor { key, target } => {
            if !conv.state.in_preamble {
                let clean_label = sanitize_label(key.trim());
                if !clean_label.is_empty() {
                    conv.counter_sync
                        .synthetic_ref_labels
                        .insert(clean_label.clone());
                    match target {
                        ResolvedRefTarget::Fragment(frag) => {
                            let prev_eval = conv.counter_sync.eval_point.clone();
                            if conv.counter_sync.ops.fragment_is_dynamic(frag) {
                                conv.counter_sync.eval_point = EvaluationPoint::AtLabel(
                                    crate::features::refs::typst_label(&clean_label),
                                );
                            }
                            let prev_mode = conv.state.mode;
                            let prev_branch = conv.counter_sync.in_dynamic_page_branch;
                            conv.state.mode = ConversionMode::Text;
                            conv.counter_sync.in_dynamic_page_branch = false;
                            let val = conv.convert_fragment(frag);
                            conv.counter_sync.in_dynamic_page_branch = prev_branch;
                            conv.state.mode = prev_mode;
                            conv.counter_sync.eval_point = prev_eval;
                            let safe =
                                super::context::escape_unmatched_content_brackets(val.trim());
                            let _ = write!(
                                output,
                                "#metadata((tylax-ref: [{}])){}",
                                safe,
                                label_to_typst(&clean_label)
                            );
                        }
                        ResolvedRefTarget::Page(style) => {
                            let fmt = style.to_typst_str();
                            let _ = write!(
                                output,
                                "#metadata((tylax-ref-page: \"{fmt}\")){}",
                                label_to_typst(&clean_label)
                            );
                        }
                    }
                }
            }
        }
        ConverterOp::TheoremDef {
            env_name,
            title,
            starred,
        } => {
            let env_name = env_name.trim().to_string();
            if !env_name.is_empty() {
                let was_preamble = conv.state.in_preamble;
                let prev_mode = conv.state.mode;
                conv.state.in_preamble = false;
                conv.state.mode = ConversionMode::Text;
                let converted_title = conv.convert_fragment(title);
                conv.state.in_preamble = was_preamble;
                conv.state.mode = prev_mode;
                conv.counter_sync
                    .custom_theorems
                    .insert(env_name, (converted_title.trim().to_string(), starred));
            }
        }
        ConverterOp::NextElementDisplay { target, display } => {
            if !conv.state.in_preamble {
                match (target, display) {
                    (DisplayTarget::Theorem, DisplaySpec::Explicit(frag)) => {
                        let prev_mode = conv.state.mode;
                        conv.state.mode = ConversionMode::Text;
                        let num = conv.convert_fragment(frag);
                        conv.state.mode = prev_mode;
                        conv.counter_sync.pending_theorem_number = Some(num.trim().to_string());
                    }
                    (DisplayTarget::Footnote, DisplaySpec::Explicit(frag)) => {
                        conv.counter_sync.pending_explicit_footnote_label = Some(frag);
                    }
                    (target, spec) => {
                        if let Some(expr) = format_display_spec(spec) {
                            match target {
                                DisplayTarget::Heading => {
                                    conv.counter_sync.pending_dynamic_heading_expr = Some(expr);
                                }
                                DisplayTarget::Part => {
                                    conv.counter_sync.pending_dynamic_part_expr = Some(expr);
                                }
                                DisplayTarget::Equation => {
                                    conv.counter_sync.pending_dynamic_equation_expr = Some(expr);
                                }
                                DisplayTarget::EquationBase => {
                                    conv.counter_sync.active_dynamic_equation_base =
                                        Some((expr, 0));
                                }
                                DisplayTarget::Figure => {
                                    conv.counter_sync.pending_dynamic_figure_expr = Some(expr);
                                }
                                DisplayTarget::Table => {
                                    conv.counter_sync.pending_dynamic_table_expr = Some(expr);
                                }
                                DisplayTarget::Footnote => {
                                    conv.counter_sync.pending_dynamic_footnote_expr = Some(expr);
                                }
                                DisplayTarget::Theorem => {}
                            }
                        }
                    }
                }
            }
        }
    }
}

/// Format an integer counter value using the active LaTeX numbering style
/// (returning `""` for non-positive values under roman/alphabetic styles).
pub(crate) fn format_counter_value_with_style(val: i32, style: NumberingStyle) -> String {
    match style {
        NumberingStyle::Auto | NumberingStyle::Arabic => val.to_string(),
        NumberingStyle::RomanLower => format_roman(val, false).unwrap_or_else(|| val.to_string()),
        NumberingStyle::RomanUpper => format_roman(val, true).unwrap_or_else(|| val.to_string()),
        NumberingStyle::AlphLower => format_alph(val, false),
        NumberingStyle::AlphUpper => format_alph(val, true),
        NumberingStyle::FnSymbol => format_fnsymbol(val),
    }
}

/// Format Typst's `#set enum(full: true, numbering: ...)` rule matching LaTeX's
/// 4-level enumerate styles, optionally shifted by `depth_offset` inside custom `#list` wrappers.
pub(crate) fn format_latex_enum_numbering(depth_offset: usize) -> String {
    let depth_expr = if depth_offset == 0 {
        "pos.len()".to_string()
    } else {
        format!("pos.len() + {depth_offset}")
    };
    format!(
        "#set enum(full: true, numbering: (..nums) => {{\n  \
           let pos = nums.pos()\n  \
           let depth = {depth_expr}\n  \
           let n = pos.last()\n  \
           if n <= 0 {{ if depth == 1 {{ str(n) + \".\" }} else if depth == 2 {{ \"()\" }} else {{ \".\" }} }}\n  \
           else if depth == 1 {{ numbering(\"1.\", n) }}\n  \
           else if depth == 2 {{ numbering(\"(a)\", n) }}\n  \
           else if depth == 3 {{ numbering(\"i.\", n) }}\n  \
           else {{ numbering(\"A.\", n) }}\n\
         }})"
    )
}

/// `\section`'s Typst heading depth for a document class. report/book/memoir put
/// `\chapter` at depth 1, so their `\section` is depth 2 (`==`); everything else
/// (article, or an undetected class) treats `\section` as depth 1 (`=`).
pub(crate) fn section_base_level(class: Option<&str>) -> u8 {
    u8::from(matches!(
        class,
        Some("report") | Some("book") | Some("memoir")
    ))
}

fn format_heading_update_stmt(depth: usize, clamped: u32, reset_children: bool) -> String {
    if reset_children && depth == 0 {
        format!("#counter(heading).update(({clamped},));")
    } else if reset_children {
        let slice_end = depth + 1;
        format!(
            "#counter(heading).update((..nums) => {{ let a = nums.pos(); while a.len() <= {depth} {{ a.push(0) }}; a = a.slice(0, {slice_end}); a.at({depth}) = {clamped}; a }});"
        )
    } else {
        format!(
            "#counter(heading).update((..nums) => {{ let a = nums.pos(); while a.len() <= {depth} {{ a.push(0) }}; a.at({depth}) = {clamped}; a }});"
        )
    }
}

/// Flush any deferred `#counter(heading).update(...)` emitted after a non-positive
/// heading (kept deferred so any immediately following `<label>` stays attached).
pub(crate) fn flush_pending_heading_counter_sync(conv: &mut LatexConverter, output: &mut String) {
    if let Some((depth, clamped)) = conv.counter_sync.pending_heading_counter_sync.take() {
        if !output.is_empty() && !output.ends_with('\n') {
            output.push('\n');
        }
        output.push_str(&format_heading_update_stmt(depth, clamped, true));
        output.push('\n');
    }
    if let Some(stmt) = conv
        .counter_sync
        .pending_dynamic_heading_counter_sync
        .take()
    {
        if !output.is_empty() && !output.ends_with('\n') {
            output.push('\n');
        }
        output.push_str(&stmt);
        output.push('\n');
    }
}

fn format_signed_heading_label(
    counters: &[i32; 5],
    depth: usize,
    has_chapters: bool,
    in_appendix: bool,
) -> String {
    let mut parts = Vec::with_capacity(depth + 1);
    for (idx, &val) in counters.iter().enumerate().take(depth + 1) {
        if idx == 0 && in_appendix && (1..=26).contains(&val) {
            let ch = (b'A' + (val - 1) as u8) as char;
            parts.push(ch.to_string());
        } else {
            parts.push(val.to_string());
        }
    }
    let mut joined = parts.join(".");
    if !has_chapters || in_appendix {
        joined.push('.');
    }
    joined
}

pub(crate) fn emit_heading_with_counter_state(
    conv: &mut LatexConverter,
    cmd_name: &str,
    level: u8,
    title: &str,
    output: &mut String,
) {
    flush_pending_heading_counter_sync(conv, output);
    let has_chapters = section_base_level(conv.state.document_class.as_deref()) > 0;
    let suppressed = conv.counter_sync.secnumdepth.is_some_and(|d| {
        super::engine::latex_section_level(cmd_name, has_chapters).is_some_and(|lvl| lvl > d)
    });
    if suppressed {
        conv.counter_sync.pending_dynamic_heading_expr = None;
        let _ = write!(
            output,
            "\n#heading(level: {}, numbering: none)[{}]\n",
            level + 1,
            title
        );
        return;
    }

    let dyn_arr = conv.counter_sync.pending_dynamic_heading_expr.take();
    let d = usize::from(level);
    if d < conv.counter_sync.signed_heading_counters.len() {
        conv.counter_sync.signed_heading_counters[d] =
            conv.counter_sync.signed_heading_counters[d].saturating_add(1);
        for slot in &mut conv.counter_sync.signed_heading_counters[(d + 1)..] {
            *slot = 0;
        }
    }
    if cmd_name == "chapter" && has_chapters {
        conv.counter_sync.signed_equation_counter = None;
        conv.counter_sync.pending_equation_counter_reset = false;
        conv.counter_sync.pending_dynamic_equation_expr = None;
        conv.counter_sync.signed_figure_counter = None;
        conv.counter_sync.pending_figure_counter_reset = false;
        conv.counter_sync.pending_dynamic_figure_expr = None;
        conv.counter_sync.signed_table_counter = None;
        conv.counter_sync.pending_table_counter_reset = false;
        conv.counter_sync.pending_dynamic_table_expr = None;
        conv.counter_sync.signed_footnote_counter = None;
        conv.counter_sync.pending_dynamic_footnote_expr = None;
    }

    if let Some(arr_expr) = dyn_arr {
        let appendix_cond = if conv.counter_sync.in_appendix {
            "true"
        } else {
            "false"
        };
        let trailing_dot = if !has_chapters || conv.counter_sync.in_appendix {
            "."
        } else {
            ""
        };
        let p_here = typst_page_expr_here(conv.counter_sync.in_document_mode);
        let _ = write!(
            output,
            "\n#heading(level: {}, numbering: (..) => {{ let p = {p_here}; let _a = {arr_expr}; let _parts = range(_a.len()).map(idx => {{ let v = _a.at(idx); if {appendix_cond} and idx == 0 and v >= 1 and v <= 26 {{ numbering(\"A\", v) }} else if v < 0 {{ \"-\" + str(-v) }} else {{ str(v) }} }}); _parts.join(\".\") + \"{trailing_dot}\" }})[{title}]\n",
            level + 1
        );
        conv.counter_sync.pending_dynamic_heading_counter_sync = Some(format!(
            "#context {{ let p = {p_here}; let _a = {arr_expr}; counter(heading).update(_a.map(v => calc.max(0, v))); }}"
        ));
        return;
    }

    let needs_signed_override = d < conv.counter_sync.signed_heading_counters.len()
        && (conv.counter_sync.signed_heading_counters[d] <= 0
            || conv.counter_sync.signed_heading_counters[..d]
                .iter()
                .any(|&v| v < 0));
    if !needs_signed_override {
        output.push('\n');
        for _ in 0..=level {
            output.push('=');
        }
        output.push(' ');
        output.push_str(title);
        output.push('\n');
    } else {
        let label_str = format_signed_heading_label(
            &conv.counter_sync.signed_heading_counters,
            d,
            has_chapters,
            conv.counter_sync.in_appendix,
        );
        let _ = write!(
            output,
            "\n#heading(level: {}, numbering: (..) => \"{}\")[{}]\n",
            level + 1,
            label_str,
            title
        );
        conv.counter_sync.pending_heading_counter_sync = Some((
            d,
            conv.counter_sync.signed_heading_counters[d].max(0) as u32,
        ));
    }
}

/// Emit Typst counter update statements for explicit LaTeX counter mutations
/// (`\setcounter`, `\addtocounter`, `\stepcounter`, `\refstepcounter`, or TeX `\c@...`).
pub(crate) fn emit_typst_counter_update(
    conv: &mut LatexConverter,
    name: &str,
    op: CounterUpdateOp,
    output: &mut String,
) {
    let Some(spec) = super::engine::counter_spec(name) else {
        return;
    };
    let value = op.value();
    let reset_children = matches!(op, CounterUpdateOp::Step(_));
    let clamped = value.max(0) as u32;
    let track_static = !conv.counter_sync.in_dynamic_page_branch;
    let needs_newline = track_static && (output.is_empty() || output.ends_with('\n'));
    let stmt = match spec.sync {
        CounterSyncKind::None => return,
        CounterSyncKind::Secnumdepth => {
            if track_static {
                conv.counter_sync.secnumdepth = Some(value);
            }
            return;
        }
        CounterSyncKind::Part => {
            if track_static {
                conv.state.counters.insert("part".to_string(), clamped);
            } else {
                conv.counter_sync.part_counter_dynamic = true;
            }
            if !conv.counter_sync.part_counter_dynamic {
                return;
            }
            format!("#counter(\"_tylax_part\").update({clamped});")
        }
        CounterSyncKind::Heading => {
            if track_static {
                flush_pending_heading_counter_sync(conv, output);
                conv.counter_sync.pending_dynamic_heading_expr = None;
            }
            let base = section_base_level(conv.state.document_class.as_deref()) as usize;
            let depth = match name {
                "chapter" => 0,
                "section" => base,
                "subsection" => base + 1,
                "subsubsection" => base + 2,
                "paragraph" => base + 3,
                _ => return,
            };
            if track_static && depth < conv.counter_sync.signed_heading_counters.len() {
                conv.counter_sync.signed_heading_counters[depth] = value;
                if reset_children {
                    for slot in &mut conv.counter_sync.signed_heading_counters[(depth + 1)..] {
                        *slot = 0;
                    }
                }
            }
            let heading_stmt = format_heading_update_stmt(depth, clamped, reset_children);
            if name == "chapter" && reset_children && base > 0 {
                if track_static {
                    conv.counter_sync.signed_equation_counter = None;
                    conv.counter_sync.pending_equation_counter_reset = false;
                    conv.counter_sync.pending_dynamic_equation_expr = None;
                    conv.counter_sync.signed_figure_counter = None;
                    conv.counter_sync.pending_figure_counter_reset = false;
                    conv.counter_sync.pending_dynamic_figure_expr = None;
                    conv.counter_sync.signed_table_counter = None;
                    conv.counter_sync.pending_table_counter_reset = false;
                    conv.counter_sync.pending_dynamic_table_expr = None;
                    conv.counter_sync.signed_footnote_counter = None;
                    conv.counter_sync.pending_dynamic_footnote_expr = None;
                }
                format!(
                    "{heading_stmt}#counter(math.equation).update(0);#counter(figure.where(kind: image)).update(0);#counter(figure.where(kind: table)).update(0);#counter(footnote).update(0);"
                )
            } else {
                heading_stmt
            }
        }
        CounterSyncKind::Equation => {
            if track_static {
                conv.counter_sync.pending_equation_counter_reset = false;
                conv.counter_sync.signed_equation_counter = (value < 0).then_some(value);
                conv.counter_sync.pending_dynamic_equation_expr = None;
            }
            format!("#counter(math.equation).update({clamped});")
        }
        CounterSyncKind::Figure => {
            if track_static {
                conv.counter_sync.pending_figure_counter_reset = false;
                conv.counter_sync.signed_figure_counter = (value < 0).then_some(value);
                conv.counter_sync.pending_dynamic_figure_expr = None;
            }
            format!("#counter(figure.where(kind: image)).update({clamped});")
        }
        CounterSyncKind::Table => {
            if track_static {
                conv.counter_sync.pending_table_counter_reset = false;
                conv.counter_sync.signed_table_counter = (value < 0).then_some(value);
                conv.counter_sync.pending_dynamic_table_expr = None;
            }
            format!("#counter(figure.where(kind: table)).update({clamped});")
        }
        CounterSyncKind::Footnote => {
            if track_static {
                conv.counter_sync.signed_footnote_counter = (value <= 0).then_some(value);
                conv.counter_sync.pending_dynamic_footnote_expr = None;
            }
            format!("#counter(footnote).update({clamped});")
        }
        CounterSyncKind::Page => match op {
            CounterUpdateOp::Set(val) => {
                if val < 0 {
                    format!(
                        "#counter(page).update(0);#state(\"_tylax_poff\", 0).update({val});#metadata(none)<_tylax_pm>"
                    )
                } else {
                    format!(
                        "#counter(page).update({clamped});#state(\"_tylax_poff\", 0).update(0);#metadata(none)<_tylax_pm>"
                    )
                }
            }
            CounterUpdateOp::Step(_) => {
                "#counter(page).step();#metadata(none)<_tylax_pm>".to_string()
            }
            CounterUpdateOp::Add(d) => {
                format!(
                    "#state(\"_tylax_poff\", 0).update(o => o + ({d}));#metadata(none)<_tylax_pm>"
                )
            }
        },
        CounterSyncKind::Enum(level) => {
            if track_static {
                if let Some(state) = conv
                    .counter_sync
                    .enum_levels
                    .iter_mut()
                    .rev()
                    .find(|s| s.level == level)
                {
                    state.override_current = Some(value);
                }
            }
            return;
        }
    };

    output.push_str(&stmt);
    if needs_newline {
        output.push('\n');
    }
}

fn emit_typst_dynamic_counter_update(
    conv: &mut LatexConverter,
    name: &str,
    reset_children: bool,
    expr: &str,
    output: &mut String,
) {
    let Some(spec) = super::engine::counter_spec(name) else {
        return;
    };
    let track_static = !conv.counter_sync.in_dynamic_page_branch;
    let needs_newline = track_static && (output.is_empty() || output.ends_with('\n'));
    let p_here = typst_page_expr_here(conv.counter_sync.in_document_mode);
    let stmt = match spec.sync {
        CounterSyncKind::Heading => {
            if track_static {
                flush_pending_heading_counter_sync(conv, output);
                conv.counter_sync.pending_dynamic_heading_expr = None;
            }
            let base = section_base_level(conv.state.document_class.as_deref()) as usize;
            let depth = match name {
                "chapter" => 0,
                "section" => base,
                "subsection" => base + 1,
                "subsubsection" => base + 2,
                "paragraph" => base + 3,
                _ => return,
            };
            let slice_stmt = if reset_children {
                format!(" a = a.slice(0, {});", depth + 1)
            } else {
                String::new()
            };
            let extra = if name == "chapter" && reset_children && base > 0 {
                if track_static {
                    conv.counter_sync.signed_equation_counter = None;
                    conv.counter_sync.pending_equation_counter_reset = false;
                    conv.counter_sync.pending_dynamic_equation_expr = None;
                    conv.counter_sync.signed_figure_counter = None;
                    conv.counter_sync.pending_figure_counter_reset = false;
                    conv.counter_sync.pending_dynamic_figure_expr = None;
                    conv.counter_sync.signed_table_counter = None;
                    conv.counter_sync.pending_table_counter_reset = false;
                    conv.counter_sync.pending_dynamic_table_expr = None;
                    conv.counter_sync.signed_footnote_counter = None;
                    conv.counter_sync.pending_dynamic_footnote_expr = None;
                }
                "counter(math.equation).update(0);counter(figure.where(kind: image)).update(0);counter(figure.where(kind: table)).update(0);counter(footnote).update(0);"
            } else {
                ""
            };
            format!(
                "#context {{ let p = {p_here}; let _v = calc.max(0, {expr}); counter(heading).update((..nums) => {{ let a = nums.pos(); while a.len() <= {depth} {{ a.push(0) }};{slice_stmt} a.at({depth}) = _v; a }});{extra} }}"
            )
        }
        CounterSyncKind::Equation => {
            if track_static {
                conv.counter_sync.pending_equation_counter_reset = false;
                conv.counter_sync.signed_equation_counter = None;
                conv.counter_sync.pending_dynamic_equation_expr = None;
            }
            format!(
                "#context {{ let p = {p_here}; let _v = calc.max(0, {expr}); counter(math.equation).update(_v); }}"
            )
        }
        CounterSyncKind::Figure => {
            if track_static {
                conv.counter_sync.pending_figure_counter_reset = false;
                conv.counter_sync.signed_figure_counter = None;
                conv.counter_sync.pending_dynamic_figure_expr = None;
            }
            format!(
                "#context {{ let p = {p_here}; let _v = calc.max(0, {expr}); counter(figure.where(kind: image)).update(_v); }}"
            )
        }
        CounterSyncKind::Table => {
            if track_static {
                conv.counter_sync.pending_table_counter_reset = false;
                conv.counter_sync.signed_table_counter = None;
                conv.counter_sync.pending_dynamic_table_expr = None;
            }
            format!(
                "#context {{ let p = {p_here}; let _v = calc.max(0, {expr}); counter(figure.where(kind: table)).update(_v); }}"
            )
        }
        CounterSyncKind::Footnote => {
            if track_static {
                conv.counter_sync.signed_footnote_counter = None;
                conv.counter_sync.pending_dynamic_footnote_expr = None;
            }
            format!(
                "#context {{ let p = {p_here}; let _v = calc.max(0, {expr}); counter(footnote).update(_v); }}"
            )
        }
        CounterSyncKind::Part => {
            conv.counter_sync.part_counter_dynamic = true;
            format!(
                "#context {{ let p = {p_here}; let _v = calc.max(0, {expr}); counter(\"_tylax_part\").update(_v); }}"
            )
        }
        CounterSyncKind::Page => {
            if !expr.contains("state(") {
                format!(
                    "#context {{ let _cp = counter(page).get().first(); state(\"_tylax_poff\", 0).update(o => {{ let p = _cp + o; ({expr}) - _cp }}); }}#metadata(none)<_tylax_pm>"
                )
            } else {
                format!(
                    "#context {{ let p = {p_here}; let _v = {expr}; state(\"_tylax_poff\", 0).update(_v - counter(page).get().first()); }}#metadata(none)<_tylax_pm>"
                )
            }
        }
        CounterSyncKind::None | CounterSyncKind::Secnumdepth | CounterSyncKind::Enum(_) => return,
    };
    output.push_str(&stmt);
    if needs_newline {
        output.push('\n');
    }
}

fn emit_dynamic_page_conditional_frags(
    conv: &mut LatexConverter,
    header: &str,
    then_frag: FragmentId,
    else_frag: FragmentId,
    reuse_context: bool,
    output: &mut String,
) {
    let t_empty = conv.counter_sync.ops.fragment(then_frag).trim().is_empty();
    let f_empty = conv.counter_sync.ops.fragment(else_frag).trim().is_empty();
    let prev_branch = conv.counter_sync.in_dynamic_page_branch;
    let was_part_dynamic = conv.counter_sync.part_counter_dynamic;
    let saved_fn_fmt = conv.counter_sync.footnote_format.clone();
    conv.counter_sync.in_dynamic_page_branch = true;
    let true_body = if t_empty {
        String::new()
    } else {
        conv.convert_fragment(then_frag)
    };
    conv.counter_sync.footnote_format = saved_fn_fmt.clone();
    let false_body = if f_empty {
        String::new()
    } else {
        conv.convert_fragment(else_frag)
    };
    conv.counter_sync.footnote_format = saved_fn_fmt;
    conv.counter_sync.in_dynamic_page_branch = prev_branch;
    if !was_part_dynamic
        && conv.counter_sync.part_counter_dynamic
        && !matches!(conv.state.mode, ConversionMode::Math)
    {
        let prev_part = conv.state.counters.get("part").copied().unwrap_or(0);
        if prev_part > 0 {
            let _ = write!(output, "#counter(\"_tylax_part\").update({prev_part});");
        }
    }
    let ctx = if reuse_context { "#" } else { "#context " };
    if matches!(conv.state.mode, ConversionMode::Math) {
        let t_expr = if true_body.trim().is_empty() {
            "[]".to_string()
        } else {
            format!("[${true_body}$]")
        };
        let f_expr = if false_body.trim().is_empty() {
            "[]".to_string()
        } else {
            format!("[${false_body}$]")
        };
        let _ = write!(
            output,
            "{ctx}{{ {header} {{ {t_expr} }} else {{ {f_expr} }} }} "
        );
    } else {
        let safe_t = super::context::escape_unmatched_content_brackets(&true_body);
        let safe_f = super::context::escape_unmatched_content_brackets(&false_body);
        if safe_f.is_empty() {
            let _ = write!(output, "{ctx}{{ {header} [{safe_t}] }}");
        } else {
            let _ = write!(output, "{ctx}{{ {header} [{safe_t}] else [{safe_f}] }}");
        }
    }
}
