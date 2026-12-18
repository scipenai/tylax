//! Macro, register, counter, and scoped expansion state database.

use super::input::{CompiledDelim, Place};
use super::numbers;
use super::page_runtime::{self, dynamic_macro::DynamicMacroTree, PageExpr};
use super::primitives::{MacroSignature, PatternPart};
use super::token::{TexToken, TokenList};
use std::collections::HashMap;
use std::sync::Arc;

/// A macro definition storing its parameters and replacement body
#[derive(Debug, Clone)]
pub struct MacroDef {
    /// Argument parsing signature
    pub signature: MacroSignature,
    /// Optional default value for first argument (for \newcommand[n][default])
    pub default_arg: Option<TokenList>,
    /// The replacement body as tokens (with #1, #2, etc. as Param tokens)
    pub body: TokenList,
}

impl MacroDef {
    /// Create a new macro definition with simple positional arguments
    pub fn simple(num_args: u8, body: TokenList) -> Self {
        MacroDef {
            signature: MacroSignature::Simple(num_args),
            default_arg: None,
            body,
        }
    }

    /// Create with optional default argument (simple signature only)
    pub fn simple_with_default(num_args: u8, default: TokenList, body: TokenList) -> Self {
        MacroDef {
            signature: MacroSignature::Simple(num_args),
            default_arg: Some(default),
            body,
        }
    }

    /// Create a pattern-based macro definition
    pub fn pattern(parts: Vec<PatternPart>, body: TokenList) -> Self {
        MacroDef {
            signature: MacroSignature::Pattern(parts),
            default_arg: None,
            body,
        }
    }

    /// Create a macro definition from a signature
    pub fn from_signature(signature: MacroSignature, body: TokenList) -> Self {
        MacroDef {
            signature,
            default_arg: None,
            body,
        }
    }

    /// Legacy constructor - wraps simple()
    pub fn new(num_args: u8, body: TokenList) -> Self {
        Self::simple(num_args, body)
    }

    /// Legacy constructor - wraps simple_with_default()
    pub fn with_default(num_args: u8, default: TokenList, body: TokenList) -> Self {
        Self::simple_with_default(num_args, default, body)
    }
}

#[derive(Debug)]
pub(crate) struct MacroEntry {
    pub(crate) def: MacroDef,
    pub(crate) delims: Vec<Option<Arc<CompiledDelim>>>,
}

