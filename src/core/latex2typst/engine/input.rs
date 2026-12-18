//! Input stack for the expansion engine.
//!
//! As in TeX, the replacement text of a macro is pushed in front of the
//! remaining input and read from there, instead of being expanded by a
//! recursive call over "replacement + rest of the document". The input stack
//! therefore holds only what is actually pending.
//!
//! Every token on the stack carries its [`Place`]: the nesting level of the
//! expansion that produced it (0 for the text passed to the engine, one more
//! than the level of the macro or environment whose replacement text it
//! belongs to), that expansion itself (see [`Expansion`]), and whether it is
//! document text: the text passed to the engine, also where the engine reads
//! it and puts it back, and in the first copy of a macro argument (or in an
//! `\edef` body), at whatever level the macro put it. Tokens that the engine
//! reads and puts back (conditional branches, `\expandafter`, `\csname`)
//! keep their place, so a runaway recursion keeps nesting deeper however its
//! recursive call is reached, while macros used one after another never
//! accumulate depth.
//!
//! Text that is expanded on its own (environment code, an `\edef` body) is
//! pushed as a collecting frame: reading stops at its end until the engine
//! has finished it, and the engine writes its expansion apart. The name
//! inside `\csname` is collected the same way, but, as in TeX, it is read
//! from the input with expansion up to the `\endcsname` that ends it. Such
//! expansions therefore nest on this stack too, not in Rust recursion.
//!
//! Each frame holds tokens that were written next to each other; `@` is
//! glued onto a control sequence (under `\makeatletter`) only within a frame
//! (see [`InputStack::merge_at_letters`]).
//!
//! The stack also keeps what is needed to undo an expansion (see
//! [`InputStack::pending`]): the tokens read since the last checkpoint from
//! below it.

use super::primitives::MacroSignature;
use super::token::TexToken;
use super::utils::TokenSource;
use std::borrow::Cow;
use std::cell::Cell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::rc::{Rc, Weak};
use std::sync::OnceLock;

const MAX_UNDONE_ENTRIES: usize = 64;
const MAX_UNDONE_PER_NAME: usize = 4;
const MAX_UNDONE_LOG_TOKENS: usize = 256;
const MAX_UNDONE_TOTAL_TOKENS: usize = 4_096;
const MAX_DELIM_EOF_MISSES: usize = 1_024;
const BRACE_INDEX_MIN_LEN: usize = 1_024;
const DELIM_INDEX_MIN_LEN: usize = 1_024;
const DELIM_INDEX_BUILD_MISSES: u8 = 3;
const DELIM_INDEX_REBUILD_FP_SCANS: u8 = 4;
const DELIM_BLOCK_BUILD_FP_SCANS: u8 = 2;

/// Marks, in the tokens of the document and of macro bodies, where a space
/// separated a control word from the `@` after it (see
/// [`super::lexer::tokenize_marked`]): the two are never glued into one name.
/// It never reaches the input stack (see [`Runs`]) or the output.
pub(crate) const BOUNDARY: TexToken = TexToken::EndOfInput;

/// What the engine does with the expansion of a collecting frame.
#[derive(Debug)]
pub(crate) enum Collect {
    /// The body of an `\edef`: defines `name`.
    Edef {
        name: String,
        signature: MacroSignature,
        global: bool,
    },
    /// Environment begin code: written out after an opening brace.
    BeginEnv,
    /// The end code of environment `name`: written out, then the group of
    /// the environment is closed (see [`InputStack::close_env`]).
    EndEnv { name: String },
}

/// One expansion of a macro or environment (`name`), or of an `\edef` body
/// (no name): the expansion its use was read from (`parent`), so the chain
/// of expansions a token is nested in can be followed, and what is needed
/// to tell a loop that goes on through pending input from a recursion that
/// does not (see [`InputStack::progressed`]).
#[derive(Debug)]
pub(crate) struct Expansion {
    pub(crate) name: Option<String>,
    /// The level the expansion was used at.
    pub(crate) level: usize,
    pub(crate) parent: Option<Rc<Expansion>>,
    /// Frames pushed from its start on have this serial number or a higher
    /// one.
    serial: u64,
    /// Number of tokens read before it started.
    clock: u64,
    /// Number of its tokens on the stack or set aside to be put back.
    pending: Cell<usize>,
    /// A macro use read from it was refused.
    refused: Cell<bool>,
}

impl Expansion {
    /// Whether all of its tokens have been read.
    pub(crate) fn is_exhausted(&self) -> bool {
        self.pending.get() == 0
    }

    /// Whether a macro use read from it was refused.
    pub(crate) fn had_refusal(&self) -> bool {
        self.refused.get()
    }

    /// The outermost expansion of `name` among `src` and the expansions it
    /// is nested in.
    pub(crate) fn outermost(src: Option<&Rc<Expansion>>, name: &str) -> Option<Rc<Expansion>> {
        let mut found = None;
        let mut current = src;
        while let Some(e) = current {
            if e.name.as_deref() == Some(name) {
                found = Some(e.clone());
            }
            current = e.parent.as_ref();
        }
        found
    }

    /// Whether `name` is among `src` and the expansions it is nested in.
    pub(crate) fn contains(src: Option<&Rc<Expansion>>, name: &str) -> bool {
        let mut current = src;
        while let Some(e) = current {
            if e.name.as_deref() == Some(name) {
                return true;
            }
            current = e.parent.as_ref();
        }
        false
    }

    /// Whether a use of `name` read from `src` is a runaway recursion: some
    /// macro is being expanded inside an expansion of itself.
    pub(crate) fn is_runaway(src: Option<&Rc<Expansion>>, name: &str) -> bool {
        let mut seen = HashSet::from([name]);
        let mut current = src;
        while let Some(e) = current {
            if e.name.as_deref().is_some_and(|n| !seen.insert(n)) {
                return true;
            }
            current = e.parent.as_ref();
        }
        false
    }
}

impl Drop for Expansion {
    /// Drop a long chain of expansions without recursion.
    fn drop(&mut self) {
        let mut parent = self.parent.take();
        while let Some(p) = parent {
            parent = Rc::try_unwrap(p).ok().and_then(|mut p| p.parent.take());
        }
    }
}

/// Where a token comes from: the nesting level and the expansion that
/// produced it, whether it is document text, whether that document text
/// has already reset the `max_tokens` budget once via argument passing, and
/// whether the token is isolated raw output from a failed expansion. A token
/// read from the stack also tells whether it starts the frame it was read from
/// (`sep`): nothing written before it can be glued to it.
#[derive(Debug, Clone, Default)]
pub(crate) struct Place {
    pub(crate) level: usize,
    pub(crate) doc: bool,
    pub(crate) arg_reset: bool,
    pub(crate) raw: bool,
    pub(crate) src: Option<Rc<Expansion>>,
    pub(crate) sep: bool,
}

impl Place {
    /// Document text at `level`.
    pub(crate) fn text(level: usize) -> Place {
        Place {
            level,
            doc: true,
            ..Place::default()
        }
    }

    /// The place of a token made from tokens at `self` and at `other`: the
    /// deeper of the two (`other` if they are as deep).
    pub(crate) fn join(self, other: &Place) -> Place {
        let deeper = if self.level > other.level {
            self.src
        } else {
            other.src.clone()
        };
        Place {
            level: self.level.max(other.level),
            doc: self.doc && other.doc,
            arg_reset: self.arg_reset || other.arg_reset,
            raw: self.raw || other.raw,
            src: deeper,
            sep: false,
        }
    }

    /// A token read from here is set aside, to be put back later: it is
    /// still pending.
    pub(crate) fn hold(&self) {
        if let Some(src) = &self.src {
            src.pending.set(src.pending.get() + 1);
        }
    }

    /// A token set aside (see [`Place::hold`]) is put back.
    pub(crate) fn unhold(&self) {
        if let Some(src) = &self.src {
            src.pending.set(src.pending.get() - 1);
        }
    }

    /// A macro use read from here was refused.
    pub(crate) fn note_refused(&self) {
        if let Some(src) = &self.src {
            src.refused.set(true);
        }
    }

    fn same_frame(&self, other: &Place) -> bool {
        self.key() == other.key()
            && match (&self.src, &other.src) {
                (Some(a), Some(b)) => Rc::ptr_eq(a, b),
                (a, b) => a.is_none() && b.is_none(),
            }
    }

    /// What the place is compared by when replaying an undone expansion.
    fn key(&self) -> (usize, bool, bool, bool) {
        (self.level, self.doc, self.arg_reset, self.raw)
    }

    fn bare(&self) -> Place {
        Place {
            level: self.level,
            doc: self.doc,
            arg_reset: self.arg_reset,
            raw: self.raw,
            ..Place::default()
        }
    }
}

/// A run of tokens sharing `doc`, `arg_reset`, and `raw` status (see [`Runs`]).
#[derive(Debug)]
pub(crate) struct Run {
    pub(crate) tokens: Vec<TexToken>,
    pub(crate) doc: bool,
    pub(crate) arg_reset: bool,
    pub(crate) raw: bool,
}

/// Builds the frames of a replacement text: runs of tokens that share `doc`,
/// `arg_reset`, and `raw` status, a new run starting wherever tokens were not
/// written next to each other (a [`BOUNDARY`], or a token that started its
/// frame).
#[derive(Debug, Default)]
pub(crate) struct Runs {
    runs: Vec<Run>,
    open: bool,
}

impl Runs {
    /// `tokens` (document text if `doc`) as runs.
    pub(crate) fn of(tokens: impl IntoIterator<Item = TexToken>, doc: bool) -> Self {
        let mut runs = Runs::default();
        for token in tokens {
            runs.push(token, doc, false, false, false);
        }
        runs
    }

    /// Add a token; `sep` if it starts a new run whatever it follows.
    pub(crate) fn push(
        &mut self,
        token: TexToken,
        doc: bool,
        arg_reset: bool,
        raw: bool,
        sep: bool,
    ) {
        if token == BOUNDARY {
            self.split();
            return;
        }
        match self.runs.last_mut() {
            Some(run)
                if self.open
                    && !sep
                    && run.doc == doc
                    && run.arg_reset == arg_reset
                    && run.raw == raw =>
            {
                run.tokens.push(token)
            }
            _ => {
                self.runs.push(Run {
                    tokens: vec![token],
                    doc,
                    arg_reset,
                    raw,
                });
                self.open = true;
            }
        }
    }

    /// What follows starts a new run.
    pub(crate) fn split(&mut self) {
        self.open = false;
    }

    pub(crate) fn finish(self) -> Vec<Run> {
        self.runs
    }
}

/// The engine's state at a checkpoint, to undo what follows it.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Checkpoint {
    /// Length of the output being written.
    pub(crate) out_len: usize,
    /// Number of outputs of enclosing collecting frames.
    pub(crate) saved_len: usize,
    /// Number of open macro scopes.
    pub(crate) scopes: usize,
    /// Version of the macro definitions.
    pub(crate) generation: u64,
    /// Tokens charged to the current top-level expansion.
    pub(crate) count: usize,
    pub(crate) math_mode: bool,
    pub(crate) at_letter: bool,
    /// Number of refused names (set by [`InputStack::commit`]).
    pub(crate) refused: usize,
    /// Recorded [`ConverterOp`] count at this checkpoint.
    pub(crate) ops_len: usize,
    /// Recorded fragment count at this checkpoint.
    pub(crate) frags_len: usize,
}

/// An expansion undone for exceeding the token limit, started at a
/// checkpoint with nothing charged or refused yet: the tokens it read from
/// below the checkpoint, the token after them, the state it started in and
/// whether it was a runaway recursion. Reading the same tokens in the same
/// state undoes it again.
#[derive(Debug)]
struct Undone {
    tokens: Vec<(TexToken, Place)>,
    next: Option<(TexToken, Place)>,
    generation: u64,
    math_mode: bool,
    runaway: bool,
    eat_all: bool,
}

/// Precomputed prefix brace sums on a reversed `Frame::tokens` slice so
/// repeated unclosed-brace checks over large frames finish in O(1).
#[derive(Debug)]
struct BraceIndex {
    prefix: Vec<i32>,
    suffix_min: Vec<i32>,
}

impl BraceIndex {
    fn build(tokens: &[TexToken]) -> Self {
        let mut prefix = Vec::with_capacity(tokens.len() + 1);
        let mut suffix_min = Vec::with_capacity(tokens.len() + 1);
        let mut acc = 0i32;
        let mut max_prefix = 0i32;
        prefix.push(0);
        suffix_min.push(0);
        for tok in tokens {
            match tok {
                TexToken::BeginGroup => acc += 1,
                TexToken::EndGroup => acc -= 1,
                _ => {}
            }
            if acc > max_prefix {
                max_prefix = acc;
            }
            prefix.push(acc);
            suffix_min.push(acc - max_prefix);
        }
        Self { prefix, suffix_min }
    }

    fn closes(&self, len: usize, depth: usize) -> bool {
        len > 0 && depth >= 1 && (depth as i64) + (self.suffix_min[len] as i64) <= 0
    }

    fn net_balance(&self, len: usize) -> i64 {
        self.prefix[len] as i64
    }
}

