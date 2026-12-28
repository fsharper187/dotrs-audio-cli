use alloc::string::String;
use dotrs_audio::{DeviceFallbackPolicy, DriveMode, LinuxBackendPolicy, ShareMode};

/// SMF 再生・変換時の音色プロファイル指定です。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum MidiProfileArg {
    /// General MIDI 互換の汎用シンセサイザです。
    #[default]
    Gm,
    /// 8-bit ファミコン風チップチューン音源です。
    Nes,
}

impl MidiProfileArg {
    /// 表示用の識別文字列を返します。
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Gm => "gm",
            Self::Nes => "nes",
        }
    }
}

/// `out file` / `out both` / `rec start` / `convert` で共用するコーデックオプションです。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CodecCliOptions {
    /// サンプル符号化形式または圧縮方式（例: `pcm16`, `f32`, `alac`, `opus`）。
    pub enc: Option<String>,
    /// 目標ビットレート（kbps）。
    pub bitrate_kbps: Option<u32>,
    /// WavPack ハイブリッド `.wvc` 補正ファイル生成フラグです。
    pub wvc: bool,
    /// SMF 入力時の音色プロファイルです。
    pub midi_profile: MidiProfileArg,
    /// エンコード品質ヒント（例: Vorbis `-0.1..=1.0`）。
    pub quality: Option<f32>,
}

/// 入力ルート指定（`in` コマンド）です。
#[derive(Clone, Debug, PartialEq)]
pub enum InputRouteSpec {
    /// 入力なし。
    None,
    /// マイク録音入力（デバイス番号省略時は既定）。
    Mic(Option<usize>),
    /// ループバック録音入力（デバイス番号省略時は既定）。
    Loopback(Option<usize>),
    /// 指定周波数のメモリ正弦波入力（Hz）。
    Memory(f32),
}

/// 出力ルート指定（`out` コマンド）です。
#[derive(Clone, Debug, PartialEq)]
pub enum OutputRouteSpec {
    /// ハードウェアスピーカー出力（デバイス番号省略時は既定）。
    Speaker(Option<usize>),
    /// ファイル書き出し専用出力です。
    File {
        path: String,
        codec: CodecCliOptions,
    },
    /// スピーカー再生とファイル書き出しの同時出力です。
    Both {
        path: String,
        codec: CodecCliOptions,
    },
    /// インメモリキャプチャ出力です。
    Memory,
    /// 破棄出力（Null）です。
    Null,
}

/// バックエンド詳細設定変更（`backend` コマンド）です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BackendMutation {
    /// 駆動方式（イベント駆動／ポーリング）。
    Drive(DriveMode),
    /// Windows 共有／排他モード。
    WinShare(ShareMode),
    /// Linux バックエンド優先順位。
    Linux(LinuxBackendPolicy),
    /// バッファサイズ（フレーム数）。
    Frames(usize),
    /// デバイス不在時のフォールバック方針。
    Fallback(DeviceFallbackPolicy),
}

/// BGM 操作（`bgm` コマンド）です。
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum BgmCommand {
    /// BGM をクリアします。
    Clear,
    /// 指定ファイルから BGM を読み込みます。
    Load {
        path: String,
        loop_enabled: bool,
        midi_profile: MidiProfileArg,
    },
}

/// シンセ対話／MML スクリプト操作（`synth` コマンド）です。
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SynthCommand {
    /// 対話シンセサブシェルへ遷移します。
    Enter,
    /// 指定パスの MML スクリプトを読み込みます。
    LoadScript(String),
}

/// 録音操作（`rec` コマンド）です。
#[derive(Clone, Debug, PartialEq)]
pub enum RecCommand {
    /// 指定パスへの録音を開始します。
    Start {
        path: String,
        codec: CodecCliOptions,
    },
    /// 進行中の録音を停止・確定します。
    Stop,
}

/// 音量調整対象（`vol` コマンド）です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum VolTarget {
    Master,
    Bgm,
    Mic,
    Synth,
}

impl VolTarget {
    /// 表示用の識別文字列を返します。
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Master => "master",
            Self::Bgm => "bgm",
            Self::Mic => "mic",
            Self::Synth => "synth",
        }
    }
}

/// パン調整対象バス（`pan` コマンド）です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BusTarget {
    Bgm,
    Mic,
    Synth,
}

impl BusTarget {
    /// 表示用の識別文字列を返します。
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Bgm => "bgm",
            Self::Mic => "mic",
            Self::Synth => "synth",
        }
    }
}

/// BGM シーク先指定（`seek` コマンド）です。
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SeekTarget {
    /// 秒単位の位置指定です。
    Seconds(f32),
    /// フレーム単位の位置指定です。
    Frame(u64),
}

/// SE 発音対象指定（`fire` コマンド）です。
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum FireTarget {
    /// シンセスロット番号（`1..=8`）。
    Slot(usize),
    /// SE プリセット名です。
    Preset(String),
}

/// 待機条件（`wait` コマンド）です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WaitTarget {
    /// 指定ミリ秒だけ待機します。
    Millis(u64),
    /// BGM 再生終了まで待機します。
    BgmEnd,
}

/// 全 27 種のセッションコマンド AST です。
#[derive(Clone, Debug, PartialEq)]
pub enum SessionCommand {
    Help(Option<String>),
    Devices,
    In(InputRouteSpec),
    Out(OutputRouteSpec),
    Backend(BackendMutation),
    Format {
        sample_rate: u32,
        channels: u16,
    },
    Bgm(BgmCommand),
    Synth(SynthCommand),
    Start,
    Stop,
    Pause,
    Resume,
    Rec(RecCommand),
    Mic(bool),
    Vol {
        target: VolTarget,
        value: f32,
    },
    Pan {
        target: BusTarget,
        value: f32,
    },
    Seek(SeekTarget),
    Tempo(f32),
    Fire {
        target: FireTarget,
        vol: Option<f32>,
        pan: Option<f32>,
        pitch: Option<f32>,
    },
    Wait(WaitTarget),
    Status,
    Meter(Option<usize>),
    Info(String),
    Convert {
        input: String,
        output: String,
        rate: Option<u32>,
        channels: Option<u16>,
        codec: CodecCliOptions,
    },
    Bench(Option<String>),
    Doctor,
    Quit,
}
