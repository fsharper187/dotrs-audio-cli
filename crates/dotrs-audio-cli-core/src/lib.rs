#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

pub use error::{CliError, CliErrorKind, CliResult};

pub mod engine;
pub mod error;
pub mod shell;
pub mod synth_edit;
pub mod tools;

/// CLI アプリケーション識別名です。
pub const CLI_NAME: &str = "dotrs-audio-cli";

/// CLI パッケージバージョン文字列です。
pub const CLI_VERSION: &str = env!("CARGO_PKG_VERSION");