const ROLL_BASE: u64 = 0x9e37_79b9_7f4a_7c15;
const RING_LEN: usize = 1_024;
const RING_MASK: usize = RING_LEN - 1;
const U8_SCALES: [usize; 3] = [1, 2, 4];
const U8_MAX_SLOTS: [usize; 3] = [32_768, 65_536, 131_072];
const BLOOM_SCALES: [usize; 10] = [3, 5, 6, 8, 16, 32, 64, 128, 256, 512];
const BLOOM_MAX_BITS: [usize; 10] = [
    2_097_152, 2_097_152, 2_097_152, 2_097_152, 2_097_152, 1_048_576, 1_048_576, 1_048_576,
    1_048_576, 1_048_576,
];
const BLOCK_SIZES: [usize; 4] = [4, 16, 64, 256];
const MAX_BLOCK_INDEX_ENTRIES: usize = 1_048_576;
const MAX_BLOCK_CANDIDATES: usize = 4_096;

const fn pow_u64(base: u64, exp: usize) -> u64 {
    let mut res = 1u64;
    let mut i = 0;
    while i < exp {
        res = res.wrapping_mul(base);
        i += 1;
    }
    res
}

const U8_POW: [u64; 3] = [
    pow_u64(ROLL_BASE, U8_SCALES[0]),
    pow_u64(ROLL_BASE, U8_SCALES[1]),
    pow_u64(ROLL_BASE, U8_SCALES[2]),
];
const BLOOM_POW: [u64; 10] = [
    pow_u64(ROLL_BASE, BLOOM_SCALES[0]),
    pow_u64(ROLL_BASE, BLOOM_SCALES[1]),
    pow_u64(ROLL_BASE, BLOOM_SCALES[2]),
    pow_u64(ROLL_BASE, BLOOM_SCALES[3]),
    pow_u64(ROLL_BASE, BLOOM_SCALES[4]),
    pow_u64(ROLL_BASE, BLOOM_SCALES[5]),
    pow_u64(ROLL_BASE, BLOOM_SCALES[6]),
    pow_u64(ROLL_BASE, BLOOM_SCALES[7]),
    pow_u64(ROLL_BASE, BLOOM_SCALES[8]),
    pow_u64(ROLL_BASE, BLOOM_SCALES[9]),
];
const BLOCK_POW: [u64; 4] = [
    pow_u64(ROLL_BASE, BLOCK_SIZES[0]),
    pow_u64(ROLL_BASE, BLOCK_SIZES[1]),
    pow_u64(ROLL_BASE, BLOCK_SIZES[2]),
    pow_u64(ROLL_BASE, BLOCK_SIZES[3]),
];

/// Precomputed metadata and lazy KMP prefix table attached to a literal
/// delimiter in a macro signature so repeated calls reuse KMP and O(1) miss keys.
#[derive(Debug)]
pub(crate) struct CompiledDelim {
    pub(crate) id: u64,
    pub(crate) brace_free: bool,
    pub(crate) all_same: bool,
    pub(crate) net_braces: i64,
    pub(crate) min_brace: i64,
    lps: OnceLock<Vec<usize>>,
}

impl CompiledDelim {
    pub(crate) fn new(id: u64, tokens: &[TexToken]) -> Self {
        let mut brace_free = true;
        let mut net_braces = 0i64;
        let mut min_brace = 0i64;
        let mut all_same = true;
        let first = tokens.first();
        for tok in tokens {
            if first.is_some_and(|f| tok != f) {
                all_same = false;
            }
            match tok {
                TexToken::BeginGroup => {
                    brace_free = false;
                    net_braces += 1;
                }
                TexToken::EndGroup => {
                    brace_free = false;
                    net_braces -= 1;
                    if net_braces < min_brace {
                        min_brace = net_braces;
                    }
                }
                _ => {}
            }
        }
        Self {
            id,
            brace_free,
            all_same,
            net_braces,
            min_brace,
            lps: OnceLock::new(),
        }
    }

    pub(crate) fn lps(&self, tokens: &[TexToken]) -> &[usize] {
        self.lps.get_or_init(|| kmp_prefix_table(tokens))
    }
}

fn mix64(mut x: u64) -> u64 {
    x = x.wrapping_mul(0xff51_afd7_ed55_8ccd);
    x ^= x >> 33;
    x = x.wrapping_mul(0xc4ce_b9fe_1a85_ec53);
    x ^ (x >> 33)
}

fn hash_bytes(bytes: &[u8]) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64 ^ (bytes.len() as u64);
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    mix64(h)
}

fn hash_token(tok: &TexToken) -> u64 {
    let raw = match tok {
        TexToken::ControlSeq(s) => (1u64 << 56) ^ hash_bytes(s.as_bytes()),
        TexToken::BeginGroup => 2u64 << 56,
        TexToken::EndGroup => 3u64 << 56,
        TexToken::Param(n) => (4u64 << 56) | (*n as u64),
        TexToken::DeferredParam(n) => (5u64 << 56) | (*n as u64),
        TexToken::Char(c) => (6u64 << 56) | (*c as u64),
        TexToken::Space => 7u64 << 56,
        TexToken::Comment(s) => (8u64 << 56) ^ hash_bytes(s.as_bytes()),
        TexToken::MathShift => 9u64 << 56,
        TexToken::AlignTab => 10u64 << 56,
        TexToken::Superscript => 11u64 << 56,
        TexToken::Subscript => 12u64 << 56,
        TexToken::ActiveChar(c) => (13u64 << 56) | (*c as u64),
        TexToken::EndOfInput => 14u64 << 56,
    };
    mix64(raw)
}

fn frame_range_totals(frames: &[Frame]) -> (usize, i64) {
    let Some(first) = frames.first() else {
        return (0, 0);
    };
    let last = &frames[frames.len() - 1];
    let tokens = (last.cum_tokens_below + last.tokens.len()) - first.cum_tokens_below;
    let braces = (last.cum_braces_below + last.net_braces) - first.cum_braces_below;
    (tokens, braces)
}

fn frames_dip_below_zero(active_frames: &[Frame]) -> bool {
    let mut depth_acc = 0i64;
    for f in active_frames.iter().rev() {
        let min_from_top = if let Some(bi) = &f.brace_index {
            bi.suffix_min[f.tokens.len()] as i64
        } else if !f.started {
            f.min_brace_from_top
        } else {
            let mut acc = 0i64;
            let mut min_acc = 0i64;
            for tok in f.tokens.iter().rev() {
                match tok {
                    TexToken::BeginGroup => acc += 1,
                    TexToken::EndGroup => {
                        acc -= 1;
                        if acc < min_acc {
                            min_acc = acc;
                        }
                    }
                    _ => {}
                }
            }
            min_acc
        };
        if depth_acc + min_from_top < 0 {
            return true;
        }
        depth_acc += f.net_braces;
    }
    false
}

fn raw_token_at(frames: &[Frame], reach_base: usize, rem: usize) -> Option<&TexToken> {
    if rem == 0 {
        return None;
    }
    let total = frames
        .last()
        .map_or(0, |f| (f.cum_tokens_below - reach_base) + f.tokens.len());
    if rem > total {
        return None;
    }
    let fi = frames.partition_point(|f| (f.cum_tokens_below - reach_base) + f.tokens.len() < rem);
    let f = frames.get(fi)?;
    let idx = rem.checked_sub(f.cum_tokens_below - reach_base)?;
    if idx == 0 {
        None
    } else {
        f.tokens.get(idx - 1)
    }
}

/// Strictly bounded (~2.10 MiB hard cap) stack-wide multi-scale filter built
/// lazily after repeated delimited EOF misses so subsequent missing-delimiter
/// probes avoid rescanning large active frame stacks.
#[derive(Debug)]
struct StackDelimFilter {
    at_letter: bool,
    collector_serial: Option<u64>,
    max_serial: u64,
    depth_zero_only: bool,
    build_rem_braces: i64,
    build_total_tokens: usize,
    chunk_size: usize,
    max_run_len: usize,
    max_same_tok_run: usize,
    false_positive_scans: u8,
    u8_tables: [Vec<u8>; 3],
    u8_masks: [usize; 3],
    bloom_tables: [Vec<u64>; 10],
    bloom_bit_masks: [usize; 10],
}

impl StackDelimFilter {
    fn build(active_frames: &[Frame], collector_serial: Option<u64>, at_letter: bool) -> Self {
        let (build_total_tokens, build_rem_braces) = frame_range_totals(active_frames);
        let max_serial = active_frames.last().map_or(0, |f| f.serial);
        let chunk_size = build_total_tokens.div_ceil(255).max(1);
        let depth_zero_only = !frames_dip_below_zero(active_frames);

        let mut u8_tables: [Vec<u8>; 3] = Default::default();
        let mut u8_masks = [0usize; 3];
        for s in 0..U8_SCALES.len() {
            let slots = build_total_tokens
                .saturating_mul(2)
                .next_power_of_two()
                .clamp(1_024, U8_MAX_SLOTS[s]);
            u8_tables[s] = vec![u8::MAX; slots];
            u8_masks[s] = slots - 1;
        }

        let mut bloom_tables: [Vec<u64>; 10] = Default::default();
        let mut bloom_bit_masks = [0usize; 10];
        for (s, &scale) in BLOOM_SCALES.iter().enumerate() {
            if scale > build_total_tokens {
                continue;
            }
            let bits = build_total_tokens
                .saturating_mul(4)
                .next_power_of_two()
                .clamp(4_096, BLOOM_MAX_BITS[s]);
            bloom_tables[s] = vec![0u64; bits / 64];
            bloom_bit_masks[s] = bits - 1;
        }

        let mut ring_prefix = vec![0u64; RING_LEN];
        let mut ring_offset = vec![0usize; RING_LEN];
        let mut run_len = 0usize;
        let mut max_run_len = 0usize;
        let mut same_run = 0usize;
        let mut prev_tok_hash = 0u64;
        let mut max_same_tok_run = 0usize;
        let mut depth = 0usize;
        let reach_base = active_frames.first().map_or(0, |f| f.cum_tokens_below);
        let mut upcoming = UpcomingTokens::new(active_frames, at_letter);
        while let Some(tok) = upcoming.next() {
            let raw_eof_offset = upcoming.current_eof_offset(reach_base);
            if depth_zero_only {
                match tok.as_ref() {
                    TexToken::BeginGroup => {
                        depth += 1;
                        run_len = 0;
                        same_run = 0;
                        ring_prefix[0] = 0;
                        continue;
                    }
                    TexToken::EndGroup => {
                        depth = depth.saturating_sub(1);
                        run_len = 0;
                        same_run = 0;
                        ring_prefix[0] = 0;
                        continue;
                    }
                    _ if depth > 0 => continue,
                    _ => {}
                }
            }
            let tok_hash = hash_token(tok.as_ref());
            if same_run == 0 || tok_hash != prev_tok_hash {
                same_run = 1;
                prev_tok_hash = tok_hash;
            } else {
                same_run += 1;
            }
            if same_run > max_same_tok_run {
                max_same_tok_run = same_run;
            }

            let prev = ring_prefix[run_len & RING_MASK];
            let cur = prev.wrapping_mul(ROLL_BASE).wrapping_add(tok_hash);
            ring_offset[run_len & RING_MASK] = raw_eof_offset;
            run_len += 1;
            if run_len > max_run_len {
                max_run_len = run_len;
            }
            ring_prefix[run_len & RING_MASK] = cur;

            for (s, &k) in U8_SCALES.iter().enumerate() {
                if run_len < k {
                    break;
                }
                let start = run_len - k;
                let gram = cur.wrapping_sub(ring_prefix[start & RING_MASK].wrapping_mul(U8_POW[s]));
                let slot = (mix64(gram) as usize) & u8_masks[s];
                let chunk = (ring_offset[start & RING_MASK] / chunk_size) as u8;
                u8_tables[s][slot] = chunk;
            }
            for (s, &k) in BLOOM_SCALES.iter().enumerate() {
                if run_len < k {
                    break;
                }
                if bloom_tables[s].is_empty() {
                    continue;
                }
                let start = run_len - k;
                let gram =
                    cur.wrapping_sub(ring_prefix[start & RING_MASK].wrapping_mul(BLOOM_POW[s]));
                let bit = (mix64(gram) as usize) & bloom_bit_masks[s];
                bloom_tables[s][bit >> 6] |= 1u64 << (bit & 63);
            }
        }

        Self {
            at_letter,
            collector_serial,
            max_serial,
            depth_zero_only,
            build_rem_braces,
            build_total_tokens,
            chunk_size,
            max_run_len,
            max_same_tok_run,
            false_positive_scans: 0,
            u8_tables,
            u8_masks,
            bloom_tables,
            bloom_bit_masks,
        }
    }

