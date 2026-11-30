//! Utility functions for token stream parsing

use super::input::BOUNDARY;
use super::token::{TexToken, TokenList};

/// Maximum number of tokens to read in a single argument.
/// This prevents runaway parsing when input contains unclosed braces.
pub(crate) const MAX_ARG_TOKENS: usize = 10000;

/// Outcome of reading tokens up to a delimiter or safety bound.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ReadLimit {
    Closed,
    Eof,
    LimitExceeded { depth: usize },
}

/// A token stream with one token of lookahead.
///
/// Implemented by `Peekable` iterators and by the expansion engine's input
/// stack, so the argument and definition readers work on either.
pub(crate) trait TokenSource: Iterator<Item = TexToken> {
    /// Look at the next token without consuming it.
    fn peek_token(&mut self) -> Option<&TexToken>;

    /// Whether the token read last was not written right after the one
    /// before it (the expansion engine's input stack, while it reads a
    /// definition). A body read from such a source keeps that boundary
    /// between a control sequence and an `@` (see [`read_until_in`]).
    fn boundary(&self) -> bool {
        false
    }
}

impl<I: Iterator<Item = TexToken>> TokenSource for std::iter::Peekable<I> {
    fn peek_token(&mut self) -> Option<&TexToken> {
        self.peek()
    }
}

/// Skip space and comment tokens
pub fn skip_spaces<I>(iter: &mut std::iter::Peekable<I>)
where
    I: Iterator<Item = TexToken>,
{
    skip_spaces_in(iter)
}

/// Skip space and comment tokens in any [`TokenSource`].
pub(crate) fn skip_spaces_in<S: TokenSource>(iter: &mut S) {
    while matches!(
        iter.peek_token(),
        Some(TexToken::Space) | Some(TexToken::Comment(_))
    ) {
        iter.next();
    }
}

/// Read a control sequence name from the iterator
#[allow(clippy::result_unit_err)]
pub fn read_control_seq_name<I>(iter: &mut std::iter::Peekable<I>) -> Result<String, ()>
where
    I: Iterator<Item = TexToken>,
{
    read_control_seq_name_in(iter)
}

/// Read a control sequence name from any [`TokenSource`].
pub(crate) fn read_control_seq_name_in<S: TokenSource>(iter: &mut S) -> Result<String, ()> {
    skip_spaces_in(iter);
    match iter.next() {
        Some(TexToken::ControlSeq(name)) => Ok(name),
        _ => Err(()),
    }
}

/// Read a number from the iterator
#[allow(clippy::result_unit_err)]
pub fn read_number<I>(iter: &mut std::iter::Peekable<I>) -> Result<u8, ()>
where
    I: Iterator<Item = TexToken>,
{
    read_number_in(iter)
}

/// Read a number from any [`TokenSource`].
pub(crate) fn read_number_in<S: TokenSource>(iter: &mut S) -> Result<u8, ()> {
    skip_spaces_in(iter);
    let mut num_str = String::new();
    while let Some(TexToken::Char(c)) = iter.peek_token() {
        if c.is_ascii_digit() {
            num_str.push(*c);
            iter.next();
        } else {
            break;
        }
    }
    num_str.parse().map_err(|_| ())
}

/// Skip tokens until a specific character is encountered
pub fn skip_until_char<I>(iter: &mut I, end_char: char)
where
    I: Iterator<Item = TexToken>,
{
    for token in iter {
        if matches!(token, TexToken::Char(c) if c == end_char) {
            break;
        }
    }
}

/// Read tokens until a specific character is encountered, respecting braces.
///
/// Safety: Limited to `MAX_ARG_TOKENS` to prevent runaway parsing.
pub fn read_until_char<I>(iter: &mut I, end_char: char) -> TokenList
where
    I: Iterator<Item = TexToken>,
{
    TokenList::from_vec(read_until(iter, Some(end_char), MAX_ARG_TOKENS, |_| false))
}

/// Read tokens inside a balanced group { ... }
///
/// Safety: Limited to `MAX_ARG_TOKENS` to prevent runaway parsing
/// when input contains unclosed braces.
pub fn read_balanced_group<I>(iter: &mut I) -> TokenList
where
    I: Iterator<Item = TexToken>,
{
    TokenList::from_vec(read_until(iter, None, MAX_ARG_TOKENS, |_| false))
}

