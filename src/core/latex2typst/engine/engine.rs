//! Compatibility facade re-exporting core engine and database types.
//!
//! External callers and tests (`tests/expansion_limits.rs`) import
//! [`Engine`], [`MacroDb`], [`MacroDef`], [`ExpansionConfig`],
//! [`ExpansionContext`], and [`ExpansionState`] via `engine::engine::*`.

pub use super::db::{MacroDb, MacroDef};
pub use super::expander::{Engine, ExpansionConfig, ExpansionContext, ExpansionState, MacroError};