    fn may_contain(
        &self,
        delimiter: &[TexToken],
        rem_indexed_tokens: usize,
        all_same: bool,
    ) -> bool {
        if delimiter.is_empty()
            || rem_indexed_tokens < delimiter.len()
            || delimiter.len() > self.max_run_len
            || (all_same && delimiter.len() > self.max_same_tok_run)
        {
            return false;
        }
        if delimiter.len() == 1 {
            let slot = (mix64(hash_token(&delimiter[0])) as usize) & self.u8_masks[0];
            let stored = self.u8_tables[0][slot];
            let max_valid_chunk = (rem_indexed_tokens - 1) / self.chunk_size;
            return stored != u8::MAX && (stored as usize) <= max_valid_chunk;
        }

        // O(1) 1-gram endpoint/midpoint rejection before scanning long delimiters.
        for start in [0usize, delimiter.len() - 1, delimiter.len() / 2] {
            let slot = (mix64(hash_token(&delimiter[start])) as usize) & self.u8_masks[0];
            let stored = self.u8_tables[0][slot];
            let max_valid_chunk = (rem_indexed_tokens - 1 - start) / self.chunk_size;
            if stored == u8::MAX || (stored as usize) > max_valid_chunk {
                return false;
            }
        }

        let mut ring = [0u64; RING_LEN];
        for (j, tok) in delimiter.iter().enumerate() {
            let tok_hash = hash_token(tok);
            let prev = ring[j & RING_MASK];
            let cur = prev.wrapping_mul(ROLL_BASE).wrapping_add(tok_hash);
            let len_so_far = j + 1;
            ring[len_so_far & RING_MASK] = cur;

            for (s, &k) in U8_SCALES.iter().enumerate() {
                if len_so_far < k {
                    break;
                }
                let start = len_so_far - k;
                let gram = cur.wrapping_sub(ring[start & RING_MASK].wrapping_mul(U8_POW[s]));
                let slot = (mix64(gram) as usize) & self.u8_masks[s];
                let stored = self.u8_tables[s][slot];
                let max_valid_chunk = (rem_indexed_tokens - 1 - start) / self.chunk_size;
                if stored == u8::MAX || (stored as usize) > max_valid_chunk {
                    return false;
                }
            }
            for (s, &k) in BLOOM_SCALES.iter().enumerate() {
                if len_so_far < k {
                    break;
                }
                if self.bloom_tables[s].is_empty() {
                    continue;
                }
                let start = len_so_far - k;
                let gram = cur.wrapping_sub(ring[start & RING_MASK].wrapping_mul(BLOOM_POW[s]));
                let bit = (mix64(gram) as usize) & self.bloom_bit_masks[s];
                if (self.bloom_tables[s][bit >> 6] & (1u64 << (bit & 63))) == 0 {
                    return false;
                }
            }
        }
        true
    }
}

#[derive(Debug, Clone, Copy)]
struct BlockEntry {
    hash: u32,
    log_pos: u32,
}

enum BlockQuery {
    Found(usize),
    NotFound,
    Fallback,
}

/// Memory-bounded aligned-block inverted index built lazily per delimiter length
/// band when adversarial fragment-stitching defeats `StackDelimFilter`. Any
/// brace-free match of length >= 2*B - 1 contains at least one aligned B-token
/// block, making candidate lookup exact with zero false negatives.
#[derive(Debug)]
struct StackBlockIndex {
    at_letter: bool,
    collector_serial: Option<u64>,
    max_serial: u64,
    depth_zero_only: bool,
    build_rem_braces: i64,
    build_total_raw: usize,
    build_total_log: usize,
    block_size: usize,
    block_pow: u64,
    entries: Vec<BlockEntry>,
    block_raw_starts: Vec<u32>,
}

impl StackBlockIndex {
    fn band_for_len(len: usize) -> Option<usize> {
        if len >= 511 {
            Some(3)
        } else if len >= 127 {
            Some(2)
        } else if len >= 31 {
            Some(1)
        } else if len >= 7 {
            Some(0)
        } else {
            None
        }
    }

    fn build(
        active_frames: &[Frame],
        collector_serial: Option<u64>,
        at_letter: bool,
        band_idx: usize,
    ) -> Option<Self> {
        let (build_total_raw, build_rem_braces) = frame_range_totals(active_frames);
        let block_size = BLOCK_SIZES[band_idx];
        if build_total_raw < block_size
            || u32::try_from(build_total_raw).is_err()
            || build_total_raw / block_size > MAX_BLOCK_INDEX_ENTRIES
        {
            return None;
        }
        let max_serial = active_frames.last().map_or(0, |f| f.serial);
        let depth_zero_only = !frames_dip_below_zero(active_frames);
        let reach_base = active_frames.first().map_or(0, |f| f.cum_tokens_below);

        let mut entries = Vec::new();
        let mut block_raw_starts = Vec::new();
        let mut upcoming = UpcomingTokens::new(active_frames, at_letter);
        let mut log_pos = 0usize;
        let mut depth = 0usize;
        let mut run_len = 0usize;
        let mut block_start_log_pos = 0usize;
        let mut acc_hash = 0u64;

        loop {
            let pre_rem = upcoming.current_eof_offset(reach_base);
            let Some(tok) = upcoming.next() else {
                break;
            };
            if at_letter && log_pos.is_multiple_of(block_size) {
                block_raw_starts.push(pre_rem as u32);
            }
            let t = tok.as_ref();
            let indexable = match t {
                TexToken::BeginGroup => {
                    if depth_zero_only {
                        depth += 1;
                    }
                    false
                }
                TexToken::EndGroup => {
                    if depth_zero_only {
                        depth = depth.saturating_sub(1);
                    }
                    false
                }
                _ => !depth_zero_only || depth == 0,
            };
            if !indexable {
                run_len = 0;
                acc_hash = 0;
            } else {
                if run_len == 0 {
                    block_start_log_pos = log_pos;
                    acc_hash = 0;
                }
                acc_hash = acc_hash.wrapping_mul(ROLL_BASE).wrapping_add(hash_token(t));
                run_len += 1;
                if run_len == block_size {
                    entries.push(BlockEntry {
                        hash: (mix64(acc_hash) >> 32) as u32,
                        log_pos: block_start_log_pos as u32,
                    });
                    run_len = 0;
                }
            }
            log_pos += 1;
        }

        entries.sort_unstable_by_key(|e| (e.hash, e.log_pos));

        Some(Self {
            at_letter,
            collector_serial,
            max_serial,
            depth_zero_only,
            build_rem_braces,
            build_total_raw,
            build_total_log: log_pos,
            block_size,
            block_pow: BLOCK_POW[band_idx],
            entries,
            block_raw_starts,
        })
    }

    fn block_range(&self, h: u32) -> (usize, usize) {
        let lo = self.entries.partition_point(|e| e.hash < h);
        let hi = lo + self.entries[lo..].partition_point(|e| e.hash == h);
        (lo, hi)
    }

    fn probe_window(&self, sub: &[TexToken]) -> (usize, Vec<(usize, usize)>) {
        let b = self.block_size;
        let mut prefix = Vec::with_capacity(sub.len() + 1);
        prefix.push(0u64);
        let mut acc = 0u64;
        for tok in sub {
            acc = acc.wrapping_mul(ROLL_BASE).wrapping_add(hash_token(tok));
            prefix.push(acc);
        }
        let mut total = 0usize;
        let mut ranges = Vec::with_capacity(b);
        for j in 0..b {
            let gram = prefix[j + b].wrapping_sub(prefix[j].wrapping_mul(self.block_pow));
            let h = (mix64(gram) >> 32) as u32;
            let range = self.block_range(h);
            total = total.saturating_add(range.1 - range.0);
            ranges.push(range);
        }
        (total, ranges)
    }

    fn query(
        &self,
        indexed_frames: &[Frame],
        rem_indexed_tokens: usize,
        delimiter: &[TexToken],
    ) -> BlockQuery {
        let b = self.block_size;
        let win_len = 2 * b - 1;
        if delimiter.len() < win_len {
            return BlockQuery::Fallback;
        }
        if self.entries.is_empty() {
            return BlockQuery::NotFound;
        }

        let reach_base = indexed_frames.first().map_or(0, |f| f.cum_tokens_below);
        let current_top_log_pos = if !self.at_letter {
            let Some(pos) = self.build_total_raw.checked_sub(rem_indexed_tokens) else {
                return BlockQuery::Fallback;
            };
            pos
        } else {
            let b_top = self
                .block_raw_starts
                .partition_point(|&r| (r as usize) > rem_indexed_tokens);
            if b_top < self.block_raw_starts.len()
                && self.block_raw_starts[b_top] as usize == rem_indexed_tokens
            {
                b_top * b
            } else {
                let (target_rem, target_log_pos) = if b_top < self.block_raw_starts.len() {
                    (self.block_raw_starts[b_top] as usize, b_top * b)
                } else {
                    (0, self.build_total_log)
                };
                let mut probe = UpcomingTokens::new(indexed_frames, true);
                let mut k = 0usize;
                loop {
                    let cur_rem = probe.current_eof_offset(reach_base);
                    if cur_rem == target_rem {
                        break;
                    }
                    if cur_rem < target_rem || k >= b || probe.next().is_none() {
                        return BlockQuery::Fallback;
                    }
                    k += 1;
                }
                let Some(pos) = target_log_pos.checked_sub(k) else {
                    return BlockQuery::Fallback;
                };
                pos
            }
        };

        if current_top_log_pos + delimiter.len() > self.build_total_log {
            return BlockQuery::NotFound;
        }

        let mut best_w = 0usize;
        let (mut best_total, mut best_ranges) = self.probe_window(&delimiter[..win_len]);
        if best_total > 16 && delimiter.len() > win_len {
            let w_end = delimiter.len() - win_len;
            let (end_total, end_ranges) = self.probe_window(&delimiter[w_end..w_end + win_len]);
            if end_total < best_total {
                best_w = w_end;
                best_total = end_total;
                best_ranges = end_ranges;
            }
            if best_total > 16 && w_end > 1 {
                let w_mid = w_end / 2;
                let (mid_total, mid_ranges) = self.probe_window(&delimiter[w_mid..w_mid + win_len]);
                if mid_total < best_total {
                    best_w = w_mid;
                    best_total = mid_total;
                    best_ranges = mid_ranges;
                }
            }
        }
        if best_total > 64 && delimiter.len() <= 65_536 {
            let num_grams = delimiter.len() - b + 1;
            let mut counts = Vec::with_capacity(num_grams);
            let mut ring = vec![0u64; b + 1];
            let mut acc = 0u64;
            for (idx, tok) in delimiter.iter().enumerate() {
                acc = acc.wrapping_mul(ROLL_BASE).wrapping_add(hash_token(tok));
                ring[(idx + 1) % (b + 1)] = acc;
                if idx + 1 >= b {
                    let prev = ring[(idx + 1 - b) % (b + 1)];
                    let gram = acc.wrapping_sub(prev.wrapping_mul(self.block_pow));
                    let h = (mix64(gram) >> 32) as u32;
                    let r = self.block_range(h);
                    counts.push(r.1 - r.0);
                }
            }
            let mut cur_sum: usize = counts[..b].iter().sum();
            best_w = 0;
            best_total = cur_sum;
            for w in 1..=(num_grams - b) {
                cur_sum = cur_sum + counts[w + b - 1] - counts[w - 1];
                if cur_sum < best_total {
                    best_total = cur_sum;
                    best_w = w;
                    if best_total == 0 {
                        break;
                    }
                }
            }
            if best_total > 0 && best_total <= MAX_BLOCK_CANDIDATES {
                (_, best_ranges) = self.probe_window(&delimiter[best_w..best_w + win_len]);
            }
        }

        if best_total == 0 {
            return BlockQuery::NotFound;
        }
        if best_total > MAX_BLOCK_CANDIDATES {
            return BlockQuery::Fallback;
        }

        let mut cands = Vec::with_capacity(best_total);
        for (j, (lo, hi)) in best_ranges.into_iter().enumerate() {
            let off = best_w + j;
            for e in &self.entries[lo..hi] {
                let log_pos = e.log_pos as usize;
                if log_pos < off {
                    continue;
                }
                let cand = log_pos - off;
                if cand >= current_top_log_pos && cand + delimiter.len() <= self.build_total_log {
                    cands.push(cand);
                }
            }
        }
        cands.sort_unstable();
        cands.dedup();

        for cand in cands {
            let matched = if !self.at_letter {
                let cand_rem = self.build_total_raw - cand;
                if raw_token_at(indexed_frames, reach_base, cand_rem - (delimiter.len() - 1))
                    != Some(&delimiter[delimiter.len() - 1])
                    || raw_token_at(indexed_frames, reach_base, cand_rem) != Some(&delimiter[0])
                    || raw_token_at(indexed_frames, reach_base, cand_rem - delimiter.len() / 2)
                        != Some(&delimiter[delimiter.len() / 2])
                {
                    false
                } else {
                    UpcomingTokens::at_eof_remaining(indexed_frames, reach_base, cand_rem, false)
                        .take(delimiter.len())
                        .eq(delimiter.iter().map(Cow::Borrowed))
                }
            } else {
                let bi = cand / b;
                let block_start = bi * b;
                if block_start >= current_top_log_pos {
                    let rem = self.block_raw_starts[bi] as usize;
                    UpcomingTokens::at_eof_remaining(indexed_frames, reach_base, rem, true)
                        .skip(cand - block_start)
                        .take(delimiter.len())
                        .eq(delimiter.iter().map(Cow::Borrowed))
                } else {
                    UpcomingTokens::new(indexed_frames, true)
                        .skip(cand - current_top_log_pos)
                        .take(delimiter.len())
                        .eq(delimiter.iter().map(Cow::Borrowed))
                }
            };
            if matched {
                if self.depth_zero_only {
                    return BlockQuery::Found(cand - current_top_log_pos);
                }
                return BlockQuery::Fallback;
            }
        }

        BlockQuery::NotFound
    }
}

