use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::error::{CliError, CliErrorKind, CliResult};

/// トリム後に空行、または先頭が `;` / `#` のコメント行かどうかを判定します。
pub fn is_comment_or_blank(line: &str) -> bool {
    let trimmed = line.trim();
    trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with(';')
}

/// クォート外の `;` でコマンド列を分割し、前後空白を除いた非空コマンド列を返します。
pub fn split_semicolon_commands(src: &str) -> CliResult<Vec<String>> {
    let mut commands = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut chars = src.chars().peekable();

    while let Some(ch) = chars.next() {
        match quote {
            Some('"') => {
                current.push(ch);
                if ch == '\\' {
                    if let Some(&next) = chars.peek()
                        && (next == '"' || next == '\\')
                    {
                        if let Some(escaped) = chars.next() {
                            current.push(escaped);
                        }
                    }
                } else if ch == '"' {
                    quote = None;
                }
            }
            Some('\'') => {
                current.push(ch);
                if ch == '\'' {
                    quote = None;
                }
            }
            Some(other) => {
                current.push(ch);
                if ch == other {
                    quote = None;
                }
            }
            None => match ch {
                '"' | '\'' => {
                    quote = Some(ch);
                    current.push(ch);
                }
                ';' => {
                    let trimmed = current.trim();
                    if !trimmed.is_empty() {
                        commands.push(String::from(trimmed));
                    }
                    current.clear();
                }
                _ => current.push(ch),
            },
        }
    }

    if let Some(q) = quote {
        return Err(CliError::new(
            CliErrorKind::CommandSyntax,
            format!("閉じクォート（{q}）が見つかりません"),
        ));
    }

    let trimmed = current.trim();
    if !trimmed.is_empty() {
        commands.push(String::from(trimmed));
    }
    Ok(commands)
}

/// 1 行のコマンド文字列をクォート／エスケープ対応でトークン列へ分割します。
/// Windows パスのバックスラッシュを保持するため、`"` 内でも `\"` と `\\` のみを展開します。
pub fn tokenize_line(line: &str) -> CliResult<Vec<String>> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut in_token = false;
    let mut quote: Option<char> = None;
    let mut chars = line.chars().peekable();

    while let Some(ch) = chars.next() {
        match quote {
            Some('"') => match ch {
                '\\' => {
                    if let Some(&next) = chars.peek() {
                        if next == '"' || next == '\\' {
                            if let Some(escaped) = chars.next() {
                                current.push(escaped);
                            }
                        } else {
                            current.push('\\');
                        }
                    } else {
                        current.push('\\');
                    }
                }
                '"' => {
                    quote = None;
                }
                _ => current.push(ch),
            },
            Some('\'') => {
                if ch == '\'' {
                    quote = None;
                } else {
                    current.push(ch);
                }
            }
            Some(other) => {
                if ch == other {
                    quote = None;
                } else {
                    current.push(ch);
                }
            }
            None => match ch {
                c if c.is_whitespace() => {
                    if in_token {
                        tokens.push(core::mem::take(&mut current));
                        in_token = false;
                    }
                }
                '"' | '\'' => {
                    quote = Some(ch);
                    in_token = true;
                }
                _ => {
                    current.push(ch);
                    in_token = true;
                }
            },
        }
    }

    if let Some(q) = quote {
        return Err(CliError::new(
            CliErrorKind::CommandSyntax,
            format!("閉じクォート（{q}）が見つかりません"),
        ));
    }

    if in_token {
        tokens.push(current);
    }
    Ok(tokens)
}