/// [`read_until_char`] for any [`TokenSource`], also reporting whether
/// `end_char`, EOF, or [`MAX_ARG_TOKENS`] stopped the read.
pub(crate) fn read_until_char_checked<S: TokenSource>(
    iter: &mut S,
    end_char: char,
) -> (TokenList, ReadLimit) {
    let (tokens, status) = read_until_in(iter, Some(end_char), MAX_ARG_TOKENS);
    (TokenList::from_vec(tokens), status)
}

/// [`read_balanced_group`] for any [`TokenSource`], also reporting whether
/// `}`, EOF, or [`MAX_ARG_TOKENS`] stopped the read.
pub(crate) fn read_balanced_group_checked<S: TokenSource>(iter: &mut S) -> (TokenList, ReadLimit) {
    let (tokens, status) = read_until_in(iter, None, MAX_ARG_TOKENS);
    (TokenList::from_vec(tokens), status)
}

/// Read tokens up to `end_char` at brace depth 0, or with `None` up to the
/// brace that closes the group already open, neither included; at most
/// `limit` content tokens before the closing delimiter. A [`BOUNDARY`] is put
/// between a control sequence and an `@` that `boundary` separates.
fn read_until<I>(
    iter: &mut I,
    end_char: Option<char>,
    limit: usize,
    boundary: impl Fn(&I) -> bool,
) -> Vec<TexToken>
where
    I: Iterator<Item = TexToken>,
{
    let mut result = Vec::new();
    let mut depth = usize::from(end_char.is_none());
    let mut count = 0;

    while let Some(token) = iter.next() {
        let is_closer = match &token {
            TexToken::EndGroup if depth == 1 && end_char.is_none() => true,
            TexToken::Char(c) if Some(*c) == end_char && depth == 0 => true,
            _ => false,
        };
        if is_closer {
            return result;
        }
        if count >= limit {
            break;
        }
        count += 1;
        if token == TexToken::Char('@')
            && matches!(result.last(), Some(TexToken::ControlSeq(_)))
            && boundary(iter)
        {
            result.push(BOUNDARY);
        }
        match &token {
            TexToken::BeginGroup => depth += 1,
            TexToken::EndGroup => depth = depth.saturating_sub(1),
            _ => {}
        }
        result.push(token);
    }

    result
}

/// Read tokens like [`read_until`], using lookahead from a [`TokenSource`] so
/// stopping at `limit` leaves the `(limit + 1)`-th token unread and reports
/// whether the closing delimiter was reached.
fn read_until_in<S: TokenSource>(
    iter: &mut S,
    end_char: Option<char>,
    limit: usize,
) -> (Vec<TexToken>, ReadLimit) {
    let mut result = Vec::new();
    let mut depth = usize::from(end_char.is_none());
    let mut count = 0;

    while let Some(next) = iter.peek_token() {
        let is_closer = match next {
            TexToken::EndGroup if depth == 1 && end_char.is_none() => true,
            TexToken::Char(c) if Some(*c) == end_char && depth == 0 => true,
            _ => false,
        };
        if is_closer {
            iter.next();
            return (result, ReadLimit::Closed);
        }
        if count >= limit {
            return (result, ReadLimit::LimitExceeded { depth });
        }
        // SAFETY: peek_token() returned Some above
        let token = iter.next().expect("peek succeeded");
        count += 1;
        if token == TexToken::Char('@')
            && matches!(result.last(), Some(TexToken::ControlSeq(_)))
            && iter.boundary()
        {
            result.push(BOUNDARY);
        }
        match &token {
            TexToken::BeginGroup => depth += 1,
            TexToken::EndGroup => depth = depth.saturating_sub(1),
            _ => {}
        }
        result.push(token);
    }

    (result, ReadLimit::Eof)
}

/// Read a single macro argument (braced group or single token)
pub fn read_argument<I>(iter: &mut std::iter::Peekable<I>) -> TokenList
where
    I: Iterator<Item = TexToken>,
{
    read_argument_in(iter)
}

/// Read a single macro argument from any [`TokenSource`].
pub(crate) fn read_argument_in<S: TokenSource>(iter: &mut S) -> TokenList {
    skip_spaces_in(iter);

    match iter.peek_token() {
        Some(TexToken::BeginGroup) => {
            iter.next();
            read_balanced_group_checked(iter).0
        }
        Some(_) => {
            // SAFETY: peek() returned Some, so next() is guaranteed to return Some
            let token = iter.next().expect("peek succeeded");
            TokenList::from_vec(vec![token])
        }
        None => TokenList::new(),
    }
}