fn kmp_prefix_table(pattern: &[TexToken]) -> Vec<usize> {
    let mut lps = vec![0usize; pattern.len()];
    let mut prefix = 0usize;
    for i in 1..pattern.len() {
        while prefix > 0 && pattern[i] != pattern[prefix] {
            prefix = lps[prefix - 1];
        }
        if pattern[i] == pattern[prefix] {
            prefix += 1;
            lps[i] = prefix;
        }
    }
    lps
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum DelimKey {
    Id(u64),
    Char(char),
}

/// Memoized EOF miss for a delimited match or character closing check over all
/// frames with `serial <= max_serial` up to `collector_serial`.
#[derive(Debug)]
struct DelimMiss {
    at_letter: bool,
    collector_serial: Option<u64>,
    max_serial: u64,
    valid_for_rem_braces: Option<i64>,
}

/// A name refused within an expansion: from level `from` on, as long as the
/// expansion it is anchored to has tokens pending (always, without one); or,
/// if `recursive`, only where it is used inside an expansion of itself.
#[derive(Debug)]
struct Refusal {
    name: String,
    from: usize,
    anchor: Option<Weak<Expansion>>,
    recursive: bool,
    seq: u64,
}

impl Refusal {
    fn is_alive(&self) -> bool {
        self.anchor.as_ref().is_none_or(|a| a.strong_count() > 0)
    }

    fn refuses(&self, name: &str, level: usize, src: Option<&Rc<Expansion>>) -> bool {
        self.name == name
            && if self.recursive {
                Expansion::contains(src, name)
            } else {
                level >= self.from
            }
    }
}

/// A `\csname` whose name is being read: the place of the control sequence
/// it makes, the frames that were pending when it started (`serial`), the
/// number of collecting frames open then, and the tokens `\expandafter` set
/// aside, put back after the control sequence.
#[derive(Debug)]
struct Name {
    place: Place,
    serial: u64,
    frames: usize,
    then: Vec<(TexToken, Place)>,
}

/// An open environment, and the ones it is nested in.
#[derive(Debug)]
struct Env {
    name: String,
    raw: bool,
    up: Option<Rc<Env>>,
}

/// Counts of environments closed by [`InputStack::close_env`].
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct ClosedEnvs {
    pub(crate) expanded: usize,
    pub(crate) total: usize,
}

impl Drop for Env {
    fn drop(&mut self) {
        let mut up = self.up.take();
        while let Some(e) = up {
            up = Rc::try_unwrap(e).ok().and_then(|mut e| e.up.take());
        }
    }
}

#[derive(Debug)]
pub(crate) struct Frame {
    /// Remaining tokens, stored in reverse so the next token is at the end.
    tokens: Vec<TexToken>,
    /// Where every token in the frame comes from.
    pub(crate) place: Place,
    /// Frames pushed later have higher serial numbers.
    serial: u64,
    /// Net brace balance (`{` = +1, `}` = -1) of `tokens`.
    net_braces: i64,
    /// Cumulative token count across all frames strictly below this frame.
    cum_tokens_below: usize,
    /// Cumulative net brace balance across all frames strictly below this frame.
    cum_braces_below: i64,
    /// Minimum running brace balance reached from the top of this frame when unstarted.
    min_brace_from_top: i64,
    /// Bottom frame index of the contiguous unstarted run containing this frame.
    brace_run_base: usize,
    /// Maximum `(cum_braces_below + net_braces) - min_brace_from_top` across `brace_run_base..=self`.
    brace_run_peak: i64,
    /// Lazy brace index built only after an unclosed `{...}` scan reaches EOF.
    brace_index: Option<BraceIndex>,
    /// A token has been read from it.
    started: bool,
    /// Index of the frame that stands for the expansion this frame belongs
    /// to (its first frame), or of the frame itself.
    owner: usize,
    /// It stands for the expansion of its place.
    origin: bool,
    /// Tokens read from the expansion, and refused macro uses among them.
    reads: usize,
    refusals: usize,
    /// Part of an expansion that started after the checkpoint.
    live: bool,
    pub(crate) collect: Option<Collect>,
}

impl Frame {
    pub(crate) fn is_exhausted(&self) -> bool {
        self.tokens.is_empty()
    }
}

/// A stack of token frames, read from the top down.
#[derive(Debug)]
pub(crate) struct InputStack {
    frames: Vec<Frame>,
    /// Number of collecting frames on the stack.
    collectors: usize,
    /// Place of the token read last, and index of its frame.
    place: Place,
    last_frame: usize,
    /// Places of the tokens read since [`InputStack::start_recording`].
    recorded: Option<Vec<Place>>,
    /// Tokens read since [`InputStack::keep_tokens`].
    kept: Option<Vec<TexToken>>,
    at_letter: bool,
    /// A definition is being read: its bodies keep [`BOUNDARY`]s.
    pub(crate) marking: bool,
    /// Serial number of the next frame, number of tokens read, and for the
    /// tokens read so far, the lowest frame serial read from since each
    /// time (see [`InputStack::progressed`]).
    next_serial: u64,
    clock: u64,
    lows: Vec<(u64, u64)>,
    /// `\csname` names being read, innermost last.
    names: Vec<Name>,
    /// The innermost open environment, at present and at the checkpoint.
    envs: Option<Rc<Env>>,
    checkpoint_envs: Option<Rc<Env>>,
    /// Frames below this index were on the stack at the checkpoint.
    base: usize,
    /// Number of non-exhausted expansion frames (and collecting frames)
    /// pushed since the checkpoint.
    live: usize,
    /// Tokens read from below `base` since the checkpoint.
    log: Vec<(TexToken, Place)>,
    /// Skip recording rollback tokens while isolating closed over-limit tails.
    suppress_log: bool,
    /// The end of the input (or of a collecting frame below `base`) was
    /// reached since the checkpoint.
    hit_end: bool,
    /// The engine's state at the checkpoint.
    pub(crate) checkpoint: Checkpoint,
    /// Expansions undone for exceeding the token limit, by first token.
    undone: HashMap<String, Vec<Undone>>,
    undone_generation: u64,
    undone_entries: usize,
    undone_tokens: usize,
    /// Remaining argument tokens belonging to the currently replayed undone
    /// invocation, drained verbatim instead of executing as document body.
    pub(crate) refused_remaining: usize,
    /// Whether `\expandafter` should also drain its undone target's arguments.
    pub(crate) refused_eat_all: bool,
    /// Bounded EOF-miss cache for delimited scans.
    delim_eof_misses: HashMap<DelimKey, DelimMiss>,
    delim_eof_order: VecDeque<DelimKey>,
    /// Memory-bounded stack-wide multi-scale filter for delimited scans.
    delim_filter: Option<StackDelimFilter>,
    delim_miss_scans: u8,
    /// Lazy exact aligned-block indexes by delimiter length band (`B = 4, 16, 64, 256`).
    delim_blocks: [Option<StackBlockIndex>; 4],
    delim_block_fp_scans: [u8; 4],
    /// The token limit was exceeded: undo back to the checkpoint.
    pub(crate) exceeded: bool,
    /// ... by a runaway recursion.
    pub(crate) runaway: bool,
    /// Refuse every expansion until the next token is read.
    pub(crate) refusing: bool,
    /// `DepthExceeded` was reported in the current top-level expansion.
    pub(crate) depth_warned: bool,
    /// `TokenLimitExceeded` was reported in the current top-level expansion.
    pub(crate) token_warned: bool,
    /// Names refused in the current top-level expansion; number of
    /// refusals made so far, and at the checkpoint.
    refused: Vec<Refusal>,
    refusal_seq: u64,
    checkpoint_seq: u64,
}

impl InputStack {
    /// Create a stack reading document text `tokens` at nesting level
    /// `level`.
    pub(crate) fn new(tokens: Vec<TexToken>, level: usize) -> Self {
        let place = Place::text(level);
        let mut stack = InputStack {
            frames: Vec::new(),
            collectors: 0,
            place: place.clone(),
            last_frame: 0,
            recorded: None,
            kept: None,
            at_letter: false,
            marking: false,
            next_serial: 0,
            clock: 0,
            lows: Vec::new(),
            names: Vec::new(),
            envs: None,
            checkpoint_envs: None,
            base: 0,
            live: 0,
            log: Vec::new(),
            suppress_log: false,
            hit_end: false,
            checkpoint: Checkpoint::default(),
            undone: HashMap::new(),
            undone_generation: 0,
            undone_entries: 0,
            undone_tokens: 0,
            refused_remaining: 0,
            refused_eat_all: false,
            delim_eof_misses: HashMap::new(),
            delim_eof_order: VecDeque::new(),
            delim_filter: None,
            delim_miss_scans: 0,
            delim_blocks: Default::default(),
            delim_block_fp_scans: [0; 4],
            exceeded: false,
            runaway: false,
            refusing: false,
            depth_warned: false,
            token_warned: false,
            refused: Vec::new(),
            refusal_seq: 0,
            checkpoint_seq: 0,
        };
        let runs = Runs::of(tokens, true).finish();
        if runs.is_empty() {
            stack.push_frame(Vec::new(), place.clone(), None);
        }
        for run in runs.into_iter().rev() {
            stack.push_frame(run.tokens, place.clone(), None);
        }
        stack
    }

    fn push_frame(&mut self, mut tokens: Vec<TexToken>, place: Place, owner: Option<usize>) {
        let mut net_braces = 0i64;
        let mut min_brace_from_top = 0i64;
        for tok in &tokens {
            match tok {
                TexToken::BeginGroup => net_braces += 1,
                TexToken::EndGroup => {
                    net_braces -= 1;
                    if net_braces < min_brace_from_top {
                        min_brace_from_top = net_braces;
                    }
                }
                _ => {}
            }
        }
        tokens.reverse();
        let (cum_tokens_below, cum_braces_below) = self.frames.last().map_or((0, 0), |prev| {
            (
                prev.cum_tokens_below + prev.tokens.len(),
                prev.cum_braces_below + prev.net_braces,
            )
        });
        let live = owner.is_some() && !tokens.is_empty();
        self.live += usize::from(live);
        if let Some(src) = &place.src {
            src.pending.set(src.pending.get() + tokens.len());
        }
        let index = self.frames.len();
        let peak = (cum_braces_below + net_braces) - min_brace_from_top;
        let (brace_run_base, brace_run_peak) = match self.frames.last() {
            Some(prev) if !prev.started => (prev.brace_run_base, prev.brace_run_peak.max(peak)),
            _ => (index, peak),
        };
        self.frames.push(Frame {
            tokens,
            place,
            serial: self.next_serial,
            net_braces,
            cum_tokens_below,
            cum_braces_below,
            min_brace_from_top,
            brace_run_base,
            brace_run_peak,
            brace_index: None,
            started: false,
            owner: owner.unwrap_or(index),
            origin: false,
            reads: 0,
            refusals: 0,
            live,
            collect: None,
        });
        self.next_serial += 1;
    }

    /// Put `tokens`, from `place`, in front of the remaining input.
    pub(crate) fn push(&mut self, tokens: Vec<TexToken>, place: Place) {
        self.drop_exhausted();
        self.push_frame(tokens, place, None);
    }

    /// Put isolated `tokens` in front of the remaining input as raw tokens
    /// that bypass macro expansion and group scoping.
    pub(crate) fn push_raw(&mut self, tokens: Vec<TexToken>, level: usize) {
        if tokens.is_empty() {
            return;
        }
        self.drop_exhausted();
        self.push_frame(
            tokens,
            Place {
                level,
                raw: true,
                ..Place::default()
            },
            None,
        );
    }

    /// Whether the next readable token (after `prepare_top` / `peek_token`)
    /// comes from a raw frame.
    pub(crate) fn top_is_raw(&self) -> bool {
        self.frames.last().is_some_and(|f| f.place.raw)
    }

    /// A new expansion of `name` (`None` for an `\edef` body), used at
    /// `level` inside `parent`; its text is pushed next (see
    /// [`InputStack::push_expansion`]).
    pub(crate) fn new_expansion(
        &self,
        name: Option<&str>,
        level: usize,
        parent: Option<Rc<Expansion>>,
    ) -> Rc<Expansion> {
        Rc::new(Expansion {
            name: name.map(str::to_string),
            level,
            parent,
            serial: self.next_serial,
            clock: self.clock,
            pending: Cell::new(0),
            refused: Cell::new(false),
        })
    }

    /// Put the replacement text of `expansion` in front of the remaining
    /// input at nesting level `level`, collecting its expansion if `collect`
    /// is given. The text is given as runs of tokens that are document text
    /// or not (see [`Runs`]); the frame of the last run stands for the whole
    /// expansion.
    pub(crate) fn push_expansion(
        &mut self,
        runs: Vec<Run>,
        level: usize,
        expansion: Rc<Expansion>,
        collect: Option<Collect>,
    ) {
        self.drop_exhausted();
        let owner = self.frames.len();
        let place = |doc, arg_reset, raw| Place {
            level,
            doc,
            arg_reset,
            raw,
            src: Some(expansion.clone()),
            sep: false,
        };
        let mut runs = runs.into_iter().rev();
        let (tokens, doc, arg_reset, raw) = match runs.next() {
            Some(run) => (run.tokens, run.doc, run.arg_reset, run.raw),
            None => (Vec::new(), false, false, false),
        };
        self.push_frame(tokens, place(doc, arg_reset, raw), Some(owner));
        let frame = &mut self.frames[owner];
        if collect.is_some() {
            self.collectors += 1;
            self.live += usize::from(!frame.live);
            frame.live = true;
            frame.brace_run_base = owner;
            frame.brace_run_peak =
                (frame.cum_braces_below + frame.net_braces) - frame.min_brace_from_top;
        }
        frame.origin = true;
        frame.collect = collect;
        for run in runs {
            self.push_frame(
                run.tokens,
                place(run.doc, run.arg_reset, run.raw),
                Some(owner),
            );
        }
    }

    /// Put tokens that keep their own places back in front of the input;
    /// a token that started its frame starts one again.
    pub(crate) fn push_leveled(&mut self, tokens: Vec<(TexToken, Place)>) {
        let mut runs: Vec<(Vec<TexToken>, Place)> = Vec::new();
        for (token, place) in tokens {
            match runs.last_mut() {
                Some((run, run_place)) if !place.sep && run_place.same_frame(&place) => {
                    run.push(token)
                }
                _ => runs.push((vec![token], place)),
            }
        }
        for (run, mut place) in runs.into_iter().rev() {
            place.sep = false;
            self.push(run, place);
        }
    }

    /// Number of collecting frames on the stack and `\csname` names being
    /// read: the expansions whose output is written apart.
    pub(crate) fn collectors(&self) -> usize {
        self.collectors + self.names.len()
    }

    /// Remove the collecting frame on top once all of it has been read.
    pub(crate) fn finish_collector(&mut self) -> Option<Frame> {
        self.drop_exhausted();
        let top = self.frames.last()?;
        if top.collect.is_none() || !top.is_exhausted() {
            return None;
        }
        self.collectors -= 1;
        let frame = self.frames.pop()?;
        self.release(self.frames.len(), &frame);
        Some(frame)
    }

    /// Frame `index`, which was `frame`, is done with.
    fn release(&mut self, index: usize, frame: &Frame) {
        if frame.live && index >= self.base {
            self.live -= 1;
        }
    }

    /// Start reading the name of a `\csname` read at `place`; `then` are
    /// the tokens `\expandafter` set aside.
    pub(crate) fn open_name(&mut self, place: Place, then: Vec<(TexToken, Place)>) {
        self.names.push(Name {
            place,
            serial: self.next_serial,
            frames: self.collectors,
            then,
        });
    }

    /// Whether a `\csname` name is being read.
    pub(crate) fn reading_name(&self) -> bool {
        !self.names.is_empty()
    }

    /// Whether an `\edef`-style collecting frame is currently active on the stack.
    pub(crate) fn in_collecting_edef(&self) -> bool {
        self.frames
            .iter()
            .any(|f| matches!(f.collect, Some(Collect::Edef { .. })))
    }

    /// Whether the innermost expansion written apart is a `\csname` name.
    pub(crate) fn in_name(&self) -> bool {
        self.names
            .last()
            .is_some_and(|n| n.frames == self.collectors)
    }

    /// End the innermost `\csname` name: the place of the control sequence
    /// it makes (the deepest of the tokens it was read from, document text
    /// if they all are), and the tokens set aside for after it.
    pub(crate) fn close_name(&mut self) -> Option<(Place, Vec<(TexToken, Place)>)> {
        let name = self.names.pop()?;
        if let Some(outer) = self.names.last_mut() {
            let place = std::mem::take(&mut outer.place);
            outer.place = place.join(&name.place);
        }
        Some((name.place, name.then))
    }

    /// Open environment `name`.
    pub(crate) fn open_env(&mut self, name: &str) {
        self.envs = Some(Rc::new(Env {
            name: name.to_string(),
            raw: false,
            up: self.envs.take(),
        }));
    }

    /// Open a failed/raw environment `name` whose begin arguments failed to
    /// parse, so its matching `\end{name}` emits raw `\end{name}` without
    /// closing an outer environment of the same name.
    pub(crate) fn open_raw_env(&mut self, name: &str) {
        self.envs = Some(Rc::new(Env {
            name: name.to_string(),
            raw: true,
            up: self.envs.take(),
        }));
    }

    /// Whether the innermost open environment matching `name` was opened raw.
    pub(crate) fn top_matching_env_is_raw(&self, name: &str) -> bool {
        let mut env = self.envs.as_ref();
        while let Some(e) = env {
            if e.name == name {
                return e.raw;
            }
            env = e.up.as_ref();
        }
        false
    }

    /// Close environment `name`, and the environments opened inside it that
    /// are still open; returns how many total and expanded environments were
    /// closed (none if `name` is not open).
    pub(crate) fn close_env(&mut self, name: &str) -> ClosedEnvs {
        let mut total = 0usize;
        let mut expanded = 0usize;
        let mut env = self.envs.as_ref();
        while let Some(e) = env {
            total += 1;
            expanded += usize::from(!e.raw);
            if e.name == name {
                break;
            }
            env = e.up.as_ref();
        }
        if env.is_none() {
            return ClosedEnvs::default();
        }
        for _ in 0..total {
            self.envs = self.envs.take().and_then(|e| match Rc::try_unwrap(e) {
                Ok(mut e) => e.up.take(),
                Err(e) => e.up.clone(),
            });
        }
        ClosedEnvs { expanded, total }
    }

    /// Place of the token read last.
    pub(crate) fn place(&self) -> Place {
        self.place.clone()
    }

    /// Whether, since `expansion` started, a token has been read from the
    /// input that was pending below it then.
    pub(crate) fn progressed(&self, expansion: &Expansion) -> bool {
        let since = self
            .lows
            .partition_point(|&(clock, _)| clock <= expansion.clock);
        self.lows
            .get(since)
            .is_some_and(|&(_, serial)| serial < expansion.serial)
    }

    /// Start recording the place of every token read.
    pub(crate) fn start_recording(&mut self) {
        self.recorded = Some(Vec::new());
    }

    /// Start keeping every token read.
    pub(crate) fn keep_tokens(&mut self) {
        self.kept = Some(Vec::new());
    }

    /// Stop keeping tokens; the tokens read since
    /// [`InputStack::keep_tokens`], in reading order.
    pub(crate) fn take_kept_tokens(&mut self) -> Vec<TexToken> {
        self.kept.take().unwrap_or_default()
    }

    /// Number of places recorded so far.
    pub(crate) fn recorded_len(&self) -> usize {
        self.recorded.as_ref().map_or(0, Vec::len)
    }

    /// Stop recording; the places of the tokens read since
    /// [`InputStack::start_recording`], in reading order.
    pub(crate) fn take_recorded(&mut self) -> Vec<Place> {
        self.recorded.take().unwrap_or_default()
    }

    /// A document token was read: a new top-level expansion starts.
    pub(crate) fn start_top_level(&mut self) {
        self.depth_warned = false;
        self.token_warned = false;
        self.refused.clear();
    }

    /// Whether `name`, used at `level` in expansion `src`, is refused.
    pub(crate) fn is_refused(
        &mut self,
        name: &str,
        level: usize,
        src: Option<&Rc<Expansion>>,
    ) -> bool {
        if self.refused.is_empty() {
            return false;
        }
        self.refused.retain(Refusal::is_alive);
        self.refused.iter().any(|r| r.refuses(name, level, src))
    }

    /// Refuse `name`, used at `level` in expansion `src`. If it is being
    /// expanded already (a runaway recursion), it is refused deeper than the
    /// outermost such expansion as long as that one has tokens pending, so
    /// a recursion that branches stops at once, while a later use of the
    /// name expands; for the rest of the top-level expansion, only a use of
    /// it inside an expansion of itself (a recursion again) is then refused
    /// at once. Else (nesting too deep) it is refused from `level` on for
    /// the rest of the top-level expansion, so that a finite expansion that
    /// branches stops at once too.
    pub(crate) fn refuse(&mut self, name: &str, level: usize, src: Option<&Rc<Expansion>>) {
        let root = Expansion::outermost(src, name);
        let runaway = root.is_some();
        let (from, anchor) = match root {
            Some(root) => (root.level + 1, Some(Rc::downgrade(&root))),
            None => (level, None),
        };
        self.add_refusal(name, from, anchor, false);
        if runaway && !self.refused.iter().any(|r| r.recursive && r.name == name) {
            self.add_refusal(name, 0, None, true);
        }
    }

    fn add_refusal(
        &mut self,
        name: &str,
        from: usize,
        anchor: Option<Weak<Expansion>>,
        recursive: bool,
    ) {
        self.refused.push(Refusal {
            name: name.to_string(),
            from,
            anchor,
            recursive,
            seq: self.refusal_seq,
        });
        self.refusal_seq += 1;
    }

    /// The macro use read last was refused.
    pub(crate) fn note_refusal(&mut self) {
        if let Some(owner) = self.frames.get(self.last_frame).map(|f| f.owner) {
            if let Some(frame) = self.frames.get_mut(owner) {
                frame.refusals += 1;
            }
        }
    }

    /// Treat `@` as a letter (`\makeatletter`) or not when reading control
    /// sequence names.
    pub(crate) fn set_at_letter(&mut self, at_letter: bool) {
        self.at_letter = at_letter;
    }

    /// Whether an expansion pushed since the checkpoint is still pending
    /// (or a `\csname` name is being read).
    pub(crate) fn pending(&self) -> bool {
        self.live > 0 || !self.names.is_empty()
    }

    /// Take a checkpoint: what is on the stack now stays if what follows is
    /// undone. If `first` (the token read last) is given, it counts as read
    /// after the checkpoint. Never taken while a `\csname` name is read.
    pub(crate) fn commit(&mut self, checkpoint: Checkpoint, first: Option<&TexToken>) {
        self.checkpoint = Checkpoint {
            refused: self.refused.len(),
            ..checkpoint
        };
        self.checkpoint_seq = self.refusal_seq;
        self.checkpoint_envs = self.envs.clone();
        let first = match first {
            Some(_) if self.last_frame < self.base => self.log.pop(),
            first => first.map(|t| (t.clone(), self.place.clone())),
        };
        self.base = self.frames.len();
        self.live = 0;
        self.hit_end = false;
        self.log.clear();
        self.log.extend(first);
    }

    pub(crate) fn clock(&self) -> u64 {
        self.clock
    }

    pub(crate) fn take_refused_remaining(&mut self) -> usize {
        std::mem::take(&mut self.refused_remaining)
    }

    fn clear_eof_misses(&mut self) {
        self.delim_eof_misses.clear();
        self.delim_eof_order.clear();
        self.delim_filter = None;
        self.delim_miss_scans = 0;
        self.delim_blocks = Default::default();
        self.delim_block_fp_scans = [0; 4];
    }

    fn retain_delim_caches(&mut self, keep_at_letter: bool) {
        if self
            .delim_filter
            .as_ref()
            .is_some_and(|f| f.at_letter != keep_at_letter)
        {
            self.delim_filter = None;
            self.delim_miss_scans = 0;
        }
        for (band, slot) in self.delim_blocks.iter_mut().enumerate() {
            if slot.as_ref().is_some_and(|b| b.at_letter != keep_at_letter) {
                *slot = None;
                self.delim_block_fp_scans[band] = 0;
            }
        }
        self.delim_eof_misses
            .retain(|_, m| m.at_letter == keep_at_letter);
        let misses = &self.delim_eof_misses;
        self.delim_eof_order.retain(|k| misses.contains_key(k));
    }

    fn record_delim_miss(&mut self, key: DelimKey, miss: DelimMiss) {
        Self::insert_delim_miss(
            &mut self.delim_eof_misses,
            &mut self.delim_eof_order,
            key,
            miss,
        );
    }

    fn insert_delim_miss(
        misses: &mut HashMap<DelimKey, DelimMiss>,
        order: &mut VecDeque<DelimKey>,
        key: DelimKey,
        miss: DelimMiss,
    ) {
        if let std::collections::hash_map::Entry::Occupied(mut e) = misses.entry(key) {
            e.insert(miss);
            return;
        }
        while misses.len() >= MAX_DELIM_EOF_MISSES {
            let Some(old) = order.pop_front() else {
                break;
            };
            misses.remove(&old);
        }
        order.push_back(key);
        misses.insert(key, miss);
    }

    fn clear_undone(&mut self, generation: u64) {
        self.undone.clear();
        self.undone_entries = 0;
        self.undone_tokens = 0;
        self.undone_generation = generation;
    }

    /// Undo what was read and pushed since the checkpoint: drop the frames
    /// pushed since and put back the tokens read from below it, every one at
    /// its place. Remembered if the expansion started with nothing charged
    /// or refused, so that the same expansion in the same state is undone
    /// at once next time (see [`InputStack::was_undone`]).
    pub(crate) fn undo(&mut self) {
        for frame in self.frames.drain(self.base..) {
            self.collectors -= usize::from(frame.collect.is_some());
            if let Some(src) = &frame.place.src {
                src.pending.set(src.pending.get() - frame.tokens.len());
            }
        }
        let checkpoint_seq = self.checkpoint_seq;
        self.refused.retain(|r| r.seq < checkpoint_seq);
        for name in self.names.drain(..) {
            for (_, place) in &name.then {
                place.unhold();
            }
        }
        self.envs = self.checkpoint_envs.clone();
        let log = std::mem::take(&mut self.log);
        let refused_len = log.len();
        let checkpoint = self.checkpoint;
        if checkpoint.generation != self.undone_generation {
            self.clear_undone(checkpoint.generation);
        }
        let unchanged = checkpoint.count == 0 && checkpoint.refused == 0;
        let replayable = !self.hit_end && !checkpoint.at_letter;
        if let (true, true, Some((TexToken::ControlSeq(name), _))) =
            (unchanged, replayable, log.first())
        {
            if log.len() <= MAX_UNDONE_LOG_TOKENS {
                let undone = Undone {
                    next: self.upcoming().next().map(|(t, p)| (t.clone(), p.bare())),
                    tokens: log.iter().map(|(t, p)| (t.clone(), p.bare())).collect(),
                    generation: checkpoint.generation,
                    math_mode: checkpoint.math_mode,
                    runaway: self.runaway,
                    eat_all: self.refused_eat_all,
                };
                let token_cost = undone.tokens.len();
                if let Some(list) = self.undone.get_mut(name) {
                    while list.len() >= MAX_UNDONE_PER_NAME {
                        let removed = list.remove(0);
                        self.undone_entries = self.undone_entries.saturating_sub(1);
                        self.undone_tokens =
                            self.undone_tokens.saturating_sub(removed.tokens.len());
                    }
                }
                if self.undone_entries >= MAX_UNDONE_ENTRIES
                    || self.undone_tokens.saturating_add(token_cost) > MAX_UNDONE_TOTAL_TOKENS
                {
                    self.clear_undone(checkpoint.generation);
                }
                self.undone.entry(name.clone()).or_default().push(undone);
                self.undone_entries += 1;
                self.undone_tokens += token_cost;
            }
        }
        self.runaway = false;
        self.clear_eof_misses();
        self.push_leveled(log);
        self.commit(checkpoint, None);
        self.refusing = true;
        self.refused_remaining = refused_len;
    }

    /// Whether the expansion of `name`, just read, was undone before in the
    /// same state with the same tokens following; if so, returns `(runaway,
    /// remaining_arg_len, eat_all)`.
    pub(crate) fn was_undone(
        &self,
        name: &str,
        generation: u64,
        math_mode: bool,
    ) -> Option<(bool, usize, bool)> {
        if self.undone.is_empty()
            || self.undone_generation != generation
            || self.checkpoint.count != 0
            || self.checkpoint.at_letter
            || self.log.len() != 1
        {
            return None;
        }
        let list = self.undone.get(name)?;
        list.iter()
            .find(|u| {
                u.generation == generation
                    && u.math_mode == math_mode
                    && u.tokens[0].1.key() == self.place.key()
                    && self.upcoming_is(&u.tokens[1..], u.next.as_ref())
            })
            .map(|u| (u.runaway, u.tokens.len().saturating_sub(1), u.eat_all))
    }

    /// The tokens that will be read next, with their places, up to the end
    /// of the input or of a collecting frame.
    fn upcoming(&self) -> impl Iterator<Item = (&TexToken, &Place)> + '_ {
        let (reach, _) = self.active_reach();
        self.frames[reach..]
            .iter()
            .rev()
            .flat_map(|f| f.tokens.iter().rev().map(move |t| (t, &f.place)))
    }

    fn upcoming_is(&self, tokens: &[(TexToken, Place)], next: Option<&(TexToken, Place)>) -> bool {
        let same = |a: Option<(&TexToken, &Place)>, b: Option<&(TexToken, Place)>| match (a, b) {
            (Some((t, p)), Some((u, q))) => t == u && p.key() == q.key(),
            (a, b) => a.is_none() && b.is_none(),
        };
        let mut upcoming = self.upcoming();
        tokens.iter().all(|t| same(upcoming.next(), Some(t))) && same(upcoming.next(), next)
    }

    /// Drop exhausted frames above the bottom frame. A collecting frame stays
    /// until the engine finishes it, so reading stops at its end. An
    /// expansion that read nothing but refused macro uses refuses its own
    /// name where it was used.
    fn drop_exhausted(&mut self) {
        while self.frames.len() > 1
            && self
                .frames
                .last()
                .is_some_and(|f| f.is_exhausted() && f.collect.is_none())
        {
            let Some(frame) = self.frames.pop() else {
                break;
            };
            if frame.origin && frame.refusals > 0 && frame.refusals == frame.reads {
                if let Some(e) = &frame.place.src {
                    if let Some(name) = &e.name {
                        self.refuse(name, e.level, e.parent.as_ref());
                    }
                }
            }
        }
        self.base = self.base.min(self.frames.len());
    }
}

