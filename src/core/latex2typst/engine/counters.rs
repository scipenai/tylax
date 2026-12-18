//! LaTeX counters, theorems, page numbering, and Typst sync marker emission.

use super::db::{
    FloatKind, LeveledTokens, ListEnvKind, MacroDb, MacroDef, NativeHeadingWindow, RefTarget,
};
use super::expander::{
    Engine, ExpansionConfig, ExpansionContext, ExpansionState, SpecialMacroResult,
};
use super::input::{Collect, InputStack, Place, Runs, BOUNDARY};
use super::numbers;
use super::ops::{
    ConverterOp, ConverterOpTable, CounterFormatTarget, CounterOpKind, DisplaySpec, DisplayTarget,
    NumberingStyle, ResolvedRefTarget,
};
use super::page_runtime::{PageExpr, MAX_PAGE_EXPR_NODES};
use super::token::{TexToken, TokenList};
use super::utils::{self, TokenSource};
use super::EngineWarning;

/// Snapshot of format-sensitive macros before popping a TeX/LaTeX scope.
pub(in crate::core::latex2typst::engine) struct FormatMacroSnapshot {
    thepage: Option<std::sync::Arc<super::db::MacroEntry>>,
    thefootnote: Option<std::sync::Arc<super::db::MacroEntry>>,
}

enum CounterFormatTemplate {
    Bare(NumberingStyle),
    Body(super::ops::FragmentId),
}

