use alloc::format;
use alloc::string::String;
use dotrs::System::Environment;

use crate::error::{CliError, CliErrorKind, CliResult};

/// CLI の起動モード種別です。
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum LaunchMode {
    /// 対話 REPL モードです。
    Interactive,
    /// 指定パスのスクリプトファイルを順次実行します。
    Script(String),
    /// 引数文字列に含まれるコマンド列を順次実行します。
    OneLiner(String),
    /// 使い方ヘルプを表示して終了します。
    Help,
    /// バージョン情報を表示して終了します。
    Version,
}

/// 解析済みの CLI 起動引数です。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CliLaunchArgs {
    /// 実行モードです。
    pub mode: LaunchMode,
    /// ヘッドレス（`in none` / `out memory`）初期化フラグです。
    pub headless: bool,
}

impl Default for CliLaunchArgs {
    fn default() -> Self {
        Self::new()
    }
}

impl CliLaunchArgs {
    /// 既定値（対話モード・非ヘッドレス）で起動引数を構築します。
    pub const fn new() -> Self {
        Self {
            mode: LaunchMode::Interactive,
            headless: false,
        }
    }
}

fn set_mode(current: &mut Option<LaunchMode>, next: LaunchMode) -> CliResult<()> {
    if current.is_some() {
        return Err(CliError::new(
            CliErrorKind::InvalidArgs,
            "実行モード指定（--script / -c / --help / --version）は同時に複数指定できません",
        ));
    }
    *current = Some(next);
    Ok(())
}

/// 実行ファイル名を除いた引数スライスを解析します。
pub fn parse_launch_args(args: &[String]) -> CliResult<CliLaunchArgs> {
    let mut mode: Option<LaunchMode> = None;
    let mut headless = false;
    let mut idx = 0usize;

    while let Some(arg) = args.get(idx) {
        match arg.as_str() {
            "--help" | "-h" => {
                set_mode(&mut mode, LaunchMode::Help)?;
                idx = idx.saturating_add(1);
            }
            "--version" | "-V" => {
                set_mode(&mut mode, LaunchMode::Version)?;
                idx = idx.saturating_add(1);
            }
            "--headless" => {
                headless = true;
                idx = idx.saturating_add(1);
            }
            "--script" => {
                let next_idx = idx.saturating_add(1);
                let Some(path) = args.get(next_idx) else {
                    return Err(CliError::new(
                        CliErrorKind::InvalidArgs,
                        "--script にはスクリプトファイルのパスが必要です",
                    ));
                };
                if path.is_empty() {
                    return Err(CliError::new(
                        CliErrorKind::InvalidArgs,
                        "--script に空のパスは指定できません",
                    ));
                }
                set_mode(&mut mode, LaunchMode::Script(path.clone()))?;
                idx = next_idx.saturating_add(1);
            }
            "-c" => {
                let next_idx = idx.saturating_add(1);
                let Some(cmd_text) = args.get(next_idx) else {
                    return Err(CliError::new(
                        CliErrorKind::InvalidArgs,
                        "-c には実行するコマンド文字列が必要です",
                    ));
                };
                if cmd_text.trim().is_empty() {
                    return Err(CliError::new(
                        CliErrorKind::InvalidArgs,
                        "-c に空のコマンド文字列は指定できません",
                    ));
                }
                set_mode(&mut mode, LaunchMode::OneLiner(cmd_text.clone()))?;
                idx = next_idx.saturating_add(1);
            }
            other => {
                return Err(CliError::new(
                    CliErrorKind::InvalidArgs,
                    format!("未知の起動オプションです: {other}"),
                ));
            }
        }
    }

    Ok(CliLaunchArgs {
        mode: mode.unwrap_or(LaunchMode::Interactive),
        headless,
    })
}

/// プロセスの環境引数（`Environment::args()`）から起動引数を解析します。
pub fn parse_launch_args_from_env() -> CliResult<CliLaunchArgs> {
    let raw = Environment::args();
    let tail = raw.get(1..).unwrap_or(&[]);
    parse_launch_args(tail)
}