/// Under `\makeatletter`, return `(start, suffix)` for `@` and following
/// ASCII letters immediately ahead of `tokens[idx]` (which sits at the
/// higher index because frames store tokens reversed), or `None` if nothing
/// glues onto `tokens[idx]`.
fn at_letter_glue_span(tokens: &[TexToken], idx: usize) -> Option<(usize, String)> {
    let TexToken::ControlSeq(name) = &tokens[idx] else {
        return None;
    };
    if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphabetic() || b == b'@') {
        return None;
    }
    let mut glue = name.ends_with('@');
    let mut start = idx;
    while start > 0 {
        match &tokens[start - 1] {
            TexToken::Char('@') => glue = true,
            TexToken::Char(c) if glue && c.is_ascii_alphabetic() => {}
            _ => break,
        }
        start -= 1;
    }
    if start == idx {
        return None;
    }
    let suffix: String = tokens[start..idx]
        .iter()
        .rev()
        .filter_map(|t| match t {
            TexToken::Char(c) => Some(*c),
            _ => None,
        })
        .collect();
    Some((start, suffix))
}

fn would_split_at_letter(popped: &TexToken, next_in_frame: Option<&TexToken>) -> bool {
    let (TexToken::ControlSeq(name), Some(next)) = (popped, next_in_frame) else {
        return false;
    };
    if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphabetic() || b == b'@') {
        return false;
    }
    matches!(next, TexToken::Char('@'))
        || (name.ends_with('@') && matches!(next, TexToken::Char(c) if c.is_ascii_alphabetic()))
}

