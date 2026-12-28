use alloc::format;
use alloc::string::String;
use core::fmt;
use dotrs::System::IO::IoError;
use dotrs_audio::codec::{CodecError, CodecErrorKind};
use dotrs_audio::{AudioError, AudioErrorKind, MmlParseError, SynthError, SynthErrorKind};

/// CLI 処理で発生するエラー分類です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CliErrorKind {
    Io,
    Audio,
    Codec,
    Synth,
    Mml,
    InvalidArgs,
    CommandSyntax,
    MnemonicSyntax,
    InvalidState,
    DeviceNotFound,
    QuotaExceeded,
    UnsupportedFormat,
    Internal,
}

impl CliErrorKind {
    /// エラー種別に対応する既定の日本語メッセージを返します。
    pub const fn default_message(self) -> &'static str {
        match self {
            Self::Io => "入出力エラーが発生しました",
            Self::Audio => "オーディオ処理エラーが発生しました",
            Self::Codec => "コーデック処理エラーが発生しました",
            Self::Synth => "シンセサイザ処理エラーが発生しました",
            Self::Mml => "MML 構文または処理エラーが発生しました",
            Self::InvalidArgs => "起動引数の指定が不正です",
            Self::CommandSyntax => "コマンド構文が不正です",
            Self::MnemonicSyntax => "ニーモニック構文が不正です",
            Self::InvalidState => "現在の状態では操作を実行できません",
            Self::DeviceNotFound => "指定されたオーディオデバイスが見つかりません",
            Self::QuotaExceeded => "設定されたリソース上限クォータを超過しました",
            Self::UnsupportedFormat => "サポートされていない形式です",
            Self::Internal => "内部エラーが発生しました",
        }
    }
}

impl fmt::Display for CliErrorKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.default_message())
    }
}

/// CLI 全域で共通利用するエラー型です。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CliError {
    kind: CliErrorKind,
    message: String,
    detail_line: Option<u32>,
}

impl CliError {
    /// エラー種別と日本語メッセージからエラー値を構築します。
    pub fn new(kind: CliErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
            detail_line: None,
        }
    }

    /// 種別に対応する既定メッセージでエラー値を構築します。
    pub fn from_kind(kind: CliErrorKind) -> Self {
        Self::new(kind, kind.default_message())
    }

    /// エラー発生行番号（1 始まり）を付与して返します。
    pub fn with_line(mut self, line: u32) -> Self {
        self.detail_line = Some(line);
        self
    }

    /// エラー種別を返します。
    pub const fn kind(&self) -> CliErrorKind {
        self.kind
    }

    /// 詳細メッセージ文字列を返します。
    pub fn message(&self) -> &str {
        &self.message
    }

    /// 付与された行番号がある場合はそれを返します。
    pub const fn detail_line(&self) -> Option<u32> {
        self.detail_line
    }
}

impl fmt::Display for CliError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(line) = self.detail_line {
            write!(f, "行 {line}: {}", self.message)
        } else {
            f.write_str(&self.message)
        }
    }
}

/// CLI 処理の結果型です。
pub type CliResult<T> = Result<T, CliError>;

impl From<IoError> for CliError {
    fn from(err: IoError) -> Self {
        let msg = match err.message() {
            Some(m) => String::from(m),
            None => format!("{err}"),
        };
        Self::new(CliErrorKind::Io, msg)
    }
}

impl From<AudioError> for CliError {
    fn from(err: AudioError) -> Self {
        let kind = match err.kind() {
            AudioErrorKind::DeviceNotFound => CliErrorKind::DeviceNotFound,
            AudioErrorKind::QuotaExceeded | AudioErrorKind::SequencerLimitExceeded => {
                CliErrorKind::QuotaExceeded
            }
            AudioErrorKind::UnsupportedFormat => CliErrorKind::UnsupportedFormat,
            AudioErrorKind::MmlSyntaxError => CliErrorKind::Mml,
            AudioErrorKind::StreamClosed | AudioErrorKind::StreamDisconnected => {
                CliErrorKind::InvalidState
            }
            _ => CliErrorKind::Audio,
        };
        Self::new(kind, err.message())
    }
}

impl From<CodecError> for CliError {
    fn from(err: CodecError) -> Self {
        let kind = match err.kind() {
            CodecErrorKind::QuotaExceeded | CodecErrorKind::ContainerSizeOverflow => {
                CliErrorKind::QuotaExceeded
            }
            CodecErrorKind::UnsupportedContainer | CodecErrorKind::UnsupportedEncoding => {
                CliErrorKind::UnsupportedFormat
            }
            CodecErrorKind::IoError => CliErrorKind::Io,
            CodecErrorKind::AlreadyFinalized | CodecErrorKind::NotFinalized => {
                CliErrorKind::InvalidState
            }
            _ => CliErrorKind::Codec,
        };
        Self::new(kind, err.message())
    }
}

impl From<SynthError> for CliError {
    fn from(err: SynthError) -> Self {
        let kind = match err.kind() {
            SynthErrorKind::DataTooLarge | SynthErrorKind::SequencerLimitExceeded => {
                CliErrorKind::QuotaExceeded
            }
            SynthErrorKind::MmlSyntaxError => CliErrorKind::Mml,
            _ => CliErrorKind::Synth,
        };
        Self::new(kind, err.message())
    }
}

impl From<MmlParseError> for CliError {
    fn from(err: MmlParseError) -> Self {
        let kind = if err.is_limit_exceeded() {
            CliErrorKind::QuotaExceeded
        } else {
            CliErrorKind::Mml
        };
        Self::new(kind, err.kind().default_message()).with_line(err.line())
    }
}