impl Engine {
    /// Read an environment name from {envname}
    pub(in crate::core::latex2typst::engine) fn read_env_name<S: TokenSource>(
        &self,
        iter: &mut S,
    ) -> Option<String> {
        utils::skip_spaces_in(iter);

        if iter.peek_token() != Some(&TexToken::BeginGroup) {
            return None;
        }
        iter.next();

        let mut name = String::new();
        let mut depth = 1;

        for token in iter.by_ref() {
            match token {
                TexToken::BeginGroup => depth += 1,
                TexToken::EndGroup => {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
                TexToken::Char(c) => name.push(c),
                TexToken::ControlSeq(s) => {
                    name.push('\\');
                    name.push_str(&s);
                }
                TexToken::Space => name.push(' '),
                _ => {}
            }
        }

        if name.is_empty() {
            None
        } else {
            Some(name.trim().to_string())
        }
    }

    // ========================================================================
    // Environment Handling Helpers
    // ========================================================================

    fn skip_trivia_in(iter: &mut InputStack) {
        while matches!(
            iter.peek_token(),
            Some(TexToken::Space | TexToken::Comment(_))
        ) {
            iter.next();
        }
    }

    fn read_braced_tokens_strict(iter: &mut InputStack) -> Option<Vec<TexToken>> {
        Self::skip_trivia_in(iter);
        if iter.peek_token() != Some(&TexToken::BeginGroup) {
            return None;
        }
        iter.next();
        let mut depth = 1usize;
        let mut tokens = Vec::new();
        for tok in iter.by_ref() {
            match tok {
                TexToken::BeginGroup => {
                    depth += 1;
                    tokens.push(tok);
                }
                TexToken::EndGroup => {
                    depth -= 1;
                    if depth == 0 {
                        return Some(tokens);
                    }
                    tokens.push(tok);
                }
                other => tokens.push(other),
            }
        }
        None
    }

    fn emit_raw_theorem_def(
        &mut self,
        env_name: &str,
        is_starred: bool,
        title_tokens: &[TexToken],
        result: &mut Vec<TexToken>,
    ) {
        if let Some(title) = self.push_converter_fragment(title_tokens) {
            self.emit_op(
                ConverterOp::TheoremDef {
                    env_name: env_name.to_string(),
                    title,
                    starred: is_starred,
                },
                result,
            );
        }
    }

    pub(in crate::core::latex2typst::engine) fn handle_newtheorem(
        &mut self,
        iter: &mut InputStack,
        place: &Place,
        emit_sync: bool,
        result: &mut Vec<TexToken>,
    ) {
        iter.keep_tokens();
        Self::skip_trivia_in(iter);
        let is_starred = if iter.peek_token() == Some(&TexToken::Char('*')) {
            iter.next();
            true
        } else {
            false
        };
        let Some(env_tokens) = Self::read_braced_tokens_strict(iter) else {
            let kept = iter.take_kept_tokens();
            result.push(TexToken::ControlSeq("newtheorem".to_string()));
            result.extend(kept);
            return;
        };
        let Some(env_name) = self
            .tokens_to_counter_name(&env_tokens, iter, place)
            .filter(|s| !s.is_empty())
        else {
            let kept = iter.take_kept_tokens();
            result.push(TexToken::ControlSeq("newtheorem".to_string()));
            result.extend(kept);
            return;
        };

        Self::skip_trivia_in(iter);
        let shared = if !is_starred && iter.peek_token() == Some(&TexToken::Char('[')) {
            iter.next();
            let (toks, status) = utils::read_until_char_checked(iter, ']');
            if status != utils::ReadLimit::Closed {
                let kept = iter.take_kept_tokens();
                result.push(TexToken::ControlSeq("newtheorem".to_string()));
                result.extend(kept);
                return;
            }
            self.tokens_to_counter_name(toks.as_slice(), iter, place)
                .filter(|s| !s.is_empty())
        } else {
            None
        };

        let Some(title_tokens) = Self::read_braced_tokens_strict(iter) else {
            let kept = iter.take_kept_tokens();
            result.push(TexToken::ControlSeq("newtheorem".to_string()));
            result.extend(kept);
            return;
        };

        Self::skip_trivia_in(iter);
        let within =
            if !is_starred && shared.is_none() && iter.peek_token() == Some(&TexToken::Char('[')) {
                iter.next();
                let (toks, status) = utils::read_until_char_checked(iter, ']');
                if status != utils::ReadLimit::Closed {
                    let kept = iter.take_kept_tokens();
                    result.push(TexToken::ControlSeq("newtheorem".to_string()));
                    result.extend(kept);
                    return;
                }
                self.tokens_to_counter_name(toks.as_slice(), iter, place)
                    .filter(|s| !s.is_empty())
            } else {
                None
            };

        let kept = iter.take_kept_tokens();
        if is_starred {
            self.state.db.register_theorem_env(env_name.clone(), None);
        } else if let Some(ref shared_ctr) = shared {
            self.state
                .db
                .register_theorem_env(env_name.clone(), Some(shared_ctr.clone()));
            let the_name = format!("the{}", env_name);
            if self.state.db.get(&the_name).is_none() {
                self.ensure_standard_the_macro(shared_ctr);
                self.state.db.define_global(
                    the_name,
                    MacroDef::new(
                        0,
                        TokenList::from_vec(vec![TexToken::ControlSeq(format!(
                            "the{}",
                            shared_ctr
                        ))]),
                    ),
                );
            }
        } else {
            let key = format!("c@{}", env_name);
            self.state.db.set_count_global(key.clone(), 0);
            self.state.db.bind_count_reg_global(key.clone(), key);
            let body = if let Some(ref parent) = within {
                self.state
                    .db
                    .add_counter_reset(parent.clone(), env_name.clone());
                self.ensure_standard_the_macro(parent);
                Self::hierarchical_the_body(&format!("the{}", parent), &env_name)
            } else {
                Self::format_counter_macro_tokens("arabic", &env_name)
            };
            self.state.db.define_global(
                format!("the{}", env_name),
                MacroDef::new(0, TokenList::from_vec(body)),
            );
            self.state
                .db
                .register_theorem_env(env_name.clone(), Some(env_name.clone()));
        }

        if !emit_sync {
            result.push(TexToken::ControlSeq("newtheorem".to_string()));
            result.extend(kept);
            return;
        }
        let expanded_title = self.collect_expanded_tokens(title_tokens, iter, place);
        self.emit_raw_theorem_def(&env_name, is_starred, &expanded_title, result);
    }

    /// Handle `\begin{envname}` (read at `place`) - expands environment start
    /// if defined as a macro, writing to `result`. The begin code counts as
    /// a replacement text for the limits; a refused environment is opened
    /// without it. Either way the environment is recorded as open (see
    /// [`InputStack::open_env`]).
    pub(in crate::core::latex2typst::engine) fn handle_begin_environment(
        &mut self,
        env_name: &str,
        iter: &mut InputStack,
        place: &Place,
        suppress_sync: bool,
        emit_sync: bool,
        result: &mut Vec<TexToken>,
    ) {
        let math_kind = numbers::classify_math_env(env_name);
        if !suppress_sync && env_name == "document" {
            self.state.db.set_in_preamble(false);
        }
        let Some(entry) = self.state.db.get_entry(env_name) else {
            if !suppress_sync {
                match env_name {
                    "figure" | "figure*" => self.state.db.push_float(FloatKind::Figure),
                    "table" | "table*" => self.state.db.push_float(FloatKind::Table),
                    "enumerate" => {
                        let depth = self.state.db.enum_depth();
                        self.state.db.push_list_env(ListEnvKind::Enumerate(depth));
                        if let Some(ctr) = numbers::enum_counter_name(depth) {
                            self.state.db.set_count_global(format!("c@{}", ctr), 0);
                            self.ensure_standard_the_macro(ctr);
                        }
                    }
                    "itemize" | "description" => {
                        self.state.db.push_list_env(ListEnvKind::Other);
                    }
                    _ => {}
                }
            }
            if env_name != "document" {
                self.state.db.push_scope();
                iter.open_raw_env(env_name);
            }
            let mut pending_thm_num: Option<Vec<TexToken>> = None;
            if !suppress_sync {
                if matches!(env_name, "figure" | "figure*" | "table" | "table*") {
                    self.state.db.set_ref_target(RefTarget::Native(None));
                }
                if let Some(kind) = math_kind {
                    let row_stepped = kind == numbers::MathEnvKind::ImmediateSingle;
                    if row_stepped {
                        self.step_standard_counter("equation");
                        if emit_sync {
                            if let Some(display) = self.float_or_eq_dyn_expr("equation", false) {
                                self.emit_op(
                                    ConverterOp::NextElementDisplay {
                                        target: DisplayTarget::Equation,
                                        display,
                                    },
                                    result,
                                );
                            }
                        }
                    } else if emit_sync && kind == numbers::MathEnvKind::MultiRow {
                        if let Some(display) = self.float_or_eq_dyn_expr("equation", true) {
                            self.emit_op(
                                ConverterOp::NextElementDisplay {
                                    target: DisplayTarget::EquationBase,
                                    display,
                                },
                                result,
                            );
                        }
                    }
                    self.state.db.push_math_env(kind, row_stepped);
                    if kind != numbers::MathEnvKind::InnerOrStarred {
                        self.state.db.set_ref_target(RefTarget::Native(None));
                    }
                }
                if let Some(thm_ctr) = self.state.db.theorem_counter_for_env(env_name) {
                    self.step_standard_counter(&thm_ctr);
                    if emit_sync {
                        let key = format!("c@{}", thm_ctr);
                        if let Some(expr) = self
                            .state
                            .db
                            .get_count_expr_slot(&key)
                            .filter(PageExpr::is_dynamic)
                        {
                            self.emit_counter_sync_expr(
                                emit_sync, &thm_ctr, true, &expr, place, result,
                            );
                        } else {
                            let next = self.state.db.get_count_or_standard_slot(&key).unwrap_or(0);
                            self.emit_counter_sync(emit_sync, &thm_ctr, next, true, result);
                        }
                        self.maybe_sync_thepage_on_counter(&thm_ctr, emit_sync, place, result);
                        let tokens = self.eval_counter_label(&thm_ctr, iter, place);
                        self.state
                            .db
                            .set_ref_target(RefTarget::SyntheticText(tokens.clone()));
                        pending_thm_num = Some(tokens);
                    }
                }
            }
            if let Some(num_tokens) = pending_thm_num {
                if let Some(frag) = self.push_converter_fragment(&num_tokens) {
                    self.emit_op(
                        ConverterOp::NextElementDisplay {
                            target: DisplayTarget::Theorem,
                            display: DisplaySpec::Explicit(frag),
                        },
                        result,
                    );
                }
            }
            result.extend(self.emit_begin_env_tokens(env_name));
            return;
        };
        if iter.refusing {
            let rem = iter.take_refused_remaining();
            if place.doc {
                result.extend(self.emit_begin_env_tokens(env_name));
                iter.drain_raw_tokens(rem, result);
            } else {
                let mut sink = Vec::new();
                iter.drain_raw_tokens(rem, &mut sink);
            }
            self.state.db.push_scope();
            iter.open_raw_env(env_name);
            return;
        }
        let Some((parsed, _)) = self.read_use(iter, &entry, place, env_name) else {
            self.state.db.push_scope();
            result.push(TexToken::BeginGroup);
            iter.open_env(env_name);
            return;
        };
        match parsed {
            Ok(args) => {
                let cost = Self::expansion_cost(&entry.def.body, &args.list, args.default_used);
                if self.charge(cost, env_name, place, iter) {
                    let body = self.substitute_args(&entry.def.body, &args);
                    let expansion = iter.new_expansion(Some(env_name), place.level, args.parent);
                    iter.push_expansion(body, args.level, expansion, Some(Collect::BeginEnv));
                    iter.open_env(env_name);
                }
            }
            Err(args_err) => {
                let error_kind = Self::convert_macro_error(&args_err.error);
                self.push_warning(EngineWarning::ArgumentParsingFailed {
                    macro_name: env_name.to_string(),
                    error_kind,
                });
                result.extend(self.emit_begin_env_tokens(env_name));
                result.extend(args_err.consumed);
                if let Some(tail) = args_err.tail {
                    Self::isolate_runaway_tail(iter, tail, result);
                }
                self.state.db.push_scope();
                iter.open_raw_env(env_name);
            }
        }
    }

    /// Handle `\end{envname}` (read at `place`) - expands environment end if
    /// defined as a macro, writing to `result`. The end code is limited like
    /// the begin code; a refused environment is closed without it. Only the
    /// group of an environment of that name that is open is closed, after
    /// the end code (as LaTeX checks the name after running it): an `\end`
    /// that has no `\begin`, such as one that ends itself again in its own
    /// end code, closes no group.
    pub(in crate::core::latex2typst::engine) fn handle_end_environment(
        &mut self,
        env_name: &str,
        iter: &mut InputStack,
        place: &Place,
        suppress_sync: bool,
        emit_sync: bool,
        result: &mut Vec<TexToken>,
    ) {
        if iter.top_matching_env_is_raw(env_name) {
            if !suppress_sync {
                self.pop_env_tracking(env_name);
            }
            let prev_fmt = self.snapshot_format_macros();
            let restored = self.close_env(env_name, iter, result);
            result.extend(self.emit_end_env_tokens(env_name));
            self.emit_restored_counter_syncs(emit_sync, restored, place, result);
            self.emit_restored_format_syncs(prev_fmt, emit_sync, place, result);
            return;
        }
        let end_macro_name = format!("end{}", env_name);
        let Some(entry) = self.state.db.get_entry(&end_macro_name) else {
            if !suppress_sync {
                self.pop_env_tracking(env_name);
            }
            result.extend(self.emit_end_env_tokens(env_name));
            return;
        };
        if !self.may_expand(place, Some(&end_macro_name), false, iter) {
            let prev_fmt = self.snapshot_format_macros();
            let restored = self.close_env(env_name, iter, result);
            self.emit_restored_counter_syncs(emit_sync, restored, place, result);
            self.emit_restored_format_syncs(prev_fmt, emit_sync, place, result);
            return;
        }
        let cost = entry
            .def
            .body
            .as_slice()
            .iter()
            .filter(|t| **t != BOUNDARY)
            .count();
        if self.charge(cost, &end_macro_name, place, iter) {
            let body = Runs::of(entry.def.body.as_slice().to_vec(), false).finish();
            let expansion =
                iter.new_expansion(Some(&end_macro_name), place.level, place.src.clone());
            let collect = Collect::EndEnv {
                name: env_name.to_string(),
            };
            iter.push_expansion(body, place.level + 1, expansion, Some(collect));
        }
    }

    /// Emit raw tokens for `\begin{envname}` (when not expanding).
    fn emit_begin_env_tokens(&self, env_name: &str) -> Vec<TexToken> {
        let mut tokens = vec![
            TexToken::ControlSeq("begin".to_string()),
            TexToken::BeginGroup,
        ];
        for c in env_name.chars() {
            tokens.push(TexToken::Char(c));
        }
        tokens.push(TexToken::EndGroup);
        tokens
    }

    /// Emit raw tokens for `\end{envname}` (when not expanding).
    fn emit_end_env_tokens(&self, env_name: &str) -> Vec<TexToken> {
        let mut tokens = vec![
            TexToken::ControlSeq("end".to_string()),
            TexToken::BeginGroup,
        ];
        for c in env_name.chars() {
            tokens.push(TexToken::Char(c));
        }
        tokens.push(TexToken::EndGroup);
        tokens
    }

    pub(in crate::core::latex2typst::engine) fn tokens_to_counter_name(
        &mut self,
        content: &[TexToken],
        iter: &mut InputStack,
        place: &Place,
    ) -> Option<String> {
        let mut name = String::new();
        if !content.iter().any(|t| matches!(t, TexToken::ControlSeq(_))) {
            for t in content {
                match t {
                    TexToken::Char(c) => name.push(*c),
                    TexToken::Space => name.push(' '),
                    _ => {}
                }
            }
        } else {
            let mut sub_input = InputStack::new(content.to_vec(), place.level);
            sub_input.set_at_letter(self.state.at_is_letter);
            let mut steps = self.default_number_steps();
            while steps > 0 && !sub_input.exceeded {
                if self.expand_for_number(&mut sub_input, &mut steps) {
                    continue;
                }
                let Some(tok) = sub_input.next() else {
                    break;
                };
                steps -= 1;
                match tok {
                    TexToken::Char(c) => name.push(c),
                    TexToken::Space => name.push(' '),
                    TexToken::ControlSeq(s) => name.push_str(&s),
                    _ => {}
                }
            }
            if sub_input.exceeded {
                iter.exceeded = true;
                iter.runaway |= sub_input.runaway;
                return None;
            }
        }
        let trimmed = name.trim().to_string();
        (!trimmed.is_empty()).then_some(trimmed)
    }

    pub(in crate::core::latex2typst::engine) fn read_balanced_bracket_opt_with_raw(
        iter: &mut InputStack,
    ) -> Option<(LeveledTokens, LeveledTokens)> {
        if !Self::next_significant_token_is_char(iter, '[') {
            return None;
        }
        let mut raw = Vec::new();
        while matches!(
            iter.peek_token(),
            Some(TexToken::Space | TexToken::Comment(_))
        ) {
            let tok = iter.next().expect("peek succeeded");
            raw.push((tok, iter.place()));
        }
        if iter.peek_token() != Some(&TexToken::Char('[')) {
            if !raw.is_empty() {
                iter.push_leveled(raw);
            }
            return None;
        }
        let open_tok = iter.next().expect("peek succeeded");
        raw.push((open_tok, iter.place()));
        let mut inner = Vec::new();
        let mut brace_depth = 0usize;
        while let Some(tok) = iter.next() {
            let tok_place = iter.place();
            raw.push((tok.clone(), tok_place.clone()));
            match &tok {
                TexToken::BeginGroup => {
                    brace_depth += 1;
                    inner.push((tok, tok_place));
                }
                TexToken::EndGroup => {
                    if brace_depth == 0 {
                        iter.push_leveled(raw);
                        return None;
                    }
                    brace_depth -= 1;
                    inner.push((tok, tok_place));
                }
                TexToken::Char(']') if brace_depth == 0 => {
                    return Some((inner, raw));
                }
                _ => inner.push((tok, tok_place)),
            }
        }
        iter.push_leveled(raw);
        None
    }

    pub(in crate::core::latex2typst::engine) fn format_explicit_footnote_label(
        &mut self,
        opt_tokens: &LeveledTokens,
        parent_input: &mut InputStack,
        place: &Place,
    ) -> Vec<TexToken> {
        let plain: Vec<TexToken> = opt_tokens.iter().map(|(t, _)| t.clone()).collect();
        self.ensure_standard_the_macro("footnote");
        let allow_dynamic = !self.state.db.in_preamble();
        if let Some(expr) =
            self.eval_full_number_tokens_expr(plain.clone(), place, parent_input, allow_dynamic)
        {
            let cur_page = self
                .state
                .db
                .get_count_or_standard_slot("c@page")
                .unwrap_or(1);
            if let Some(val) = expr
                .eval_static(cur_page, &self.state.db.page_cond_static)
                .map(numbers::clamp_i32)
            {
                self.state.db.push_scope();
                if allow_dynamic && expr.is_dynamic() && expr.node_count() <= MAX_PAGE_EXPR_NODES {
                    self.state
                        .db
                        .set_count_dynamic("c@footnote".to_string(), val, expr);
                } else {
                    self.state.db.set_count("c@footnote".to_string(), val);
                }
                let tokens = self.eval_counter_label("footnote", parent_input, place);
                self.state.db.pop_scope();
                // Valid empty labels (e.g. `<= 0` under `\roman{footnote}`) must remain
                // empty rather than falling back to the unformatted numeric argument.
                return tokens;
            }
        }
        let expanded = self.collect_expanded_tokens(plain.clone(), parent_input, place);
        if expanded.is_empty() {
            plain
        } else {
            expanded
        }
    }

    fn hierarchical_the_body(parent_the: &str, child: &str) -> Vec<TexToken> {
        let mut tokens = vec![
            TexToken::ControlSeq(parent_the.to_string()),
            TexToken::Char('.'),
            TexToken::ControlSeq("arabic".to_string()),
            TexToken::BeginGroup,
        ];
        tokens.extend(child.chars().map(TexToken::Char));
        tokens.push(TexToken::EndGroup);
        tokens
    }

    fn chapter_conditional_the_body(counter: &str) -> Vec<TexToken> {
        let mut tokens = vec![
            TexToken::ControlSeq("ifnum".to_string()),
            TexToken::ControlSeq("value".to_string()),
            TexToken::BeginGroup,
            TexToken::Char('c'),
            TexToken::Char('h'),
            TexToken::Char('a'),
            TexToken::Char('p'),
            TexToken::Char('t'),
            TexToken::Char('e'),
            TexToken::Char('r'),
            TexToken::EndGroup,
            TexToken::Char('>'),
            TexToken::Char('0'),
            TexToken::Space,
            TexToken::ControlSeq("thechapter".to_string()),
            TexToken::Char('.'),
            TexToken::ControlSeq("fi".to_string()),
            TexToken::ControlSeq("arabic".to_string()),
            TexToken::BeginGroup,
        ];
        tokens.extend(counter.chars().map(TexToken::Char));
        tokens.push(TexToken::EndGroup);
        tokens
    }

    pub(in crate::core::latex2typst::engine) fn format_counter_macro_tokens(
        cmd: &str,
        counter: &str,
    ) -> Vec<TexToken> {
        let mut tokens = vec![TexToken::ControlSeq(cmd.to_string()), TexToken::BeginGroup];
        tokens.extend(counter.chars().map(TexToken::Char));
        tokens.push(TexToken::EndGroup);
        tokens
    }

    pub(in crate::core::latex2typst::engine) fn default_standard_the_macro_tokens(
        &self,
        counter: &str,
    ) -> Vec<TexToken> {
        let Some(spec) = numbers::counter_spec(counter) else {
            return Self::format_counter_macro_tokens("arabic", counter);
        };
        match spec.the_format {
            numbers::CounterTheFormat::None | numbers::CounterTheFormat::Arabic => {
                Self::format_counter_macro_tokens("arabic", counter)
            }
            numbers::CounterTheFormat::UpperRoman => {
                Self::format_counter_macro_tokens("Roman", counter)
            }
            numbers::CounterTheFormat::LowerAlph => {
                Self::format_counter_macro_tokens("alph", counter)
            }
            numbers::CounterTheFormat::LowerRoman => {
                Self::format_counter_macro_tokens("roman", counter)
            }
            numbers::CounterTheFormat::UpperAlph => {
                Self::format_counter_macro_tokens("Alph", counter)
            }
            numbers::CounterTheFormat::Hierarchical {
                parent_the,
                only_with_chapters,
            } => {
                if !only_with_chapters || self.state.db.has_chapters() {
                    Self::hierarchical_the_body(parent_the, counter)
                } else {
                    Self::format_counter_macro_tokens("arabic", counter)
                }
            }
            numbers::CounterTheFormat::ChapterConditional => {
                if self.state.db.has_chapters() {
                    Self::chapter_conditional_the_body(counter)
                } else {
                    Self::format_counter_macro_tokens("arabic", counter)
                }
            }
        }
    }

    pub(in crate::core::latex2typst::engine) fn standard_the_macro_tokens(
        &mut self,
        counter: &str,
    ) -> Vec<TexToken> {
        if let Some(spec) = numbers::counter_spec(counter) {
            match spec.the_format {
                numbers::CounterTheFormat::Hierarchical {
                    parent_the,
                    only_with_chapters,
                } if !only_with_chapters || self.state.db.has_chapters() => {
                    if let Some(parent_ctr) = parent_the.strip_prefix("the") {
                        self.ensure_standard_the_macro(parent_ctr);
                    }
                }
                numbers::CounterTheFormat::ChapterConditional if self.state.db.has_chapters() => {
                    self.ensure_standard_the_macro("chapter");
                }
                _ => {}
            }
        }
        self.default_standard_the_macro_tokens(counter)
    }

    pub(in crate::core::latex2typst::engine) fn implicit_the_macro_def(
        &self,
        name: &str,
    ) -> Option<MacroDef> {
        let ctr = name.strip_prefix("the")?;
        if ctr == "page" {
            return None;
        }
        if numbers::has_standard_the_macro(ctr) {
            Some(MacroDef::new(
                0,
                TokenList::from_vec(self.default_standard_the_macro_tokens(ctr)),
            ))
        } else if self.state.db.get_count_slot(&format!("c@{ctr}")).is_some() {
            Some(MacroDef::new(
                0,
                TokenList::from_vec(Self::format_counter_macro_tokens("arabic", ctr)),
            ))
        } else {
            None
        }
    }

    pub(in crate::core::latex2typst::engine) fn ensure_standard_the_macro(
        &mut self,
        counter: &str,
    ) {
        if counter != "page" && numbers::has_standard_the_macro(counter) {
            let the_name = format!("the{}", counter);
            if self.state.db.get(&the_name).is_none() {
                let body = self.standard_the_macro_tokens(counter);
                self.state
                    .db
                    .define_global(the_name, MacroDef::new(0, TokenList::from_vec(body)));
            }
        }
    }

    pub(in crate::core::latex2typst::engine) fn peek_documentclass_info(
        input: &InputStack,
    ) -> Option<(String, Option<String>)> {
        let mut iter = input.upcoming_tokens();
        let mut cur = iter.next();
        while matches!(cur.as_deref(), Some(TexToken::Space | TexToken::Comment(_))) {
            cur = iter.next();
        }
        let mut options = None;
        if matches!(cur.as_deref(), Some(TexToken::Char('['))) {
            let mut opts = String::new();
            let mut bracket_depth = 1usize;
            while bracket_depth > 0 {
                match iter.next().as_deref() {
                    Some(TexToken::Char('[')) => bracket_depth += 1,
                    Some(TexToken::Char(']')) => bracket_depth -= 1,
                    Some(TexToken::Char(c)) if bracket_depth == 1 => opts.push(*c),
                    Some(TexToken::Space) if bracket_depth == 1 => opts.push(' '),
                    Some(_) => {}
                    None => return None,
                }
            }
            options = Some(opts);
            cur = iter.next();
            while matches!(cur.as_deref(), Some(TexToken::Space | TexToken::Comment(_))) {
                cur = iter.next();
            }
        }
        if !matches!(cur.as_deref(), Some(TexToken::BeginGroup)) {
            return None;
        }
        let mut name = String::new();
        let mut brace_depth = 1usize;
        for tok in iter {
            match tok.as_ref() {
                TexToken::BeginGroup => brace_depth += 1,
                TexToken::EndGroup => {
                    brace_depth -= 1;
                    if brace_depth == 0 {
                        break;
                    }
                }
                TexToken::Char(c) if brace_depth == 1 => name.push(*c),
                _ => {}
            }
        }
        let trimmed = name.trim();
        (!trimmed.is_empty()).then(|| (trimmed.to_string(), options))
    }

    pub(in crate::core::latex2typst::engine) fn advance_native_heading_window(
        &mut self,
        token: &TexToken,
    ) {
        let Some(window) = self.state.db.native_heading_window() else {
            return;
        };
        if let TexToken::ControlSeq(name) = token {
            if self.state.db.has_macro(name)
                || self.is_expandable_special(name)
                || matches!(name.as_str(), "expandafter" | "csname")
            {
                return;
            }
        }
        match window {
            NativeHeadingWindow::AwaitStart => match token {
                TexToken::Space | TexToken::Comment(_) => {}
                TexToken::Char('[') => {
                    self.state
                        .db
                        .set_native_heading_window(Some(NativeHeadingWindow::InOptArg {
                            bracket_depth: 1,
                            brace_depth: 0,
                        }));
                }
                TexToken::BeginGroup => {
                    self.state.db.set_native_heading_window(Some(
                        NativeHeadingWindow::InTitleArg { brace_depth: 1 },
                    ));
                }
                _ => {
                    self.state
                        .db
                        .set_native_heading_window(Some(NativeHeadingWindow::AfterTitle));
                }
            },
            NativeHeadingWindow::InOptArg {
                mut bracket_depth,
                mut brace_depth,
            } => {
                match token {
                    TexToken::BeginGroup => brace_depth += 1,
                    TexToken::EndGroup => brace_depth = brace_depth.saturating_sub(1),
                    TexToken::Char('[') if brace_depth == 0 => bracket_depth += 1,
                    TexToken::Char(']') if brace_depth == 0 => bracket_depth -= 1,
                    _ => {}
                }
                let next = if bracket_depth == 0 {
                    Some(NativeHeadingWindow::AwaitStart)
                } else {
                    Some(NativeHeadingWindow::InOptArg {
                        bracket_depth,
                        brace_depth,
                    })
                };
                self.state.db.set_native_heading_window(next);
            }
            NativeHeadingWindow::InTitleArg { mut brace_depth } => {
                match token {
                    TexToken::BeginGroup => brace_depth += 1,
                    TexToken::EndGroup => brace_depth -= 1,
                    _ => {}
                }
                let next = if brace_depth == 0 {
                    Some(NativeHeadingWindow::AfterTitle)
                } else {
                    Some(NativeHeadingWindow::InTitleArg { brace_depth })
                };
                self.state.db.set_native_heading_window(next);
            }
            NativeHeadingWindow::AfterTitle => match token {
                TexToken::Space | TexToken::Comment(_) => {}
                TexToken::ControlSeq(name) if name == "label" => {}
                _ => {
                    self.state.db.set_native_heading_window(None);
                    self.state.db.promote_active_native_ref();
                }
            },
        }
    }

    pub(in crate::core::latex2typst::engine) fn pop_env_tracking(&mut self, env_name: &str) {
        match env_name {
            "figure" | "figure*" => self.state.db.pop_float(FloatKind::Figure),
            "table" | "table*" => self.state.db.pop_float(FloatKind::Table),
            "enumerate" => self.state.db.pop_list_env(true),
            "itemize" | "description" => self.state.db.pop_list_env(false),
            _ => {}
        }
        if let Some(kind) = numbers::classify_math_env(env_name) {
            if let Some(state) = self.state.db.pop_math_env(kind) {
                if matches!(
                    state.kind,
                    numbers::MathEnvKind::MultiRow | numbers::MathEnvKind::DeferredSingle
                ) && !state.row_suppressed
                {
                    self.step_standard_counter("equation");
                }
            }
        }
    }

    pub(in crate::core::latex2typst::engine) fn suppress_current_math_row_counter(&mut self) {
        if self.state.db.suppress_current_math_row() {
            self.unstep_standard_counter("equation");
        }
    }

    pub(in crate::core::latex2typst::engine) fn step_standard_counter(&mut self, name: &str) {
        let key = format!("c@{}", name);
        let cur = self.state.db.get_count_or_standard_slot(&key).unwrap_or(0);
        let next = cur.saturating_add(1);
        let next_expr = self
            .state
            .db
            .get_count_expr_slot(&key)
            .unwrap_or(PageExpr::Const(i64::from(cur)))
            .add(PageExpr::Const(1));
        if next_expr.is_dynamic() && next_expr.node_count() <= MAX_PAGE_EXPR_NODES {
            self.state.db.set_count_dynamic_global(key, next, next_expr);
        } else {
            self.state.db.set_count_global(key, next);
        }
        self.ensure_standard_the_macro(name);
        self.state.db.reset_child_counters(name);
    }

    pub(in crate::core::latex2typst::engine) fn unstep_standard_counter(&mut self, name: &str) {
        let key = format!("c@{}", name);
        let cur = self.state.db.get_count_or_standard_slot(&key).unwrap_or(0);
        let prev = cur.saturating_sub(1);
        let prev_expr = self
            .state
            .db
            .get_count_expr_slot(&key)
            .unwrap_or(PageExpr::Const(i64::from(cur)))
            .sub(PageExpr::Const(1));
        if prev_expr.is_dynamic() && prev_expr.node_count() <= MAX_PAGE_EXPR_NODES {
            self.state.db.set_count_dynamic_global(key, prev, prev_expr);
        } else {
            self.state.db.set_count_global(key, prev);
        }
    }

    pub(in crate::core::latex2typst::engine) fn handle_appendix_counters(&mut self) {
        let target = if self.state.db.has_chapters() {
            "chapter"
        } else {
            "section"
        };
        self.state.db.set_count_global(format!("c@{}", target), 0);
        if target == "chapter" {
            self.state.db.set_count_global("c@section".to_string(), 0);
            self.ensure_standard_the_macro("section");
        } else {
            self.state
                .db
                .set_count_global("c@subsection".to_string(), 0);
        }
        let body = Self::format_counter_macro_tokens("Alph", target);
        self.state.db.define_global(
            format!("the{}", target),
            MacroDef::new(0, TokenList::from_vec(body)),
        );
    }

    pub(in crate::core::latex2typst::engine) fn heading_level_exprs(
        &self,
        cmd_name: &str,
    ) -> Option<Vec<PageExpr>> {
        let has_chapters = self.state.db.has_chapters();
        let ctrs: &[&str] = match (has_chapters, cmd_name) {
            (true, "chapter") => &["chapter"],
            (true, "section") => &["chapter", "section"],
            (true, "subsection") => &["chapter", "section", "subsection"],
            (true, "subsubsection") => &["chapter", "section", "subsection", "subsubsection"],
            (true, "paragraph") => &[
                "chapter",
                "section",
                "subsection",
                "subsubsection",
                "paragraph",
            ],
            (false, "section") => &["section"],
            (false, "subsection") => &["section", "subsection"],
            (false, "subsubsection") => &["section", "subsection", "subsubsection"],
            (false, "paragraph") => &["section", "subsection", "subsubsection", "paragraph"],
            _ => return None,
        };
        let mut any_dynamic = false;
        let mut any_needs_signed_override = false;
        let mut exprs = Vec::with_capacity(ctrs.len());
        for (idx, ctr) in ctrs.iter().enumerate() {
            let slot = format!("c@{}", ctr);
            let expr = self.state.db.get_count_expr_slot(&slot).unwrap_or_else(|| {
                PageExpr::Const(i64::from(
                    self.state.db.get_count_or_standard_slot(&slot).unwrap_or(0),
                ))
            });
            any_dynamic |= expr.is_dynamic();
            any_needs_signed_override |= if idx + 1 == ctrs.len() {
                expr.may_be_non_positive()
            } else {
                expr.may_be_negative()
            };
            exprs.push(expr);
        }
        if any_dynamic && any_needs_signed_override {
            Some(exprs)
        } else {
            None
        }
    }

    pub(in crate::core::latex2typst::engine) fn float_or_eq_dyn_expr(
        &self,
        ctr: &str,
        add_one_for_check: bool,
    ) -> Option<DisplaySpec> {
        let slot = format!("c@{}", ctr);
        let val_expr = self.state.db.get_count_expr_slot(&slot).unwrap_or_else(|| {
            PageExpr::Const(i64::from(
                self.state.db.get_count_or_standard_slot(&slot).unwrap_or(0),
            ))
        });
        let check_expr = if add_one_for_check {
            val_expr.clone().add(PageExpr::Const(1))
        } else {
            val_expr.clone()
        };
        if self.state.db.has_chapters() {
            let ch_expr = self
                .state
                .db
                .get_count_expr_slot("c@chapter")
                .unwrap_or_else(|| {
                    PageExpr::Const(i64::from(
                        self.state
                            .db
                            .get_count_or_standard_slot("c@chapter")
                            .unwrap_or(0),
                    ))
                });
            if (val_expr.is_dynamic() || ch_expr.is_dynamic())
                && (check_expr.may_be_non_positive() || ch_expr.may_be_negative())
            {
                Some(DisplaySpec::DynamicArray(vec![ch_expr, val_expr]))
            } else {
                None
            }
        } else if val_expr.is_dynamic() && check_expr.may_be_non_positive() {
            Some(DisplaySpec::Dynamic(val_expr))
        } else {
            None
        }
    }

    pub(in crate::core::latex2typst::engine) fn emit_counter_sync(
        &mut self,
        emit_sync: bool,
        name: &str,
        value: i32,
        reset_children: bool,
        result: &mut Vec<TexToken>,
    ) {
        if !emit_sync || !numbers::is_typst_synced_counter(name) {
            return;
        }
        self.state.db.promote_native_ref_on_counter_update(name);
        let kind = if reset_children {
            CounterOpKind::Step(value)
        } else {
            CounterOpKind::Set(value)
        };
        self.emit_op(
            ConverterOp::CounterUpdate {
                counter: name.to_string(),
                kind,
            },
            result,
        );
    }

    pub(in crate::core::latex2typst::engine) fn emit_counter_add(
        &mut self,
        emit_sync: bool,
        name: &str,
        delta: i32,
        result: &mut Vec<TexToken>,
    ) {
        if !emit_sync || !numbers::is_typst_synced_counter(name) {
            return;
        }
        self.state.db.promote_native_ref_on_counter_update(name);
        self.emit_op(
            ConverterOp::CounterUpdate {
                counter: name.to_string(),
                kind: CounterOpKind::Add(delta),
            },
            result,
        );
    }

    pub(in crate::core::latex2typst::engine) fn emit_counter_sync_expr(
        &mut self,
        emit_sync: bool,
        name: &str,
        reset_children: bool,
        expr: &PageExpr,
        _place: &Place,
        result: &mut Vec<TexToken>,
    ) {
        if !emit_sync || !numbers::is_typst_synced_counter(name) {
            return;
        }
        self.state.db.promote_native_ref_on_counter_update(name);
        self.emit_op(
            ConverterOp::SyncCounterExpr {
                counter: name.to_string(),
                reset_children,
                expr: expr.clone(),
            },
            result,
        );
    }

    pub(in crate::core::latex2typst::engine) fn emit_restored_counter_syncs(
        &mut self,
        emit_sync: bool,
        restored: Vec<(String, i32)>,
        place: &Place,
        result: &mut Vec<TexToken>,
    ) {
        for (ctr, val) in restored {
            if let Some(expr) = self.state.db.get_count_expr_slot(&format!("c@{ctr}")) {
                if expr.is_dynamic() && ctr != "page" {
                    self.emit_counter_sync_expr(emit_sync, &ctr, false, &expr, place, result);
                    continue;
                }
            }
            self.emit_counter_sync(emit_sync, &ctr, val, false, result);
        }
    }

    pub(in crate::core::latex2typst::engine) fn snapshot_format_macros(
        &self,
    ) -> FormatMacroSnapshot {
        FormatMacroSnapshot {
            thepage: self.state.db.get_entry("thepage"),
            thefootnote: self.state.db.get_entry("thefootnote"),
        }
    }

    pub(in crate::core::latex2typst::engine) fn emit_restored_format_syncs(
        &mut self,
        prev: FormatMacroSnapshot,
        emit_sync: bool,
        place: &Place,
        result: &mut Vec<TexToken>,
    ) {
        let cur_thepage = self.state.db.get_entry("thepage");
        if !MacroDb::same_entry_opt(prev.thepage.as_ref(), cur_thepage.as_ref()) {
            self.emit_thepage_fmt_sync(emit_sync, place, result);
        }
        let cur_thefootnote = self.state.db.get_entry("thefootnote");
        if !MacroDb::same_entry_opt(prev.thefootnote.as_ref(), cur_thefootnote.as_ref()) {
            self.emit_thefootnote_fmt_sync(emit_sync, place, result);
        }
    }

    pub(in crate::core::latex2typst::engine) fn pop_scope_and_sync(
        &mut self,
        emit_sync: bool,
        place: &Place,
        result: &mut Vec<TexToken>,
    ) {
        let prev_fmt = self.snapshot_format_macros();
        let restored = self.state.db.pop_scope_with_restored_counters();
        self.emit_restored_counter_syncs(emit_sync, restored, place, result);
        self.emit_restored_format_syncs(prev_fmt, emit_sync, place, result);
    }

    fn expand_counter_format_template(
        &mut self,
        macro_name: &str,
        counter: &'static str,
        place: &Place,
    ) -> Option<CounterFormatTemplate> {
        let mut cloned_db = self.state.db.clone();
        cloned_db.recording = false;
        cloned_db.undo_log.clear();
        cloned_db.in_preamble = false;
        cloned_db.fmt_arg_counter = Some(counter);
        let sandbox_ops = self
            .context
            .converter_ops
            .as_mut()
            .map(ConverterOpTable::new_sandbox);
        let mut sandbox = Engine {
            config: ExpansionConfig {
                max_tokens: self.config.max_tokens.min(2_000),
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
        };
        let mut sub_input = InputStack::new(
            vec![TexToken::ControlSeq(macro_name.to_string())],
            place.level + 1,
        );
        let out = sandbox.expand_input(&mut sub_input, true).into_inner();
        let has_fatal_warning = sandbox.context.structured_warnings.iter().any(|w| {
            matches!(
                w,
                EngineWarning::DepthExceeded { .. }
                    | EngineWarning::TokenLimitExceeded { .. }
                    | EngineWarning::ArgumentParsingFailed { .. }
            )
        });
        let sandbox_ops = sandbox.context.converter_ops.take();
        if has_fatal_warning || !self.check_page_tokens_safe(&out, true, sandbox_ops.as_ref()) {
            return None;
        }
        let start = out
            .iter()
            .position(|t| !matches!(t, TexToken::Space | TexToken::Comment(_)))
            .unwrap_or(out.len());
        let end = out
            .iter()
            .rposition(|t| !matches!(t, TexToken::Space | TexToken::Comment(_)))
            .map_or(start, |idx| idx + 1);
        let mut trimmed = out[start..end].to_vec();
        if let Some(ref s_ops) = sandbox_ops {
            if let Some(op_id) = Self::single_op_handle_id(&trimmed, s_ops) {
                if let Some(&ConverterOp::PageFormatArg { style }) = s_ops.get(op_id) {
                    return Some(CounterFormatTemplate::Bare(style));
                }
            }
        }
        if let Some(ref mut parent_ops) = self.context.converter_ops {
            if let Some(c_ops) = sandbox_ops {
                parent_ops.merge_from(c_ops, &mut trimmed);
            }
        }
        self.push_converter_fragment(&trimmed)
            .map(CounterFormatTemplate::Body)
    }

    pub(in crate::core::latex2typst::engine) fn emit_thefootnote_fmt_sync(
        &mut self,
        emit_sync: bool,
        place: &Place,
        result: &mut Vec<TexToken>,
    ) {
        if !emit_sync {
            return;
        }
        if self.state.db.get("thefootnote").is_none() {
            self.emit_op(
                ConverterOp::CounterFormatSync {
                    target: CounterFormatTarget::Footnote,
                    style: NumberingStyle::Arabic,
                },
                result,
            );
            return;
        }
        let Some(template) = self.expand_counter_format_template("thefootnote", "footnote", place)
        else {
            return;
        };
        let op = match template {
            CounterFormatTemplate::Bare(style) => ConverterOp::CounterFormatSync {
                target: CounterFormatTarget::Footnote,
                style,
            },
            CounterFormatTemplate::Body(body) => ConverterOp::CounterFormatBody {
                target: CounterFormatTarget::Footnote,
                body,
            },
        };
        self.emit_op(op, result);
    }

    fn thepage_mentions_chapter(&self) -> bool {
        let Some(entry) = self.state.db.get("thepage") else {
            return false;
        };
        let slice = entry.body.as_slice();
        for (idx, tok) in slice.iter().enumerate() {
            if let TexToken::ControlSeq(cs) = tok {
                if matches!(cs.as_str(), "chapter" | "c@chapter" | "thechapter") {
                    return true;
                }
                if let Some((arg, _)) = Self::read_braced_group_tokens(slice, idx + 1) {
                    let name: String = arg
                        .iter()
                        .filter_map(|t| match t {
                            TexToken::Char(c) => Some(*c),
                            _ => None,
                        })
                        .collect();
                    if name.trim() == "chapter" {
                        return true;
                    }
                }
            }
        }
        false
    }

    pub(in crate::core::latex2typst::engine) fn maybe_sync_thepage_on_counter(
        &mut self,
        counter: &str,
        emit_sync: bool,
        place: &Place,
        result: &mut Vec<TexToken>,
    ) {
        if emit_sync && counter == "chapter" && self.thepage_mentions_chapter() {
            self.emit_thepage_fmt_sync(emit_sync, place, result);
        }
    }

    pub(in crate::core::latex2typst::engine) fn emit_thepage_fmt_sync(
        &mut self,
        emit_sync: bool,
        place: &Place,
        result: &mut Vec<TexToken>,
    ) {
        if !emit_sync {
            return;
        }
        if self.state.db.get("thepage").is_none() {
            self.emit_op(
                ConverterOp::PageFormatSync {
                    style: NumberingStyle::Auto,
                },
                result,
            );
            return;
        }
        let Some(template) = self.expand_counter_format_template("thepage", "page", place) else {
            return;
        };
        let op = match template {
            CounterFormatTemplate::Bare(style) => ConverterOp::PageFormatSync { style },
            CounterFormatTemplate::Body(body) => ConverterOp::PageFormatBody { body },
        };
        self.emit_op(op, result);
    }

    fn single_op_handle_id(
        tokens: &[TexToken],
        ops: &ConverterOpTable,
    ) -> Option<super::ops::OpId> {
        if tokens.len() < 4
            || !matches!(tokens.first(), Some(TexToken::ControlSeq(cs)) if cs == "tylaxop")
            || tokens.get(1) != Some(&TexToken::BeginGroup)
            || tokens.last() != Some(&TexToken::EndGroup)
        {
            return None;
        }
        let mut raw = String::new();
        for tok in &tokens[2..tokens.len() - 1] {
            match tok {
                TexToken::Char(c) => raw.push(*c),
                _ => return None,
            }
        }
        ops.parse_handle(&raw)
    }

    pub(in crate::core::latex2typst::engine) fn eval_counter_label(
        &mut self,
        ctr: &str,
        parent_input: &mut InputStack,
        place: &Place,
    ) -> Vec<TexToken> {
        self.ensure_standard_the_macro(ctr);
        let mut seed = Vec::new();
        let p_name = format!("p@{}", ctr);
        if self.state.db.get(&p_name).is_some() {
            seed.push(TexToken::ControlSeq(p_name));
        } else if let Some(prefix) = numbers::standard_p_prefix_tokens(ctr) {
            for tok in &prefix {
                if let TexToken::ControlSeq(cs) = tok {
                    if let Some(parent_ctr) = cs.strip_prefix("the") {
                        self.ensure_standard_the_macro(parent_ctr);
                    }
                }
            }
            seed.extend(prefix);
        }
        let the_name = format!("the{}", ctr);
        if self.state.db.get(&the_name).is_some() || numbers::has_standard_the_macro(ctr) {
            seed.push(TexToken::ControlSeq(the_name));
        } else {
            let val = self
                .state
                .db
                .get_count_or_standard_slot(&format!("c@{}", ctr))
                .unwrap_or(0);
            seed.extend(numbers::int_to_tokens(val));
        }
        let allow_dynamic = !self.state.db.in_preamble();
        self.collect_expanded_tokens_impl(seed, parent_input, place, allow_dynamic)
    }

    fn expand_label_key_tokens(
        &mut self,
        tokens: &[TexToken],
        parent_input: &mut InputStack,
        place: &Place,
    ) -> Vec<TexToken> {
        if !tokens.iter().any(|t| matches!(t, TexToken::ControlSeq(_))) {
            return tokens.to_vec();
        }
        self.collect_expanded_tokens(tokens.to_vec(), parent_input, place)
    }

    pub(in crate::core::latex2typst::engine) fn try_emit_synthetic_label(
        &mut self,
        iter: &mut InputStack,
        place: &Place,
        result: &mut Vec<TexToken>,
    ) -> bool {
        let Some(target) = self.state.db.current_ref_target().cloned() else {
            return false;
        };
        if matches!(target, RefTarget::Native(_)) {
            return false;
        }
        let Some((key_tokens, raw)) = self.read_braced_group_with_raw(iter, place) else {
            return false;
        };
        let expanded_key = self.expand_label_key_tokens(&key_tokens, iter, place);
        let key = crate::core::latex2typst::engine::lexer::detokenize_slice(&expanded_key);
        let resolved_target = match target {
            RefTarget::Native(_) => unreachable!(),
            RefTarget::SyntheticText(tokens) => {
                let Some(frag) = self.push_converter_fragment(&tokens) else {
                    iter.push(raw, place.clone());
                    return false;
                };
                ResolvedRefTarget::Fragment(frag)
            }
            RefTarget::SyntheticPage { numbering } => {
                let style = NumberingStyle::from_typst_str(numbering.trim()).unwrap_or_default();
                ResolvedRefTarget::Page(style)
            }
        };
        self.emit_op(
            ConverterOp::RefAnchor {
                key,
                target: resolved_target,
            },
            result,
        );
        true
    }

    pub(in crate::core::latex2typst::engine) fn handle_pagenumbering(
        &mut self,
        iter: &mut InputStack,
        place: &Place,
        emit_sync: bool,
        result: &mut Vec<TexToken>,
    ) -> bool {
        let Some((style_tokens, raw)) = self.read_braced_group_with_raw(iter, place) else {
            return false;
        };
        let Some(style) = self.tokens_to_counter_name(&style_tokens, iter, place) else {
            iter.push(raw, place.clone());
            return false;
        };
        let Some(parsed_style) = NumberingStyle::from_latex_cmd(style.as_str()) else {
            iter.push(raw, place.clone());
            return false;
        };
        let typst_fmt = parsed_style.to_typst_str();
        self.state.db.set_count_global("c@page".to_string(), 1);
        self.state.db.set_page_numbering(typst_fmt.to_string());
        let body = Self::format_counter_macro_tokens(&style, "page");
        self.state.db.define_global(
            "thepage".to_string(),
            MacroDef::new(0, TokenList::from_vec(body)),
        );
        self.emit_counter_sync(emit_sync, "page", 1, false, result);
        if emit_sync {
            self.emit_op(
                ConverterOp::PageFormatSync {
                    style: parsed_style,
                },
                result,
            );
        }
        true
    }

    pub(in crate::core::latex2typst::engine) fn handle_newcounter(
        &mut self,
        iter: &mut InputStack,
        place: &Place,
    ) {
        let Some((name_tokens, _)) = self.read_braced_group_with_raw(iter, place) else {
            return;
        };
        let Some(name) = self.tokens_to_counter_name(&name_tokens, iter, place) else {
            return;
        };

        let has_opt_parent = {
            let mut found = false;
            for tok in iter.upcoming_tokens() {
                if matches!(tok.as_ref(), TexToken::Space | TexToken::Comment(_)) {
                    continue;
                }
                found = *tok.as_ref() == TexToken::Char('[');
                break;
            }
            found
        };
        let parent = if has_opt_parent {
            while matches!(
                iter.peek_token(),
                Some(TexToken::Space | TexToken::Comment(_))
            ) {
                iter.next();
            }
            iter.next(); // '['
            let (parent_tokens, status) = utils::read_until_char_checked(iter, ']');
            if status == utils::ReadLimit::Closed {
                self.tokens_to_counter_name(parent_tokens.as_slice(), iter, place)
            } else {
                None
            }
        } else {
            None
        };

        let key = format!("c@{}", name);
        self.state.db.set_count_global(key.clone(), 0);
        self.state.db.bind_count_reg_global(key.clone(), key);
        let body = Self::format_counter_macro_tokens("arabic", &name);
        self.state.db.define_global(
            format!("the{}", name),
            MacroDef::new(0, TokenList::from_vec(body)),
        );
        if let Some(parent_name) = parent {
            self.state.db.add_counter_reset(parent_name, name);
        }
    }

    pub(in crate::core::latex2typst::engine) fn handle_setcounter(
        &mut self,
        iter: &mut InputStack,
        place: &Place,
        emit_sync: bool,
        result: &mut Vec<TexToken>,
    ) {
        let Some((name_tokens, _)) = self.read_braced_group_with_raw(iter, place) else {
            return;
        };
        let Some(name) = self.tokens_to_counter_name(&name_tokens, iter, place) else {
            return;
        };
        let Some((val_tokens, _)) = self.read_braced_group_with_raw(iter, place) else {
            return;
        };
        let allow_dynamic = emit_sync && !self.state.db.in_preamble();
        let Some(expr) = self.eval_number_tokens_expr(val_tokens, place, iter, allow_dynamic)
        else {
            return;
        };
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
        let key = format!("c@{}", name);
        if allow_dynamic && expr.is_dynamic() && expr.node_count() <= MAX_PAGE_EXPR_NODES {
            let stored = if name == "page" {
                expr
            } else {
                self.snapshot_page_expr_if_needed(expr, val, emit_sync, result)
            };
            if name == "page" {
                self.state.db.set_count_global(key, val);
            } else {
                self.state
                    .db
                    .set_count_dynamic_global(key, val, stored.clone());
            }
            self.ensure_standard_the_macro(&name);
            self.emit_counter_sync_expr(emit_sync, &name, false, &stored, place, result);
        } else {
            self.state.db.set_count_global(key, val);
            self.ensure_standard_the_macro(&name);
            self.emit_counter_sync(emit_sync, &name, val, false, result);
        }
        self.maybe_sync_thepage_on_counter(&name, emit_sync, place, result);
    }

    pub(in crate::core::latex2typst::engine) fn handle_addtocounter(
        &mut self,
        iter: &mut InputStack,
        place: &Place,
        emit_sync: bool,
        result: &mut Vec<TexToken>,
    ) {
        let Some((name_tokens, _)) = self.read_braced_group_with_raw(iter, place) else {
            return;
        };
        let Some(name) = self.tokens_to_counter_name(&name_tokens, iter, place) else {
            return;
        };
        let Some((val_tokens, _)) = self.read_braced_group_with_raw(iter, place) else {
            return;
        };
        let allow_dynamic = emit_sync && !self.state.db.in_preamble();
        let Some(delta_expr) = self.eval_number_tokens_expr(val_tokens, place, iter, allow_dynamic)
        else {
            return;
        };
        let cur_page = self
            .state
            .db
            .get_count_or_standard_slot("c@page")
            .unwrap_or(1);
        let Some(delta) = delta_expr
            .eval_static(cur_page, &self.state.db.page_cond_static)
            .map(numbers::clamp_i32)
        else {
            return;
        };
        let key = format!("c@{}", name);
        let cur = self.state.db.get_count_or_standard_slot(&key).unwrap_or(0);
        let next = numbers::clamp_i32(i64::from(cur).saturating_add(i64::from(delta)));
        let delta_is_dynamic = delta_expr.is_dynamic();
        let cur_expr = if name == "page" {
            PageExpr::Page
        } else {
            self.state
                .db
                .get_count_expr_slot(&key)
                .unwrap_or_else(|| PageExpr::Const(i64::from(cur)))
        };
        let next_expr = cur_expr.add(delta_expr);
        let needs_dynamic_sync = if name == "page" {
            delta_is_dynamic
        } else {
            next_expr.is_dynamic()
        };
        if allow_dynamic && needs_dynamic_sync && next_expr.node_count() <= MAX_PAGE_EXPR_NODES {
            let stored = if name == "page" {
                next_expr
            } else {
                self.snapshot_page_expr_if_needed(next_expr, next, emit_sync, result)
            };
            if name == "page" {
                self.state.db.set_count_global(key, next);
            } else {
                self.state
                    .db
                    .set_count_dynamic_global(key, next, stored.clone());
            }
            self.ensure_standard_the_macro(&name);
            self.emit_counter_sync_expr(emit_sync, &name, false, &stored, place, result);
        } else {
            self.state.db.set_count_global(key, next);
            self.ensure_standard_the_macro(&name);
            if name == "page" {
                self.emit_counter_add(emit_sync, &name, delta, result);
            } else {
                self.emit_counter_sync(emit_sync, &name, next, false, result);
            }
        }
        self.maybe_sync_thepage_on_counter(&name, emit_sync, place, result);
    }

    pub(in crate::core::latex2typst::engine) fn handle_stepcounter(
        &mut self,
        iter: &mut InputStack,
        is_refstep: bool,
        place: &Place,
        emit_sync: bool,
        result: &mut Vec<TexToken>,
    ) {
        let Some((name_tokens, _)) = self.read_braced_group_with_raw(iter, place) else {
            return;
        };
        let Some(name) = self.tokens_to_counter_name(&name_tokens, iter, place) else {
            return;
        };
        let key = format!("c@{}", name);
        let cur = self.state.db.get_count_or_standard_slot(&key).unwrap_or(0);
        let next = cur.saturating_add(1);
        let next_expr = self
            .state
            .db
            .get_count_expr_slot(&key)
            .unwrap_or_else(|| PageExpr::Const(i64::from(cur)))
            .add(PageExpr::Const(1));
        let allow_dynamic = emit_sync && !self.state.db.in_preamble() && name != "page";
        if allow_dynamic && next_expr.is_dynamic() && next_expr.node_count() <= MAX_PAGE_EXPR_NODES
        {
            self.state
                .db
                .set_count_dynamic_global(key, next, next_expr.clone());
            self.ensure_standard_the_macro(&name);
            self.state.db.reset_child_counters(&name);
            self.emit_counter_sync_expr(emit_sync, &name, true, &next_expr, place, result);
        } else {
            self.state.db.set_count_global(key, next);
            self.ensure_standard_the_macro(&name);
            self.state.db.reset_child_counters(&name);
            self.emit_counter_sync(emit_sync, &name, next, true, result);
        }
        self.maybe_sync_thepage_on_counter(&name, emit_sync, place, result);
        if is_refstep && emit_sync {
            if name == "page" {
                let numbering = self.state.db.page_numbering().to_string();
                self.state
                    .db
                    .set_ref_target(RefTarget::SyntheticPage { numbering });
            } else {
                let tokens = self.eval_counter_label(&name, iter, place);
                self.state
                    .db
                    .set_ref_target(RefTarget::SyntheticText(tokens));
            }
        }
    }

    pub(in crate::core::latex2typst::engine) fn handle_value_cmd(
        &mut self,
        iter: &mut InputStack,
        place: &Place,
    ) -> SpecialMacroResult {
        let (content, raw) = self.read_braced_group_with_raw(iter, place)?;
        let Some(name) = self.tokens_to_counter_name(&content, iter, place) else {
            iter.push(raw, place.clone());
            return None;
        };
        let key = format!("c@{}", name);
        if self.state.db.get_count_or_standard_slot(&key).is_none() {
            iter.push(raw, place.clone());
            return None;
        }
        Some(Ok(vec![(TexToken::ControlSeq(key), place.clone())]))
    }

    pub(in crate::core::latex2typst::engine) fn handle_counter_format(
        &mut self,
        cmd: &str,
        iter: &mut InputStack,
        place: &Place,
        emit_sync: bool,
    ) -> SpecialMacroResult {
        let (content, raw) = self.read_braced_group_with_raw(iter, place)?;
        let Some(name) = self.tokens_to_counter_name(&content, iter, place) else {
            iter.push(raw, place.clone());
            return None;
        };
        let fmt = match cmd {
            "arabic" => "1",
            "roman" => "i",
            "Roman" => "I",
            "alph" => "a",
            "Alph" => "A",
            "fnsymbol" => "*",
            _ => return None,
        };
        if self.state.db.fmt_arg_counter == Some(name.as_str()) {
            let style = NumberingStyle::from_typst_str(fmt).unwrap_or(NumberingStyle::Arabic);
            return Some(Ok(
                self.emit_op_leveled(ConverterOp::PageFormatArg { style }, place)
            ));
        }
        let emit_page_dynamic =
            emit_sync && !self.state.db.in_preamble() && self.context.converter_ops.is_some();
        if emit_page_dynamic && name == "page" {
            let style = NumberingStyle::from_typst_str(fmt).unwrap_or(NumberingStyle::Arabic);
            return Some(Ok(
                self.emit_op_leveled(ConverterOp::PageDisplay { style }, place)
            ));
        }
        let slot = format!("c@{}", name);
        if emit_page_dynamic {
            if let Some(expr) = self.state.db.get_count_expr_slot(&slot) {
                if expr.is_dynamic() {
                    let style =
                        NumberingStyle::from_typst_str(fmt).unwrap_or(NumberingStyle::Arabic);
                    return Some(Ok(
                        self.emit_op_leveled(ConverterOp::ExprDisplay { style, expr }, place)
                    ));
                }
            }
        }
        let Some(val) = self.state.db.get_count_or_standard_slot(&slot) else {
            iter.push(raw, place.clone());
            return None;
        };
        let tokens = match cmd {
            "arabic" => numbers::int_to_tokens(val),
            "roman" | "Roman" => {
                let uppercase = cmd == "Roman";
                let Some(s) = numbers::format_roman(val, uppercase) else {
                    self.charge(
                        ((val.max(0) / 1000) as usize).max(self.config.max_tokens + 1),
                        cmd,
                        place,
                        iter,
                    );
                    return Some(Ok(Vec::new()));
                };
                s.chars().map(TexToken::Char).collect()
            }
            "alph" | "Alph" => {
                let uppercase = cmd == "Alph";
                numbers::format_alph(val, uppercase)
                    .chars()
                    .map(TexToken::Char)
                    .collect()
            }
            "fnsymbol" => numbers::format_fnsymbol(val)
                .chars()
                .map(TexToken::Char)
                .collect(),
            _ => return None,
        };
        if !self.charge(tokens.len(), cmd, place, iter) {
            return Some(Ok(Vec::new()));
        }
        Some(Ok(tokens.into_iter().map(|t| (t, place.clone())).collect()))
    }
}