fn next_glued_token<'a>(
    tokens: &'a [TexToken],
    idx: &mut usize,
    raw: bool,
    at_letter: bool,
) -> Option<Cow<'a, TexToken>> {
    if *idx == 0 {
        return None;
    }
    *idx -= 1;
    if at_letter && !raw {
        if let (TexToken::ControlSeq(name), Some((start, suffix))) =
            (&tokens[*idx], at_letter_glue_span(tokens, *idx))
        {
            let mut merged = String::with_capacity(name.len() + suffix.len());
            merged.push_str(name);
            merged.push_str(&suffix);
            *idx = start;
            return Some(Cow::Owned(TexToken::ControlSeq(merged)));
        }
    }
    Some(Cow::Borrowed(&tokens[*idx]))
}

/// Read-only iterator over readable tokens up to any open collecting frame
/// boundary, applying `\makeatletter` intra-frame `@`-gluing identically to
/// [`InputStack::next`].
#[derive(Clone)]
pub(crate) struct UpcomingTokens<'a> {
    frames: &'a [Frame],
    frame_rev: usize,
    idx: usize,
    at_letter: bool,
}

impl<'a> UpcomingTokens<'a> {
    fn new(frames: &'a [Frame], at_letter: bool) -> Self {
        let idx = frames.last().map_or(0, |f| f.tokens.len());
        Self {
            frames,
            frame_rev: 0,
            idx,
            at_letter,
        }
    }

    fn at_eof_remaining(
        frames: &'a [Frame],
        reach_base: usize,
        rem: usize,
        at_letter: bool,
    ) -> Self {
        if rem == 0 || frames.is_empty() {
            return Self {
                frames,
                frame_rev: frames.len(),
                idx: 0,
                at_letter,
            };
        }
        let fi =
            frames.partition_point(|f| (f.cum_tokens_below - reach_base) + f.tokens.len() < rem);
        if fi >= frames.len() {
            return Self {
                frames,
                frame_rev: frames.len(),
                idx: 0,
                at_letter,
            };
        }
        let f = &frames[fi];
        let idx = rem
            .saturating_sub(f.cum_tokens_below - reach_base)
            .min(f.tokens.len());
        Self {
            frames,
            frame_rev: frames.len() - 1 - fi,
            idx,
            at_letter,
        }
    }

    fn current_eof_offset(&self, reach_base: usize) -> usize {
        if self.frame_rev >= self.frames.len() {
            return 0;
        }
        let frame_idx = self.frames.len() - 1 - self.frame_rev;
        (self.frames[frame_idx].cum_tokens_below - reach_base) + self.idx
    }
}

impl<'a> Iterator for UpcomingTokens<'a> {
    type Item = Cow<'a, TexToken>;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if self.frame_rev >= self.frames.len() {
                return None;
            }
            let frame_idx = self.frames.len() - 1 - self.frame_rev;
            let frame = &self.frames[frame_idx];
            if let Some(tok) = next_glued_token(
                &frame.tokens,
                &mut self.idx,
                frame.place.raw,
                self.at_letter,
            ) {
                return Some(tok);
            }
            self.frame_rev += 1;
            self.idx = if self.frame_rev < self.frames.len() {
                self.frames[self.frames.len() - 1 - self.frame_rev]
                    .tokens
                    .len()
            } else {
                0
            };
        }
    }
}

impl InputStack {
    /// Under `\makeatletter`, glue `@` and the letters around it onto the
    /// control sequence that is about to be read (`\foo` `@` `b` `a` `r`
    /// becomes `\foo@bar`). Only tokens written right after it (in the same
    /// frame) are glued, and only the next token is affected, so text that
    /// is read later is left alone; letters are glued only once an `@` has
    /// been seen, so `\alpha x` stays `\alpha` followed by `x`.
    fn merge_at_letters(&mut self) {
        let Some(frame) = self.frames.last_mut() else {
            return;
        };
        if frame.place.raw {
            return;
        }
        let Some(top) = frame.tokens.len().checked_sub(1) else {
            return;
        };
        let Some((start, suffix)) = at_letter_glue_span(&frame.tokens, top) else {
            return;
        };
        // Draining `start..top` only removes `@` and ASCII letters and keeps the
        // glued control sequence at `start`, so `brace_index` and any
        // `at_letter == true` `delim_filter` / `delim_eof_misses` remain valid.
        frame.tokens.drain(start..top);
        if let Some(src) = &frame.place.src {
            src.pending.set(src.pending.get() - suffix.len());
        }
        if let Some(TexToken::ControlSeq(name)) = frame.tokens.last_mut() {
            name.push_str(&suffix);
        }
        self.retain_delim_caches(true);
    }

    fn active_reach(&self) -> (usize, Option<u64>) {
        if self.collectors == 0 {
            return (0, None);
        }
        match self.frames.iter().rposition(|f| f.collect.is_some()) {
            Some(idx) => (idx, Some(self.frames[idx].serial)),
            None => (0, None),
        }
    }