impl MacroEntry {
    pub(super) fn new(def: MacroDef, next_delim_id: &mut u64) -> Self {
        let delims = match &def.signature {
            MacroSignature::Simple(_) => Vec::new(),
            MacroSignature::Pattern(parts) => parts
                .iter()
                .map(|p| match p {
                    PatternPart::Literal(lit) => {
                        let id = *next_delim_id;
                        *next_delim_id += 1;
                        Some(Arc::new(CompiledDelim::new(id, lit)))
                    }
                    PatternPart::Argument(_) => None,
                })
                .collect(),
        };
        Self { def, delims }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FloatKind {
    Figure,
    Table,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct MathEnvState {
    pub(crate) kind: numbers::MathEnvKind,
    pub(super) scope_depth: usize,
    pub(crate) row_suppressed: bool,
    pub(super) row_stepped: bool,
}

#[derive(Debug, Clone)]
pub(in crate::core::latex2typst::engine) enum ScopeBinding {
    Macro(Arc<MacroEntry>),
    DynamicMacro(Arc<DynamicMacroTree>),
    CountReg(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ListEnvKind {
    Enumerate(u8),
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RefTarget {
    Native(Option<Vec<TexToken>>),
    SyntheticText(Vec<TexToken>),
    SyntheticPage { numbering: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NativeHeadingWindow {
    AwaitStart,
    InOptArg {
        bracket_depth: usize,
        brace_depth: usize,
    },
    InTitleArg {
        brace_depth: usize,
    },
    AfterTitle,
}

pub(in crate::core::latex2typst::engine) type MergedMacroDiff = (String, bool, ScopeBinding);
pub(in crate::core::latex2typst::engine) type MergedCounterDiff = (String, bool, i32, PageExpr);
pub(in crate::core::latex2typst::engine) type LeveledTokens = Vec<(TexToken, Place)>;

#[derive(Debug, Clone)]
pub(super) enum DbUndo {
    Set {
        scope: usize,
        name: String,
        prev: Option<ScopeBinding>,
    },
    SetCount {
        scope: usize,
        name: String,
        prev: Option<i32>,
    },
    SetDynamicCount {
        scope: usize,
        name: String,
        prev: Option<PageExpr>,
    },
    AddCounterReset {
        parent: String,
        child: String,
    },
    RestoreTheoremEnv {
        name: String,
        prev: Option<Option<String>>,
    },
    SetHasChapters {
        prev: bool,
    },
    SetIsTwoside {
        prev: bool,
    },
    SetInPreamble {
        prev: bool,
    },
    SetPageNumbering {
        prev: String,
    },
    SetRefTarget {
        scope: usize,
        prev: Option<RefTarget>,
    },
    SetPendingGroupRefTarget {
        prev: Option<RefTarget>,
    },
    SetNativeHeadingWindow {
        prev: Option<NativeHeadingWindow>,
    },
    TruncatePageConds {
        prev_len: usize,
    },
    RestorePageValId {
        prev: usize,
    },
    PushFloat(FloatKind),
    PopFloat(FloatKind),
    PushMathEnv(MathEnvState),
    PopMathEnv,
    SetMathEnv {
        index: usize,
        prev: MathEnvState,
    },
    PushListEnv(ListEnvKind),
    PopListEnv,
    PopScope,
    PushScope {
        macros: HashMap<String, ScopeBinding>,
        counts: HashMap<String, i32>,
        dynamic_counts: HashMap<String, PageExpr>,
        ref_target: Option<RefTarget>,
    },
}

/// Database of macro definitions with scope support
#[derive(Debug, Clone)]
pub struct MacroDb {
    // Stack of scopes. The last element is the current (innermost) scope.
    // The first element is the global scope.
    pub(in crate::core::latex2typst::engine) scopes: Vec<HashMap<String, ScopeBinding>>,
    // Stack of integer count registers / LaTeX counters (`c@<name>`), mirroring `scopes`.
    pub(in crate::core::latex2typst::engine) counts: Vec<HashMap<String, i32>>,
    // Scoped dynamic counter expressions mirroring `counts` when dependent on layout-time pages.
    pub(in crate::core::latex2typst::engine) dynamic_counts: Vec<HashMap<String, PageExpr>>,
    // Scoped reference anchor target (`\@currentlabel` equivalent), mirroring `scopes`.
    pub(in crate::core::latex2typst::engine) ref_targets: Vec<Option<RefTarget>>,
    // Pending ref target attached to the immediately following `{` scope (e.g. `\footnote{...}`).
    pub(in crate::core::latex2typst::engine) pending_group_ref_target: Option<RefTarget>,
    // Reset lists registered by `\newcounter{child}[parent]`.
    pub(in crate::core::latex2typst::engine) counter_resets: HashMap<String, Vec<String>>,
    // Theorem environments declared via `\newtheorem` (`env -> Some(counter)` or `None` for `*`).
    pub(in crate::core::latex2typst::engine) theorem_envs: HashMap<String, Option<String>>,
    // Whether the active document class defines `\chapter` (`report`/`book`/`memoir`).
    pub(in crate::core::latex2typst::engine) has_chapters: bool,
    // Whether `\cleardoublepage` advances to an odd page (`book`/`memoir`/`[twoside]`).
    pub(in crate::core::latex2typst::engine) is_twoside: bool,
    // Whether expansion is currently inside the document preamble before `\begin{document}`.
    pub(in crate::core::latex2typst::engine) in_preamble: bool,
    // Active Typst page numbering pattern ("auto", "1", "i", "I", "a", "A").
    pub(in crate::core::latex2typst::engine) page_numbering: String,
    // Tracks whether a native heading's title has finished and whether the next token may attach a native `<label>`.
    pub(in crate::core::latex2typst::engine) native_heading_window: Option<NativeHeadingWindow>,
    // Stack of currently open non-macro float environments (`figure` / `table`).
    pub(in crate::core::latex2typst::engine) float_envs: Vec<FloatKind>,
    // Stack of currently open raw math environments for row-level `equation` tracking.
    pub(in crate::core::latex2typst::engine) math_envs: Vec<MathEnvState>,
    // Stack of currently open list environments for `enumi`..`enumiv` tracking.
    pub(in crate::core::latex2typst::engine) list_envs: Vec<ListEnvKind>,
    // Static truth values indexed by 1-based `\tylaxpageset` / `\tylaxpagebranch` condition id.
    pub(in crate::core::latex2typst::engine) page_cond_static: Vec<bool>,
    // Monotonic 1-based counter for assignment-time page snapshot state IDs (`_tylax_pv_<id>`).
    pub(in crate::core::latex2typst::engine) next_page_val_id: usize,
    // Nesting guard for sandboxed dynamic page-branch expansion.
    pub(in crate::core::latex2typst::engine) page_branch_sandbox_depth: usize,
    // Temporary sandbox counter name for converting `\the<counter>` templates into `PageFormatArg`.
    pub(in crate::core::latex2typst::engine) fmt_arg_counter: Option<&'static str>,
    // Changes whenever a lookup may give a different result.
    pub(in crate::core::latex2typst::engine) generation: u64,
    // Monotonic id assigned to compiled literal delimiters for O(1) miss caching.
    pub(in crate::core::latex2typst::engine) next_delim_id: u64,
    // Undo log recorded between checkpoints during expansion.
    pub(in crate::core::latex2typst::engine) recording: bool,
    pub(in crate::core::latex2typst::engine) undo_log: Vec<DbUndo>,
}

impl Default for MacroDb {
    fn default() -> Self {
        Self::new()
    }
}

impl MacroDb {
    /// Create a new empty macro database with a global scope
    pub fn new() -> Self {
        MacroDb {
            scopes: vec![HashMap::new()],
            counts: vec![HashMap::new()],
            dynamic_counts: vec![HashMap::new()],
            ref_targets: vec![None],
            pending_group_ref_target: None,
            counter_resets: HashMap::new(),
            theorem_envs: HashMap::new(),
            has_chapters: false,
            is_twoside: false,
            in_preamble: false,
            page_numbering: "auto".to_string(),
            native_heading_window: None,
            float_envs: Vec::new(),
            math_envs: Vec::new(),
            list_envs: Vec::new(),
            page_cond_static: Vec::new(),
            next_page_val_id: 0,
            page_branch_sandbox_depth: 0,
            fmt_arg_counter: None,
            generation: 0,
            next_delim_id: 1,
            recording: false,
            undo_log: Vec::new(),
        }
    }

    pub(crate) fn commit_checkpoint(&mut self) {
        self.undo_log.clear();
        self.recording = true;
    }

    pub(crate) fn finish_checkpoint(&mut self) {
        self.undo_log.clear();
        self.recording = false;
    }

    pub(crate) fn rollback_checkpoint(&mut self, generation: u64) {
        while let Some(entry) = self.undo_log.pop() {
            match entry {
                DbUndo::Set { scope, name, prev } => {
                    if let Some(map) = self.scopes.get_mut(scope) {
                        match prev {
                            Some(def) => {
                                map.insert(name, def);
                            }
                            None => {
                                map.remove(&name);
                            }
                        }
                    }
                }
                DbUndo::SetCount { scope, name, prev } => {
                    if let Some(map) = self.counts.get_mut(scope) {
                        match prev {
                            Some(val) => {
                                map.insert(name, val);
                            }
                            None => {
                                map.remove(&name);
                            }
                        }
                    }
                }
                DbUndo::SetDynamicCount { scope, name, prev } => {
                    if let Some(map) = self.dynamic_counts.get_mut(scope) {
                        match prev {
                            Some(expr) => {
                                map.insert(name, expr);
                            }
                            None => {
                                map.remove(&name);
                            }
                        }
                    }
                }
                DbUndo::AddCounterReset { parent, child } => {
                    if let Some(children) = self.counter_resets.get_mut(&parent) {
                        children.retain(|c| c != &child);
                        if children.is_empty() {
                            self.counter_resets.remove(&parent);
                        }
                    }
                }
                DbUndo::RestoreTheoremEnv { name, prev } => match prev {
                    Some(val) => {
                        self.theorem_envs.insert(name, val);
                    }
                    None => {
                        self.theorem_envs.remove(&name);
                    }
                },
                DbUndo::SetHasChapters { prev } => {
                    self.has_chapters = prev;
                }
                DbUndo::SetIsTwoside { prev } => {
                    self.is_twoside = prev;
                }
                DbUndo::SetInPreamble { prev } => {
                    self.in_preamble = prev;
                }
                DbUndo::SetPageNumbering { prev } => {
                    self.page_numbering = prev;
                }
                DbUndo::SetRefTarget { scope, prev } => {
                    if let Some(slot) = self.ref_targets.get_mut(scope) {
                        *slot = prev;
                    }
                }
                DbUndo::SetPendingGroupRefTarget { prev } => {
                    self.pending_group_ref_target = prev;
                }
                DbUndo::SetNativeHeadingWindow { prev } => {
                    self.native_heading_window = prev;
                }
                DbUndo::TruncatePageConds { prev_len } => {
                    self.page_cond_static.truncate(prev_len);
                }
                DbUndo::RestorePageValId { prev } => {
                    self.next_page_val_id = prev;
                }
                DbUndo::PushFloat(kind) => {
                    self.float_envs.push(kind);
                }
                DbUndo::PopFloat(expected) => {
                    if self.float_envs.last() == Some(&expected) {
                        self.float_envs.pop();
                    }
                }
                DbUndo::PushMathEnv(state) => {
                    self.math_envs.push(state);
                }
                DbUndo::PopMathEnv => {
                    self.math_envs.pop();
                }
                DbUndo::SetMathEnv { index, prev } => {
                    if let Some(slot) = self.math_envs.get_mut(index) {
                        *slot = prev;
                    }
                }
                DbUndo::PushListEnv(kind) => {
                    self.list_envs.push(kind);
                }
                DbUndo::PopListEnv => {
                    self.list_envs.pop();
                }
                DbUndo::PopScope => {
                    self.scopes.pop();
                    self.counts.pop();
                    self.dynamic_counts.pop();
                    self.ref_targets.pop();
                }
                DbUndo::PushScope {
                    macros,
                    counts,
                    dynamic_counts,
                    ref_target,
                } => {
                    self.scopes.push(macros);
                    self.counts.push(counts);
                    self.dynamic_counts.push(dynamic_counts);
                    self.ref_targets.push(ref_target);
                }
            }
        }
        self.generation = generation;
    }

    /// Push a new local scope
    pub fn push_scope(&mut self) {
        self.scopes.push(HashMap::new());
        self.counts.push(HashMap::new());
        self.dynamic_counts.push(HashMap::new());
        let pending_ref = self.pending_group_ref_target.take();
        if self.recording && pending_ref.is_some() {
            self.undo_log.push(DbUndo::SetPendingGroupRefTarget {
                prev: pending_ref.clone(),
            });
        }
        self.ref_targets.push(pending_ref);
        if self.recording {
            self.undo_log.push(DbUndo::PopScope);
        }
    }

    /// Pop the current local scope
    pub fn pop_scope(&mut self) {
        let _ = self.pop_scope_with_restored_counters();
    }

    pub(crate) fn pop_scope_with_restored_counters(&mut self) -> Vec<(String, i32)> {
        if self.scopes.len() <= 1 {
            return Vec::new();
        }
        let Some(macros) = self.scopes.pop() else {
            return Vec::new();
        };
        let counts = self.counts.pop().unwrap_or_default();
        let dynamic_counts = self.dynamic_counts.pop().unwrap_or_default();
        let ref_target = self.ref_targets.pop().unwrap_or(None);
        if !macros.is_empty() || !counts.is_empty() || !dynamic_counts.is_empty() {
            self.generation += 1;
        }
        let mut restored_names: Vec<String> = counts
            .keys()
            .chain(dynamic_counts.keys())
            .filter_map(|k| k.strip_prefix("c@"))
            .filter(|ctr| numbers::is_typst_synced_counter(ctr))
            .map(str::to_string)
            .collect();
        if self.recording {
            self.undo_log.push(DbUndo::PushScope {
                macros,
                counts,
                dynamic_counts,
                ref_target,
            });
        }
        restored_names.sort();
        restored_names.dedup();
        restored_names
            .into_iter()
            .map(|ctr| {
                let val = self
                    .get_count_or_standard_slot(&format!("c@{}", ctr))
                    .unwrap_or(0);
                (ctr, val)
            })
            .collect()
    }

    pub(crate) fn get_count_slot(&self, slot: &str) -> Option<i32> {
        for scope in self.counts.iter().rev() {
            if let Some(&val) = scope.get(slot) {
                return Some(val);
            }
        }
        None
    }

    pub(crate) fn resolve_count_register(&self, name: &str) -> Option<String> {
        for scope in self.scopes.iter().rev() {
            match scope.get(name) {
                Some(ScopeBinding::Macro(_) | ScopeBinding::DynamicMacro(_)) => return None,
                Some(ScopeBinding::CountReg(slot)) => return Some(slot.clone()),
                None => {}
            }
        }
        if self.get_count_slot(name).is_some()
            || name
                .strip_prefix("c@")
                .is_some_and(numbers::is_standard_counter)
        {
            Some(name.to_string())
        } else {
            None
        }
    }

    /// Look up an integer count register / counter value from innermost to outermost scope.
    pub fn get_count(&self, name: &str) -> Option<i32> {
        for scope in self.scopes.iter().rev() {
            match scope.get(name) {
                Some(ScopeBinding::Macro(_) | ScopeBinding::DynamicMacro(_)) => return None,
                Some(ScopeBinding::CountReg(slot)) => return self.get_count_slot(slot),
                None => {}
            }
        }
        self.get_count_slot(name)
    }

    pub(crate) fn get_count_or_standard_slot(&self, slot: &str) -> Option<i32> {
        if let Some(val) = self.get_count_slot(slot) {
            return Some(val);
        }
        slot.strip_prefix("c@")
            .and_then(|counter| numbers::standard_counter_default(counter, self.has_chapters))
    }

    pub(crate) fn get_count_or_standard(&self, name: &str) -> Option<i32> {
        let slot = self.resolve_count_register(name)?;
        self.get_count_or_standard_slot(&slot)
    }

    /// Assign an integer count register in the current local scope.
    pub fn set_count(&mut self, name: String, val: i32) {
        self.generation += 1;
        let scope_idx = self.counts.len().saturating_sub(1);
        let Some(scope) = self.counts.last_mut() else {
            return;
        };
        let prev = scope.insert(name.clone(), val);
        if self.recording {
            self.undo_log.push(DbUndo::SetCount {
                scope: scope_idx,
                name: name.clone(),
                prev,
            });
        }
        if let Some(d_scope) = self.dynamic_counts.last_mut() {
            if let Some(prev_dyn) = d_scope.remove(&name) {
                if self.recording {
                    self.undo_log.push(DbUndo::SetDynamicCount {
                        scope: scope_idx,
                        name,
                        prev: Some(prev_dyn),
                    });
                }
            }
        }
    }

    /// Assign an integer count register globally, clearing any inner local shadows.
    pub fn set_count_global(&mut self, name: String, val: i32) {
        self.generation += 1;
        for scope_idx in 1..self.counts.len() {
            if let Some(prev) = self.counts[scope_idx].remove(&name) {
                if self.recording {
                    self.undo_log.push(DbUndo::SetCount {
                        scope: scope_idx,
                        name: name.clone(),
                        prev: Some(prev),
                    });
                }
            }
        }
        for scope_idx in 0..self.dynamic_counts.len() {
            if let Some(prev_dyn) = self.dynamic_counts[scope_idx].remove(&name) {
                if self.recording {
                    self.undo_log.push(DbUndo::SetDynamicCount {
                        scope: scope_idx,
                        name: name.clone(),
                        prev: Some(prev_dyn),
                    });
                }
            }
        }
        let Some(global_counts) = self.counts.first_mut() else {
            return;
        };
        let prev = global_counts.insert(name.clone(), val);
        if self.recording {
            self.undo_log.push(DbUndo::SetCount {
                scope: 0,
                name,
                prev,
            });
        }
    }

    pub(crate) fn get_count_expr_slot(&self, slot: &str) -> Option<PageExpr> {
        for idx in (0..self.counts.len()).rev() {
            if let Some(expr) = self.dynamic_counts.get(idx).and_then(|m| m.get(slot)) {
                return Some(expr.clone());
            }
            if let Some(&val) = self.counts.get(idx).and_then(|m| m.get(slot)) {
                return Some(PageExpr::Const(i64::from(val)));
            }
        }
        slot.strip_prefix("c@")
            .and_then(|counter| numbers::standard_counter_default(counter, self.has_chapters))
            .map(|v| PageExpr::Const(i64::from(v)))
    }

    pub(crate) fn set_count_dynamic(&mut self, name: String, static_val: i32, expr: PageExpr) {
        self.generation += 1;
        let scope_idx = self.counts.len().saturating_sub(1);
        if let Some(scope) = self.counts.last_mut() {
            let prev = scope.insert(name.clone(), static_val);
            if self.recording {
                self.undo_log.push(DbUndo::SetCount {
                    scope: scope_idx,
                    name: name.clone(),
                    prev,
                });
            }
        }
        if let Some(d_scope) = self.dynamic_counts.last_mut() {
            let prev = d_scope.insert(name.clone(), expr);
            if self.recording {
                self.undo_log.push(DbUndo::SetDynamicCount {
                    scope: scope_idx,
                    name,
                    prev,
                });
            }
        }
    }

    pub(crate) fn set_count_dynamic_global(
        &mut self,
        name: String,
        static_val: i32,
        expr: PageExpr,
    ) {
        self.generation += 1;
        for scope_idx in 1..self.counts.len() {
            if let Some(prev) = self.counts[scope_idx].remove(&name) {
                if self.recording {
                    self.undo_log.push(DbUndo::SetCount {
                        scope: scope_idx,
                        name: name.clone(),
                        prev: Some(prev),
                    });
                }
            }
        }
        for scope_idx in 1..self.dynamic_counts.len() {
            if let Some(prev) = self.dynamic_counts[scope_idx].remove(&name) {
                if self.recording {
                    self.undo_log.push(DbUndo::SetDynamicCount {
                        scope: scope_idx,
                        name: name.clone(),
                        prev: Some(prev),
                    });
                }
            }
        }
        if let Some(global_counts) = self.counts.first_mut() {
            let prev = global_counts.insert(name.clone(), static_val);
            if self.recording {
                self.undo_log.push(DbUndo::SetCount {
                    scope: 0,
                    name: name.clone(),
                    prev,
                });
            }
        }
        if let Some(global_dyn) = self.dynamic_counts.first_mut() {
            let prev = global_dyn.insert(name.clone(), expr);
            if self.recording {
                self.undo_log.push(DbUndo::SetDynamicCount {
                    scope: 0,
                    name,
                    prev,
                });
            }
        }
    }

    pub(crate) fn add_counter_reset(&mut self, parent: String, child: String) {
        let children = self.counter_resets.entry(parent.clone()).or_default();
        if !children.contains(&child) {
            self.generation += 1;
            children.push(child.clone());
            if self.recording {
                self.undo_log
                    .push(DbUndo::AddCounterReset { parent, child });
            }
        }
    }

    pub(crate) fn has_chapters(&self) -> bool {
        self.has_chapters
    }

    pub(crate) fn set_has_chapters(&mut self, value: bool) {
        if self.has_chapters != value {
            let prev = self.has_chapters;
            self.has_chapters = value;
            self.generation += 1;
            if self.recording {
                self.undo_log.push(DbUndo::SetHasChapters { prev });
            }
        }
    }

    pub(crate) fn is_twoside(&self) -> bool {
        self.is_twoside
    }

    pub(crate) fn set_is_twoside(&mut self, value: bool) {
        if self.is_twoside != value {
            let prev = self.is_twoside;
            self.is_twoside = value;
            self.generation += 1;
            if self.recording {
                self.undo_log.push(DbUndo::SetIsTwoside { prev });
            }
        }
    }

    pub(crate) fn in_preamble(&self) -> bool {
        self.in_preamble
    }

    pub(crate) fn set_in_preamble(&mut self, value: bool) {
        if self.in_preamble != value {
            let prev = self.in_preamble;
            self.in_preamble = value;
            self.generation += 1;
            if self.recording {
                self.undo_log.push(DbUndo::SetInPreamble { prev });
            }
        }
    }

    pub(crate) fn page_numbering(&self) -> &str {
        &self.page_numbering
    }

    pub(crate) fn set_page_numbering(&mut self, numbering: String) {
        if self.page_numbering != numbering {
            let prev = std::mem::replace(&mut self.page_numbering, numbering);
            self.generation += 1;
            if self.recording {
                self.undo_log.push(DbUndo::SetPageNumbering { prev });
            }
        }
    }

    pub(crate) fn register_theorem_env(&mut self, env: String, counter: Option<String>) {
        let prev = self.theorem_envs.insert(env.clone(), counter);
        self.generation += 1;
        if self.recording {
            self.undo_log
                .push(DbUndo::RestoreTheoremEnv { name: env, prev });
        }
    }

    pub(crate) fn theorem_counter_for_env(&self, env: &str) -> Option<String> {
        match self.theorem_envs.get(env) {
            Some(opt) => opt.clone(),
            None => numbers::is_builtin_numbered_theorem_env(env).then(|| env.to_string()),
        }
    }

    pub(crate) fn native_heading_window(&self) -> Option<NativeHeadingWindow> {
        self.native_heading_window
    }

    pub(crate) fn set_native_heading_window(&mut self, value: Option<NativeHeadingWindow>) {
        if self.native_heading_window != value {
            let prev = std::mem::replace(&mut self.native_heading_window, value);
            if self.recording {
                self.undo_log.push(DbUndo::SetNativeHeadingWindow { prev });
            }
        }
    }

    pub(crate) fn clear_transient_envs(&mut self) {
        self.float_envs.clear();
        self.math_envs.clear();
        self.list_envs.clear();
        self.pending_group_ref_target = None;
        self.native_heading_window = None;
    }

    pub(crate) fn set_ref_target(&mut self, target: RefTarget) {
        self.set_native_heading_window(None);
        let scope_idx = self.ref_targets.len().saturating_sub(1);
        let Some(slot) = self.ref_targets.last_mut() else {
            return;
        };
        let prev = slot.replace(target);
        if self.recording {
            self.undo_log.push(DbUndo::SetRefTarget {
                scope: scope_idx,
                prev,
            });
        }
    }

    pub(crate) fn current_ref_target(&self) -> Option<&RefTarget> {
        self.ref_targets.iter().rev().find_map(|slot| slot.as_ref())
    }

    pub(crate) fn promote_active_native_ref(&mut self) {
        let Some((scope_idx, tokens)) = self
            .ref_targets
            .iter()
            .enumerate()
            .rev()
            .find_map(|(idx, slot)| slot.as_ref().map(|t| (idx, t)))
            .and_then(|(idx, target)| match target {
                RefTarget::Native(Some(tokens)) => Some((idx, tokens.clone())),
                _ => None,
            })
        else {
            return;
        };
        if let Some(slot) = self.ref_targets.get_mut(scope_idx) {
            let prev = slot.replace(RefTarget::SyntheticText(tokens));
            if self.recording {
                self.undo_log.push(DbUndo::SetRefTarget {
                    scope: scope_idx,
                    prev,
                });
            }
        }
    }

    pub(crate) fn promote_native_ref_on_counter_update(&mut self, counter_name: &str) {
        let Some(spec) = numbers::counter_spec(counter_name) else {
            return;
        };
        if matches!(
            spec.sync,
            numbers::CounterSyncKind::Heading
                | numbers::CounterSyncKind::Equation
                | numbers::CounterSyncKind::Figure
                | numbers::CounterSyncKind::Table
                | numbers::CounterSyncKind::Footnote
                | numbers::CounterSyncKind::Page
        ) {
            self.promote_active_native_ref();
        }
    }

    pub(crate) fn alloc_page_cond_id(&mut self, static_val: bool) -> usize {
        let prev_len = self.page_cond_static.len();
        self.page_cond_static.push(static_val);
        if self.recording {
            self.undo_log.push(DbUndo::TruncatePageConds { prev_len });
        }
        prev_len + 1
    }

    pub(crate) fn alloc_page_val_id(&mut self) -> usize {
        let prev = self.next_page_val_id;
        if self.recording {
            self.undo_log.push(DbUndo::RestorePageValId { prev });
        }
        self.next_page_val_id = prev.saturating_add(1);
        self.next_page_val_id
    }

    pub(crate) fn sync_page_conds_from(&mut self, other: &Self) {
        if other.page_cond_static.len() > self.page_cond_static.len() {
            let prev_len = self.page_cond_static.len();
            self.page_cond_static
                .extend_from_slice(&other.page_cond_static[prev_len..]);
            if self.recording {
                self.undo_log.push(DbUndo::TruncatePageConds { prev_len });
            }
        }
        if other.next_page_val_id > self.next_page_val_id {
            let prev = self.next_page_val_id;
            if self.recording {
                self.undo_log.push(DbUndo::RestorePageValId { prev });
            }
            self.next_page_val_id = other.next_page_val_id;
        }
    }

    pub(crate) fn page_cond_static(&self, id: usize) -> bool {
        page_runtime::page_cond_static_at(&self.page_cond_static, id)
    }

    pub(in crate::core::latex2typst::engine) fn same_scope_binding(
        a: Option<&ScopeBinding>,
        b: Option<&ScopeBinding>,
    ) -> bool {
        match (a, b) {
            (None, None) => true,
            (Some(ScopeBinding::Macro(ma)), Some(ScopeBinding::Macro(mb))) => Arc::ptr_eq(ma, mb),
            (Some(ScopeBinding::DynamicMacro(ta)), Some(ScopeBinding::DynamicMacro(tb))) => {
                Arc::ptr_eq(ta, tb)
            }
            (Some(ScopeBinding::CountReg(sa)), Some(ScopeBinding::CountReg(sb))) => sa == sb,
            _ => false,
        }
    }

    pub(in crate::core::latex2typst::engine) fn same_entry_opt(
        a: Option<&Arc<MacroEntry>>,
        b: Option<&Arc<MacroEntry>>,
    ) -> bool {
        match (a, b) {
            (None, None) => true,
            (Some(ea), Some(eb)) => Arc::ptr_eq(ea, eb),
            _ => false,
        }
    }

    pub(in crate::core::latex2typst::engine) fn non_macro_state_eq(&self, other: &Self) -> bool {
        if self.scopes.len() != other.scopes.len()
            || self.counter_resets != other.counter_resets
            || self.theorem_envs != other.theorem_envs
            || self.pending_group_ref_target != other.pending_group_ref_target
            || self.has_chapters != other.has_chapters
            || self.is_twoside != other.is_twoside
            || self.in_preamble != other.in_preamble
            || self.page_numbering != other.page_numbering
            || self.float_envs != other.float_envs
            || self.math_envs != other.math_envs
            || self.list_envs != other.list_envs
        {
            return false;
        }
        if self.native_heading_window == other.native_heading_window
            && self.ref_targets == other.ref_targets
        {
            return true;
        }
        if self.native_heading_window == Some(NativeHeadingWindow::AfterTitle)
            && other.native_heading_window.is_none()
        {
            let mut promoted = self.clone();
            promoted.recording = false;
            promoted.promote_active_native_ref();
            return promoted.ref_targets == other.ref_targets;
        }
        false
    }

    pub(crate) fn set_pending_group_ref_target(&mut self, target: Option<RefTarget>) {
        if self.pending_group_ref_target == target {
            return;
        }
        let prev = std::mem::replace(&mut self.pending_group_ref_target, target);
        if self.recording {
            self.undo_log
                .push(DbUndo::SetPendingGroupRefTarget { prev });
        }
    }

    pub(crate) fn clear_pending_group_ref_target(&mut self) {
        if self.pending_group_ref_target.is_some() {
            self.set_pending_group_ref_target(None);
        }
    }

    pub(crate) fn in_math_env(&self) -> bool {
        !self.math_envs.is_empty()
    }

    pub(crate) fn push_list_env(&mut self, kind: ListEnvKind) {
        self.list_envs.push(kind);
        if self.recording {
            self.undo_log.push(DbUndo::PopListEnv);
        }
    }

    pub(crate) fn pop_list_env(&mut self, expected_enum: bool) {
        let matches_top = self.list_envs.last().is_some_and(|top| {
            if expected_enum {
                matches!(top, ListEnvKind::Enumerate(_))
            } else {
                matches!(top, ListEnvKind::Other)
            }
        });
        if matches_top {
            if let Some(prev) = self.list_envs.pop() {
                if self.recording {
                    self.undo_log.push(DbUndo::PushListEnv(prev));
                }
            }
        }
    }

    pub(crate) fn enum_depth(&self) -> u8 {
        self.list_envs
            .iter()
            .filter(|k| matches!(k, ListEnvKind::Enumerate(_)))
            .count()
            .min(usize::from(u8::MAX)) as u8
    }

    pub(crate) fn current_enum_depth(&self) -> Option<u8> {
        match self.list_envs.last() {
            Some(ListEnvKind::Enumerate(d)) => Some(*d),
            _ => None,
        }
    }

    pub(crate) fn push_float(&mut self, kind: FloatKind) {
        self.float_envs.push(kind);
        if self.recording {
            self.undo_log.push(DbUndo::PopFloat(kind));
        }
    }

    pub(crate) fn pop_float(&mut self, expected: FloatKind) {
        if self.float_envs.last() == Some(&expected) {
            self.float_envs.pop();
            if self.recording {
                self.undo_log.push(DbUndo::PushFloat(expected));
            }
        }
    }

    pub(crate) fn current_float_kind(&self) -> Option<FloatKind> {
        self.float_envs.last().copied()
    }

    pub(crate) fn push_math_env(&mut self, kind: numbers::MathEnvKind, row_stepped: bool) {
        self.math_envs.push(MathEnvState {
            kind,
            scope_depth: self.scopes.len(),
            row_suppressed: false,
            row_stepped,
        });
        if self.recording {
            self.undo_log.push(DbUndo::PopMathEnv);
        }
    }

    pub(crate) fn pop_math_env(&mut self, expected: numbers::MathEnvKind) -> Option<MathEnvState> {
        if self.math_envs.last().is_some_and(|s| s.kind == expected) {
            if let Some(prev) = self.math_envs.pop() {
                if self.recording {
                    self.undo_log.push(DbUndo::PushMathEnv(prev));
                }
                return Some(prev);
            }
        }
        None
    }

    pub(in crate::core::latex2typst::engine) fn update_top_math_env<R>(
        &mut self,
        f: impl FnOnce(&mut MathEnvState) -> R,
    ) -> R {
        let len = self.math_envs.len();
        let last = &mut self.math_envs[len - 1];
        let prev = *last;
        let out = f(last);
        if *last != prev && self.recording {
            self.undo_log.push(DbUndo::SetMathEnv {
                index: len - 1,
                prev,
            });
        }
        out
    }

    pub(crate) fn suppress_current_math_row(&mut self) -> bool {
        if !self
            .math_envs
            .last()
            .is_some_and(|last| last.kind != numbers::MathEnvKind::InnerOrStarred)
        {
            return false;
        }
        self.update_top_math_env(|last| {
            if last.row_suppressed && !last.row_stepped {
                return false;
            }
            let unstep = last.row_stepped;
            last.row_suppressed = true;
            last.row_stepped = false;
            unstep
        })
    }

    pub(crate) fn finish_math_row_on_break(&mut self) -> bool {
        let cur_depth = self.scopes.len();
        if !self.math_envs.last().is_some_and(|last| {
            last.kind == numbers::MathEnvKind::MultiRow && last.scope_depth == cur_depth
        }) {
            return false;
        }
        self.update_top_math_env(|last| {
            let should_step = !last.row_suppressed;
            last.row_suppressed = false;
            should_step
        })
    }

    pub(crate) fn reset_child_counters(&mut self, parent: &str) {
        let mut stack = vec![parent.to_string()];
        let mut visited = std::collections::HashSet::new();
        visited.insert(parent.to_string());
        let mut to_reset = Vec::new();
        while let Some(cur) = stack.pop() {
            if let Some(children) = self.counter_resets.get(&cur) {
                for child in children {
                    if visited.insert(child.clone()) {
                        to_reset.push(child.clone());
                        stack.push(child.clone());
                    }
                }
            }
            for &std_child in numbers::standard_counter_children(&cur, self.has_chapters) {
                if visited.insert(std_child.to_string()) {
                    if self.get_count(&format!("c@{}", std_child)).is_some() {
                        to_reset.push(std_child.to_string());
                    }
                    stack.push(std_child.to_string());
                }
            }
        }
        for child in to_reset {
            self.set_count_global(format!("c@{}", child), 0);
        }
    }

    pub(in crate::core::latex2typst::engine) fn bind_local(
        &mut self,
        name: String,
        binding: ScopeBinding,
    ) {
        self.generation += 1;
        let scope_idx = self.scopes.len().saturating_sub(1);
        let Some(scope) = self.scopes.last_mut() else {
            return;
        };
        let prev = scope.insert(name.clone(), binding);
        if self.recording {
            self.undo_log.push(DbUndo::Set {
                scope: scope_idx,
                name,
                prev,
            });
        }
    }

    pub(in crate::core::latex2typst::engine) fn bind_global(
        &mut self,
        name: String,
        binding: ScopeBinding,
    ) {
        self.generation += 1;
        for scope_idx in 1..self.scopes.len() {
            if let Some(prev) = self.scopes[scope_idx].remove(&name) {
                if self.recording {
                    self.undo_log.push(DbUndo::Set {
                        scope: scope_idx,
                        name: name.clone(),
                        prev: Some(prev),
                    });
                }
            }
        }
        let Some(global_scope) = self.scopes.first_mut() else {
            return;
        };
        let prev = global_scope.insert(name.clone(), binding);
        if self.recording {
            self.undo_log.push(DbUndo::Set {
                scope: 0,
                name,
                prev,
            });
        }
    }

    /// Define a macro in the current scope
    pub fn define(&mut self, name: String, def: MacroDef) {
        let entry = Arc::new(MacroEntry::new(def, &mut self.next_delim_id));
        self.define_entry(name, entry);
    }

    pub(crate) fn define_entry(&mut self, name: String, entry: Arc<MacroEntry>) {
        self.bind_local(name, ScopeBinding::Macro(entry));
    }

    /// Define a global macro (at the bottom of the stack)
    pub fn define_global(&mut self, name: String, def: MacroDef) {
        let entry = Arc::new(MacroEntry::new(def, &mut self.next_delim_id));
        self.define_entry_global(name, entry);
    }

    pub(crate) fn define_entry_global(&mut self, name: String, entry: Arc<MacroEntry>) {
        self.bind_global(name, ScopeBinding::Macro(entry));
    }

    pub(in crate::core::latex2typst::engine) fn bind_dynamic_macro(
        &mut self,
        name: String,
        tree: Arc<DynamicMacroTree>,
    ) {
        self.bind_local(name, ScopeBinding::DynamicMacro(tree));
    }

    pub(in crate::core::latex2typst::engine) fn bind_dynamic_macro_global(
        &mut self,
        name: String,
        tree: Arc<DynamicMacroTree>,
    ) {
        self.bind_global(name, ScopeBinding::DynamicMacro(tree));
    }

    pub(crate) fn bind_count_reg(&mut self, name: String, slot: String) {
        self.bind_local(name, ScopeBinding::CountReg(slot));
    }

    pub(crate) fn bind_count_reg_global(&mut self, name: String, slot: String) {
        self.bind_global(name, ScopeBinding::CountReg(slot));
    }

    pub(in crate::core::latex2typst::engine) fn apply_merged_state(
        &mut self,
        merged_macros: Vec<MergedMacroDiff>,
        merged_counters: Vec<MergedCounterDiff>,
    ) {
        for (name, is_global, binding) in merged_macros {
            match (is_global, binding) {
                (true, ScopeBinding::Macro(entry)) => self.define_entry_global(name, entry),
                (false, ScopeBinding::Macro(entry)) => self.define_entry(name, entry),
                (true, ScopeBinding::DynamicMacro(tree)) => {
                    self.bind_dynamic_macro_global(name, tree);
                }
                (false, ScopeBinding::DynamicMacro(tree)) => self.bind_dynamic_macro(name, tree),
                (true, ScopeBinding::CountReg(slot)) => self.bind_count_reg_global(name, slot),
                (false, ScopeBinding::CountReg(slot)) => self.bind_count_reg(name, slot),
            }
        }
        for (slot, is_global, static_val, expr) in merged_counters {
            if expr.is_dynamic() {
                if is_global {
                    self.set_count_dynamic_global(slot, static_val, expr);
                } else {
                    self.set_count_dynamic(slot, static_val, expr);
                }
            } else if is_global {
                self.set_count_global(slot, static_val);
            } else {
                self.set_count(slot, static_val);
            }
        }
    }

    pub(in crate::core::latex2typst::engine) fn get_binding(
        &self,
        name: &str,
    ) -> Option<&ScopeBinding> {
        for scope in self.scopes.iter().rev() {
            if let Some(binding) = scope.get(name) {
                return Some(binding);
            }
        }
        None
    }

    pub(crate) fn has_macro(&self, name: &str) -> bool {
        matches!(
            self.get_binding(name),
            Some(ScopeBinding::Macro(_) | ScopeBinding::DynamicMacro(_))
        )
    }

    /// Look up a macro definition, searching from innermost to outermost scope
    pub fn get(&self, name: &str) -> Option<&MacroDef> {
        for scope in self.scopes.iter().rev() {
            match scope.get(name) {
                Some(ScopeBinding::Macro(entry)) => return Some(&entry.def),
                Some(ScopeBinding::DynamicMacro(_) | ScopeBinding::CountReg(_)) => return None,
                None => {}
            }
        }
        None
    }

    pub(crate) fn get_entry(&self, name: &str) -> Option<Arc<MacroEntry>> {
        for scope in self.scopes.iter().rev() {
            match scope.get(name) {
                Some(ScopeBinding::Macro(entry)) => return Some(Arc::clone(entry)),
                Some(ScopeBinding::DynamicMacro(_) | ScopeBinding::CountReg(_)) => return None,
                None => {}
            }
        }
        None
    }

    /// Check if a macro is defined
    pub fn is_defined(&self, name: &str) -> bool {
        self.get(name).is_some()
    }

    /// Remove a macro definition
    pub fn undefine(&mut self, name: &str) {
        self.generation += 1;
        let scope_idx = self.scopes.len().saturating_sub(1);
        let Some(scope) = self.scopes.last_mut() else {
            return;
        };
        let prev = scope.remove(name);
        if self.recording && prev.is_some() {
            self.undo_log.push(DbUndo::Set {
                scope: scope_idx,
                name: name.to_string(),
                prev,
            });
        }
    }
}
