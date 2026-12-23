//! # rstype-core
//!
//! RsType 输入法引擎核心。不依赖 fcitx5、GUI 或网络，可单独测试：
//!
//! ```
//! use std::sync::Arc;
//! use rstype_core::{Engine, Lexicon, Options};
//!
//! let lex = Lexicon::build(vec![
//!     ("你".to_string(), vec![0], 1),
//! ]);
//! let _ = lex;
//! ```
//!
//! 实际使用见 `crates/rstype-cli` 与 `crates/rstype-ffi`。

pub mod autospace;
pub mod calc;
pub mod clipboard;
pub mod datetime;
pub mod devlog;
pub mod emoji;
pub mod engine;
pub mod glyph;
pub mod lexicon;
pub mod options;
pub mod paths;
pub mod punct;
pub mod scheme;
pub mod stats;
pub mod syllable;
pub mod traditional;
pub mod user;

pub use engine::{Action, Candidate, CandidateKind, Engine};
pub use glyph::{GlyphData, GlyphEntry};
pub use lexicon::Lexicon;
pub use options::{FuzzyOptions, Options, SyllableSeparator};
pub use punct::{fullwidth_char, MoveDir, PunctAction, PunctKey, PunctState};
pub use scheme::ShuangpinScheme;
pub use traditional::TradTable;
pub use user::{Phrases, UserModel};

/// 引擎版本号（来自 Cargo.toml）。
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// C ABI 版本号；不兼容变更时递增。
pub const ABI_VERSION: u32 = 8;