    /// Iterate over readable upcoming tokens (up to any collecting frame
    /// boundary) without mutating stack state or logs.
    pub(crate) fn upcoming_tokens(&self) -> UpcomingTokens<'_> {
        let (reach, _) = self.active_reach();
        UpcomingTokens::new(&self.frames[reach..], self.at_letter)
    }

    /// Find the token offset (at brace depth 0) where `delimiter` next occurs
    /// before EOF or a collecting frame, memoizing EOF misses so repeated missing
    /// delimiters stay linear across the whole document.
    pub(crate) fn find_delimited_match_compiled(
        &mut self,
        delimiter: &[TexToken],
        compiled: Option<&CompiledDelim>,
    ) -> Option<usize> {
        if delimiter.is_empty() {
            return None;
        }
        let (reach, collector_serial) = self.active_reach();
        let active_frames = &self.frames[reach..];
        let total_max_serial = active_frames.last().map_or(0, |f| f.serial);
        let (total_active_tokens, total_rem_braces) = frame_range_totals(active_frames);
        if total_active_tokens < delimiter.len() {
            return None;
        }

        let key = compiled.map(|c| DelimKey::Id(c.id)).or(match delimiter {
            [TexToken::Char(ch)] => Some(DelimKey::Char(*ch)),
            _ => None,
        });

        let mut scan_start_cap: Option<usize> = None;
        if let Some(miss) = key
            .and_then(|k| self.delim_eof_misses.get(&k))
            .filter(|m| m.at_letter == self.at_letter && m.collector_serial == collector_serial)
        {
            let split = active_frames.partition_point(|f| f.serial <= miss.max_serial);
            let (_, cached_rem_braces) = frame_range_totals(&active_frames[..split]);
            let (fresh_tokens, _) = frame_range_totals(&active_frames[split..]);
            if miss.valid_for_rem_braces.is_none()
                || miss.valid_for_rem_braces == Some(cached_rem_braces)
            {
                if fresh_tokens == 0 {
                    return None;
                }
                scan_start_cap = Some(fresh_tokens);
            }
        }

        let brace_free = compiled.map_or_else(
            || {
                !delimiter
                    .iter()
                    .any(|t| matches!(t, TexToken::BeginGroup | TexToken::EndGroup))
            },
            |c| c.brace_free,
        );

        let mut filter_applicable = false;
        if scan_start_cap.is_none() {
            if let Some(filter) = self.delim_filter.as_ref().filter(|f| {
                brace_free
                    && f.at_letter == self.at_letter
                    && f.collector_serial == collector_serial
            }) {
                let split = active_frames.partition_point(|f| f.serial <= filter.max_serial);
                let (rem_indexed_tokens, cached_rem_braces) =
                    frame_range_totals(&active_frames[..split]);
                let (fresh_tokens, _) = frame_range_totals(&active_frames[split..]);
                if !filter.depth_zero_only || cached_rem_braces == filter.build_rem_braces {
                    filter_applicable = true;
                    let all_same = compiled.map_or_else(
                        || delimiter.windows(2).all(|w| w[0] == w[1]),
                        |c| c.all_same,
                    );
                    if !filter.may_contain(delimiter, rem_indexed_tokens, all_same) {
                        let miss = DelimMiss {
                            at_letter: self.at_letter,
                            collector_serial,
                            max_serial: filter.max_serial,
                            valid_for_rem_braces: filter
                                .depth_zero_only
                                .then_some(filter.build_rem_braces),
                        };
                        if let Some(k) = key {
                            Self::insert_delim_miss(
                                &mut self.delim_eof_misses,
                                &mut self.delim_eof_order,
                                k,
                                miss,
                            );
                        }
                        if fresh_tokens == 0 {
                            return None;
                        }
                        scan_start_cap = Some(fresh_tokens);
                    }
                }
            }
        }

        let band_idx = if brace_free {
            StackBlockIndex::band_for_len(delimiter.len())
        } else {
            None
        };
        let mut next_block_band = band_idx;
        let mut fell_back_from_block = false;
        if scan_start_cap.is_none() {
            if let Some(start_band) = band_idx {
                for band in (0..=start_band).rev() {
                    let Some(block_idx) = self.delim_blocks[band].as_ref().filter(|b| {
                        b.at_letter == self.at_letter && b.collector_serial == collector_serial
                    }) else {
                        continue;
                    };
                    let split = active_frames.partition_point(|f| f.serial <= block_idx.max_serial);
                    let (rem_indexed_tokens, cached_rem_braces) =
                        frame_range_totals(&active_frames[..split]);
                    let (fresh_tokens, _) = frame_range_totals(&active_frames[split..]);
                    if block_idx.depth_zero_only && cached_rem_braces != block_idx.build_rem_braces
                    {
                        continue;
                    }
                    if fresh_tokens == 0 {
                        match block_idx.query(
                            &active_frames[..split],
                            rem_indexed_tokens,
                            delimiter,
                        ) {
                            BlockQuery::Found(pos) => return Some(pos),
                            BlockQuery::NotFound => {
                                if let Some(k) = key {
                                    Self::insert_delim_miss(
                                        &mut self.delim_eof_misses,
                                        &mut self.delim_eof_order,
                                        k,
                                        DelimMiss {
                                            at_letter: self.at_letter,
                                            collector_serial,
                                            max_serial: block_idx.max_serial,
                                            valid_for_rem_braces: block_idx
                                                .depth_zero_only
                                                .then_some(block_idx.build_rem_braces),
                                        },
                                    );
                                }
                                return None;
                            }
                            BlockQuery::Fallback => {
                                fell_back_from_block = true;
                                if next_block_band == Some(band) {
                                    next_block_band = band.checked_sub(1);
                                }
                            }
                        }
                    } else {
                        let reach_base = active_frames[0].cum_tokens_below;
                        let mut lps_owned = None;
                        let lps = match compiled {
                            Some(c) => c.lps(delimiter),
                            None => lps_owned.get_or_insert_with(|| kmp_prefix_table(delimiter)),
                        };
                        let mut upcoming = UpcomingTokens::new(active_frames, self.at_letter);
                        let mut depth = 0usize;
                        let mut matched = 0usize;
                        let mut pos = 0usize;
                        let mut fresh_logical = None;
                        let mut split_entry_depth = None;
                        while let Some(tok) = {
                            if fresh_logical.is_none()
                                && upcoming.current_eof_offset(reach_base) <= rem_indexed_tokens
                            {
                                fresh_logical = Some(pos);
                                split_entry_depth = Some(depth);
                            }
                            if fresh_logical.is_some_and(|cap| pos.saturating_sub(matched) >= cap) {
                                None
                            } else {
                                upcoming.next()
                            }
                        } {
                            let t = tok.as_ref();
                            if depth > 0 || matches!(t, TexToken::BeginGroup | TexToken::EndGroup) {
                                matched = 0;
                                match t {
                                    TexToken::BeginGroup => depth += 1,
                                    TexToken::EndGroup => depth = depth.saturating_sub(1),
                                    _ => {}
                                }
                                pos += 1;
                                continue;
                            }
                            while matched > 0 && *t != delimiter[matched] {
                                matched = lps[matched - 1];
                            }
                            if fresh_logical.is_some_and(|cap| pos.saturating_sub(matched) >= cap) {
                                break;
                            }
                            if *t == delimiter[matched] {
                                matched += 1;
                                if matched == delimiter.len() {
                                    return Some(pos + 1 - delimiter.len());
                                }
                            }
                            pos += 1;
                        }
                        let fresh_len = fresh_logical.unwrap_or(pos);
                        let entry_depth = split_entry_depth.unwrap_or(depth);
                        if entry_depth > 0 && block_idx.depth_zero_only {
                            return None;
                        }
                        if entry_depth == 0 {
                            match block_idx.query(
                                &active_frames[..split],
                                rem_indexed_tokens,
                                delimiter,
                            ) {
                                BlockQuery::Found(rel) => return Some(fresh_len + rel),
                                BlockQuery::NotFound => {
                                    if let Some(k) = key {
                                        Self::insert_delim_miss(
                                            &mut self.delim_eof_misses,
                                            &mut self.delim_eof_order,
                                            k,
                                            DelimMiss {
                                                at_letter: self.at_letter,
                                                collector_serial,
                                                max_serial: block_idx.max_serial,
                                                valid_for_rem_braces: block_idx
                                                    .depth_zero_only
                                                    .then_some(block_idx.build_rem_braces),
                                            },
                                        );
                                    }
                                    return None;
                                }
                                BlockQuery::Fallback => {
                                    fell_back_from_block = true;
                                    if next_block_band == Some(band) {
                                        next_block_band = band.checked_sub(1);
                                    }
                                }
                            }
                        } else {
                            next_block_band = None;
                            break;
                        }
                    }
                }
            }
        }

        if scan_start_cap == Some(1) && !self.at_letter && !active_frames.is_empty() {
            let reach_base = active_frames[0].cum_tokens_below;
            if raw_token_at(active_frames, reach_base, total_active_tokens) != Some(&delimiter[0])
                || (delimiter.len() > 1
                    && raw_token_at(
                        active_frames,
                        reach_base,
                        total_active_tokens + 1 - delimiter.len(),
                    ) != Some(&delimiter[delimiter.len() - 1]))
            {
                return None;
            }
        }

        let mut seen_anywhere = false;
        let mut dipped_below_zero = false;

        if delimiter.len() == 1 {
            let target = &delimiter[0];
            let mut depth = 0usize;
            for (pos, tok) in self.upcoming_tokens().enumerate() {
                if scan_start_cap.is_some_and(|cap| pos >= cap) {
                    return None;
                }
                if tok.as_ref() == target {
                    if depth == 0 {
                        return Some(pos);
                    }
                    seen_anywhere = true;
                }
                match tok.as_ref() {
                    TexToken::BeginGroup => depth += 1,
                    TexToken::EndGroup => {
                        if depth == 0 {
                            dipped_below_zero = true;
                        } else {
                            depth -= 1;
                        }
                    }
                    _ => {}
                }
            }
        } else if brace_free {
            let mut lps_owned = None;
            let lps = match compiled {
                Some(c) => c.lps(delimiter),
                None => lps_owned.get_or_insert_with(|| kmp_prefix_table(delimiter)),
            };
            let mut depth = 0usize;
            let mut matched = 0usize;
            let mut matched_any = 0usize;
            for (pos, tok) in self.upcoming_tokens().enumerate() {
                if scan_start_cap.is_some_and(|cap| pos.saturating_sub(matched) >= cap) {
                    return None;
                }
                let t = tok.as_ref();
                while matched_any > 0 && *t != delimiter[matched_any] {
                    matched_any = lps[matched_any - 1];
                }
                if *t == delimiter[matched_any] {
                    matched_any += 1;
                    if matched_any == delimiter.len() {
                        seen_anywhere = true;
                        matched_any = lps[matched_any - 1];
                    }
                }
                if depth > 0 || matches!(t, TexToken::BeginGroup | TexToken::EndGroup) {
                    matched = 0;
                    match t {
                        TexToken::BeginGroup => depth += 1,
                        TexToken::EndGroup => {
                            if depth == 0 {
                                dipped_below_zero = true;
                            } else {
                                depth -= 1;
                            }
                        }
                        _ => {}
                    }
                    continue;
                }
                while matched > 0 && *t != delimiter[matched] {
                    matched = lps[matched - 1];
                }
                if scan_start_cap.is_some_and(|cap| pos.saturating_sub(matched) >= cap) {
                    return None;
                }
                if *t == delimiter[matched] {
                    matched += 1;
                    if matched == delimiter.len() {
                        return Some(pos + 1 - delimiter.len());
                    }
                }
            }
        } else {
            let mut lps_owned = None;
            let lps = match compiled {
                Some(c) => c.lps(delimiter),
                None => lps_owned.get_or_insert_with(|| kmp_prefix_table(delimiter)),
            };
            let (net_braces, min_brace) = match compiled {
                Some(c) => (c.net_braces, c.min_brace),
                None => {
                    let mut net = 0i64;
                    let mut min_b = 0i64;
                    for tok in delimiter {
                        match tok {
                            TexToken::BeginGroup => net += 1,
                            TexToken::EndGroup => {
                                net -= 1;
                                if net < min_b {
                                    min_b = net;
                                }
                            }
                            _ => {}
                        }
                    }
                    (net, min_b)
                }
            };
            let mut depth_ring = if min_brace < 0 {
                vec![0usize; delimiter.len()]
            } else {
                Vec::new()
            };
            let mut depth = 0usize;
            let mut matched = 0usize;
            for (pos, tok) in self.upcoming_tokens().enumerate() {
                if scan_start_cap.is_some_and(|cap| pos.saturating_sub(matched) >= cap) {
                    return None;
                }
                let t = tok.as_ref();
                if min_brace < 0 {
                    depth_ring[pos % delimiter.len()] = depth;
                }
                match t {
                    TexToken::BeginGroup => depth += 1,
                    TexToken::EndGroup => {
                        if depth == 0 {
                            dipped_below_zero = true;
                        } else {
                            depth -= 1;
                        }
                    }
                    _ => {}
                }
                while matched > 0 && *t != delimiter[matched] {
                    matched = lps[matched - 1];
                }
                if scan_start_cap.is_some_and(|cap| pos.saturating_sub(matched) >= cap) {
                    return None;
                }
                if *t == delimiter[matched] {
                    matched += 1;
                    if matched == delimiter.len() {
                        let start = pos + 1 - delimiter.len();
                        let at_depth_zero = if min_brace >= 0 {
                            (depth as i64) == net_braces
                        } else {
                            depth_ring[start % delimiter.len()] == 0
                        };
                        if at_depth_zero {
                            return Some(start);
                        }
                        seen_anywhere = true;
                        matched = lps[matched - 1];
                    }
                }
            }
        }

        if scan_start_cap.is_none() {
            if let Some(k) = key.filter(|_| !seen_anywhere || !dipped_below_zero) {
                Self::insert_delim_miss(
                    &mut self.delim_eof_misses,
                    &mut self.delim_eof_order,
                    k,
                    DelimMiss {
                        at_letter: self.at_letter,
                        collector_serial,
                        max_serial: total_max_serial,
                        valid_for_rem_braces: seen_anywhere.then_some(total_rem_braces),
                    },
                );
            }
            if total_active_tokens >= DELIM_INDEX_MIN_LEN {
                let filter_ok = self.delim_filter.as_ref().is_some_and(|f| {
                    if f.collector_serial != collector_serial || f.at_letter != self.at_letter {
                        return false;
                    }
                    if !f.depth_zero_only {
                        return true;
                    }
                    let split = active_frames.partition_point(|fr| fr.serial <= f.max_serial);
                    let (_, cached_rem_braces) = frame_range_totals(&active_frames[..split]);
                    cached_rem_braces == f.build_rem_braces
                });
                if !filter_ok {
                    self.delim_miss_scans = self.delim_miss_scans.saturating_add(1);
                    if self.delim_miss_scans >= DELIM_INDEX_BUILD_MISSES {
                        self.delim_filter = Some(StackDelimFilter::build(
                            &self.frames[reach..],
                            collector_serial,
                            self.at_letter,
                        ));
                        self.delim_miss_scans = 0;
                        self.delim_block_fp_scans = [0; 4];
                    }
                } else if brace_free {
                    let rebuilt_filter = if let Some(filter) = &mut self.delim_filter {
                        filter.false_positive_scans = filter.false_positive_scans.saturating_add(1);
                        filter.false_positive_scans >= DELIM_INDEX_REBUILD_FP_SCANS
                            && (total_active_tokens <= filter.build_total_tokens / 2
                                || total_active_tokens
                                    >= filter.build_total_tokens.saturating_mul(2))
                    } else {
                        false
                    };
                    if rebuilt_filter {
                        self.delim_filter = Some(StackDelimFilter::build(
                            &self.frames[reach..],
                            collector_serial,
                            self.at_letter,
                        ));
                        self.delim_miss_scans = 0;
                        self.delim_block_fp_scans = [0; 4];
                    } else if filter_applicable {
                        if let Some(band) = next_block_band {
                            let threshold = if fell_back_from_block {
                                1
                            } else {
                                DELIM_BLOCK_BUILD_FP_SCANS
                            };
                            self.delim_block_fp_scans[band] =
                                self.delim_block_fp_scans[band].saturating_add(1);
                            if self.delim_block_fp_scans[band] >= threshold {
                                self.delim_blocks[band] = StackBlockIndex::build(
                                    &self.frames[reach..],
                                    collector_serial,
                                    self.at_letter,
                                    band,
                                );
                                self.delim_block_fp_scans[band] = 0;
                            }
                        } else if fell_back_from_block {
                            let need_rebuild = self.delim_blocks[0]
                                .as_ref()
                                .is_some_and(|b| total_active_tokens <= b.build_total_raw / 2);
                            if need_rebuild {
                                self.delim_blocks[0] = StackBlockIndex::build(
                                    &self.frames[reach..],
                                    collector_serial,
                                    self.at_letter,
                                    0,
                                );
                                self.delim_block_fp_scans[0] = 0;
                            }
                        }
                    }
                }
            }
        }
        None
    }

    /// Whether the currently open `{ ... }` (`end_char == None`) or
    /// `[ ... ]` (`end_char == Some(c)`) starting at `depth` closes before EOF
    /// or a collecting frame boundary.
    pub(crate) fn has_closing_delimiter(&mut self, end_char: Option<char>, depth: usize) -> bool {
        self.has_closing_delimiter_after(0, end_char, depth)
    }

    /// Same as [`InputStack::has_closing_delimiter`], starting `skip` tokens
    /// ahead (used when checking complete trailing arguments before draining).
    pub(crate) fn has_closing_delimiter_after(
        &mut self,
        skip: usize,
        end_char: Option<char>,
        mut depth: usize,
    ) -> bool {
        if let Some(c) = end_char {
            if skip == 0 && depth == 0 {
                return self
                    .find_delimited_match_compiled(&[TexToken::Char(c)], None)
                    .is_some();
            }
            if depth > 0 && !self.has_closing_delimiter_after(skip, None, depth) {
                return false;
            }
            let target = TexToken::Char(c);
            let key = DelimKey::Char(c);
            let (reach, collector_serial) = self.active_reach();
            let active_frames = &self.frames[reach..];
            let total_max_serial = active_frames.last().map_or(0, |f| f.serial);
            let (total_active_tokens, _) = frame_range_totals(active_frames);
            if let Some(miss) = self.delim_eof_misses.get(&key).filter(|m| {
                m.at_letter == self.at_letter
                    && m.collector_serial == collector_serial
                    && m.valid_for_rem_braces.is_none()
            }) {
                if active_frames
                    .last()
                    .is_none_or(|f| f.serial <= miss.max_serial)
                {
                    return false;
                }
            }
            if skip == 0 {
                if let Some(filter) = self.delim_filter.as_ref().filter(|f| {
                    f.at_letter == self.at_letter && f.collector_serial == collector_serial
                }) {
                    let split = active_frames.partition_point(|f| f.serial <= filter.max_serial);
                    let (rem_indexed_tokens, _) = frame_range_totals(&active_frames[..split]);
                    let (fresh_tokens, _) = frame_range_totals(&active_frames[split..]);
                    if fresh_tokens == 0
                        && !filter.depth_zero_only
                        && !filter.may_contain(
                            std::slice::from_ref(&target),
                            rem_indexed_tokens,
                            true,
                        )
                    {
                        return false;
                    }
                }
            }
            let mut seen_any = false;
            for token in self.upcoming_tokens().skip(skip) {
                match token.as_ref() {
                    TexToken::Char(ch) if *ch == c => {
                        if depth == 0 {
                            return true;
                        }
                        seen_any = true;
                    }
                    TexToken::BeginGroup => depth += 1,
                    TexToken::EndGroup => depth = depth.saturating_sub(1),
                    _ => {}
                }
            }
            if skip == 0 {
                if !seen_any {
                    self.record_delim_miss(
                        key,
                        DelimMiss {
                            at_letter: self.at_letter,
                            collector_serial,
                            max_serial: total_max_serial,
                            valid_for_rem_braces: None,
                        },
                    );
                } else if total_active_tokens >= DELIM_INDEX_MIN_LEN
                    && !self.delim_filter.as_ref().is_some_and(|f| {
                        f.collector_serial == collector_serial && f.at_letter == self.at_letter
                    })
                {
                    self.delim_miss_scans = self.delim_miss_scans.saturating_add(1);
                    if self.delim_miss_scans >= DELIM_INDEX_BUILD_MISSES {
                        self.delim_filter = Some(StackDelimFilter::build(
                            &self.frames[reach..],
                            collector_serial,
                            self.at_letter,
                        ));
                        self.delim_miss_scans = 0;
                        self.delim_block_fp_scans = [0; 4];
                    }
                }
            }
            return false;
        }

        if depth == 0 {
            for token in self.upcoming_tokens().skip(skip) {
                match token.as_ref() {
                    TexToken::EndGroup if depth == 1 => return true,
                    TexToken::BeginGroup => depth += 1,
                    TexToken::EndGroup => depth = depth.saturating_sub(1),
                    _ => {}
                }
            }
            return false;
        }

        let (reach, _) = self.active_reach();
        let active = &self.frames[reach..];
        let (total_tokens, _) = frame_range_totals(active);
        if skip >= total_tokens {
            return false;
        }
        let reach_base = active[0].cum_tokens_below;
        let rem_target = total_tokens - skip;
        let rel_idx = active
            .partition_point(|f| (f.cum_tokens_below - reach_base) + f.tokens.len() < rem_target);
        let start_idx = reach + rel_idx;
        let first_rem_len = rem_target - (self.frames[start_idx].cum_tokens_below - reach_base);

        let mut idx = start_idx;
        loop {
            let frame = &self.frames[idx];
            let len = frame.tokens.len();
            let rem_len = if idx == start_idx { first_rem_len } else { len };
            let is_full = rem_len == len;
            let next_idx = if is_full && !frame.started {
                let base = frame.brace_run_base.max(reach);
                let top_balance = frame.cum_braces_below + frame.net_braces;
                let min_all = top_balance - frame.brace_run_peak;
                if (depth as i64) + min_all <= 0 {
                    return true;
                }
                let base_below = self.frames[base].cum_braces_below;
                depth = (depth as i64 + (top_balance - base_below)) as usize;
                base
            } else if let Some(bi) = &frame.brace_index {
                if bi.closes(rem_len, depth) {
                    return true;
                }
                depth = (depth as i64 + bi.net_balance(rem_len)) as usize;
                idx
            } else {
                for tok in frame.tokens[..rem_len].iter().rev() {
                    match tok {
                        TexToken::EndGroup if depth == 1 => return true,
                        TexToken::BeginGroup => depth += 1,
                        TexToken::EndGroup => depth = depth.saturating_sub(1),
                        _ => {}
                    }
                }
                if len >= BRACE_INDEX_MIN_LEN {
                    self.frames[idx].brace_index =
                        Some(BraceIndex::build(&self.frames[idx].tokens));
                }
                idx
            };
            if next_idx == reach {
                break;
            }
            idx = next_idx - 1;
        }
        false
    }

    /// Drain tokens through and including the matching closing delimiter into
    /// `out` without executing them or allocating rollback logs at top level.
    pub(crate) fn drain_to_closer(
        &mut self,
        end_char: Option<char>,
        mut depth: usize,
        out: &mut Vec<TexToken>,
    ) {
        let prev = self.suppress_log;
        self.suppress_log = !self.pending();
        for token in self.by_ref() {
            let is_closer = match &token {
                TexToken::EndGroup if depth == 1 && end_char.is_none() => true,
                TexToken::Char(c) if Some(*c) == end_char && depth == 0 => true,
                _ => false,
            };
            match &token {
                TexToken::BeginGroup => depth += 1,
                TexToken::EndGroup => depth = depth.saturating_sub(1),
                _ => {}
            }
            out.push(token);
            if is_closer {
                break;
            }
        }
        self.suppress_log = prev;
    }

    /// Drain `count` tokens directly into `out` without executing them or
    /// allocating rollback logs at top level.
    pub(crate) fn drain_raw_tokens(&mut self, count: usize, out: &mut Vec<TexToken>) {
        let prev = self.suppress_log;
        self.suppress_log = !self.pending();
        for _ in 0..count {
            let Some(token) = self.next() else {
                break;
            };
            out.push(token);
        }
        self.suppress_log = prev;
    }

    /// Prepare the next token; `false` at the end of the input or of a
    /// collecting frame.
    fn prepare_top(&mut self) -> bool {
        self.drop_exhausted();
        if self.at_letter {
            self.merge_at_letters();
        }
        let more = self.frames.last().is_some_and(|f| !f.is_exhausted());
        if !more && self.frames.len() <= self.base {
            self.hit_end = true;
        }
        more
    }
}

impl Iterator for InputStack {
    type Item = TexToken;

    fn next(&mut self) -> Option<TexToken> {
        if !self.prepare_top() {
            return None;
        }
        let index = self.frames.len() - 1;
        let frame = &mut self.frames[index];
        let token = frame.tokens.pop()?;
        let split_at = !self.at_letter
            && !frame.place.raw
            && would_split_at_letter(&token, frame.tokens.last());
        match &token {
            TexToken::BeginGroup => frame.net_braces -= 1,
            TexToken::EndGroup => frame.net_braces += 1,
            _ => {}
        }
        let mut place = frame.place.clone();
        place.sep = !std::mem::replace(&mut frame.started, true);
        let (owner, serial) = (frame.owner, frame.serial);
        if frame.is_exhausted() && frame.collect.is_none() && frame.live && index >= self.base {
            self.live -= 1;
        }
        if let Some(src) = &place.src {
            src.pending.set(src.pending.get() - 1);
        }
        self.frames[owner].reads += 1;
        self.last_frame = index;
        // The lowest frame read from since each earlier token
        self.clock += 1;
        while self.lows.last().is_some_and(|&(_, low)| low >= serial) {
            self.lows.pop();
        }
        self.lows.push((self.clock, serial));
        // A token that was pending when a `\csname` started is part of what
        // its name is read from
        if let Some(name) = self.names.last_mut() {
            if serial < name.serial {
                let joined = std::mem::take(&mut name.place);
                name.place = joined.join(&place);
            }
        }
        if let Some(recorded) = &mut self.recorded {
            recorded.push(place.clone());
        }
        if let Some(kept) = &mut self.kept {
            kept.push(token.clone());
        }
        // A token other than a control sequence read first after the
        // checkpoint starts no expansion: it is not needed to undo one
        let first = self.log.is_empty() && self.live == 0;
        if !self.suppress_log
            && index < self.base
            && (!first || matches!(token, TexToken::ControlSeq(_)))
        {
            self.log.push((token.clone(), place.clone()));
        }
        if self.refusing {
            self.refused_remaining = self.refused_remaining.saturating_sub(1);
        }
        self.place = place;
        if split_at {
            self.retain_delim_caches(false);
        }
        Some(token)
    }
}

impl TokenSource for InputStack {
    fn peek_token(&mut self) -> Option<&TexToken> {
        if !self.prepare_top() {
            return None;
        }
        self.frames.last()?.tokens.last()
    }

    /// In a definition, the token read last starts a frame.
    fn boundary(&self) -> bool {
        self.marking && self.place.sep
    }
}
