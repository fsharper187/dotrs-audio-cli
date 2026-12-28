use alloc::string::String;
use alloc::vec::Vec;
use dotrs::System::IO::Hashing::XxHash64;
use dotrs_audio::{
    BiquadMode, MixMode, NoiseMode, PitchSweep, PulseDuty, SfxArchetype, SynthWaveform, TrackTarget,
};

use crate::error::{CliError, CliErrorKind, CliResult};

/// シンセ合成の最大許容時間（秒）です。
pub const MAX_SYNTH_DURATION_SECS: f32 = 30.0;

/// レンダリング済みの PCM 波形クリップです。
#[derive(Clone, Debug, PartialEq)]
pub struct RenderedClip {
    /// インターリーブ `f32` サンプル列です。
    pub samples: Vec<f32>,
    /// サンプルレート（Hz）です。
    pub sample_rate: u32,
    /// チャンネル数（`1` または `2`）です。
    pub channels: u16,
    /// フレーム数です。
    pub frames: usize,
    /// 表示用ラベルです。
    pub label: String,
}

impl RenderedClip {
    /// `f32` サンプル列の決定論 `XxHash64` ダイジェスト（生 IEEE 754 ビット基準）を返します。
    pub fn digest_xxhash64(&self) -> u64 {
        let mut bytes = Vec::with_capacity(self.samples.len().saturating_mul(4));
        for &s in &self.samples {
            bytes.extend_from_slice(&s.to_le_bytes());
        }
        XxHash64::hash_to_u64(&bytes)
    }
}

/// ニーモニックプロジェクト全体の出力設定（`CFG:`）です。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SynthConfig {
    /// サンプルレート（`8_000..=192_000` Hz）。
    pub sample_rate: u32,
    /// 出力チャンネル数（`1` または `2`）。
    pub channels: u16,
    /// マスターゲイン（`0.0..=2.0`）。
    pub master: f32,
    /// 2A03 DAC ミックスモードです。
    pub mix_mode: MixMode,
}

impl Default for SynthConfig {
    fn default() -> Self {
        Self::new()
    }
}

impl SynthConfig {
    /// 既定値（48 kHz / 2 ch / 0.85 / `AuthenticNonlinear`）で構築します。
    pub const fn new() -> Self {
        Self {
            sample_rate: 48_000,
            channels: 2,
            master: 0.85,
            mix_mode: MixMode::AuthenticNonlinear,
        }
    }
}

/// `OSC:` オシレータ波形種別です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OscKind {
    Sine,
    Saw,
    Pulse,
    Tri,
    White,
    Pink,
}

impl OscKind {
    /// `dotrs_audio::SynthWaveform` へ変換します。
    pub const fn to_synth_waveform(self) -> SynthWaveform {
        match self {
            Self::Sine => SynthWaveform::Sine,
            Self::Saw => SynthWaveform::Saw,
            Self::Pulse => SynthWaveform::VariablePulse,
            Self::Tri => SynthWaveform::Triangle,
            Self::White => SynthWaveform::WhiteNoise,
            Self::Pink => SynthWaveform::PinkNoise,
        }
    }
}

/// `OSC:` ボイス仕様です。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OscVoiceSpec {
    pub kind: OscKind,
    pub freq_hz: f32,
    pub duration_secs: f32,
    pub duty: f32,
    pub amp: f32,
}

/// `NES:` 2A03 ボイス仕様です。
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum NesVoiceSpec {
    Pulse {
        freq_hz: f32,
        duration_secs: f32,
        duty: PulseDuty,
        sweep: Option<PitchSweep>,
    },
    Tri {
        freq_hz: f32,
        duration_secs: f32,
    },
    Noise {
        period_index: u8,
        duration_secs: f32,
        mode: NoiseMode,
    },
    Dpcm {
        rate_index: u8,
        duration_secs: f32,
        initial_level: u8,
        loop_enabled: bool,
    },
}

/// `SFX:` ワンショット効果音ボイス仕様です。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SfxVoiceSpec {
    pub archetype: SfxArchetype,
    pub seed: u64,
    pub duration_secs: Option<f32>,
    pub pitch_hz: Option<f32>,
}

/// `MML:` トラックボイス仕様です。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MmlVoiceSpec {
    pub target: TrackTarget,
    pub body: String,
}

/// ボイス発音源の仕様です。
#[derive(Clone, Debug, PartialEq)]
pub enum VoiceSourceSpec {
    Osc(OscVoiceSpec),
    Nes(NesVoiceSpec),
    Sfx(SfxVoiceSpec),
    Mml(MmlVoiceSpec),
}

impl VoiceSourceSpec {
    /// 短い種別ラベルを返します。
    pub const fn kind_label(&self) -> &'static str {
        match self {
            Self::Osc(_) => "osc",
            Self::Nes(NesVoiceSpec::Pulse { .. }) => "nes-pulse",
            Self::Nes(NesVoiceSpec::Tri { .. }) => "nes-tri",
            Self::Nes(NesVoiceSpec::Noise { .. }) => "nes-noise",
            Self::Nes(NesVoiceSpec::Dpcm { .. }) => "nes-dpcm",
            Self::Sfx(_) => "sfx",
            Self::Mml(_) => "mml",
        }
    }
}

/// `ENV:` ADSR エンベロープ修飾パラメータです。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VoiceEnvMod {
    pub attack_secs: f32,
    pub decay_secs: f32,
    pub sustain_level: f32,
    pub release_secs: f32,
}

impl Default for VoiceEnvMod {
    fn default() -> Self {
        Self::new()
    }
}

impl VoiceEnvMod {
    /// 既定 ADSR 修飾値を返します。
    pub const fn new() -> Self {
        Self {
            attack_secs: 0.005,
            decay_secs: 0.080,
            sustain_level: 0.70,
            release_secs: 0.120,
        }
    }
}

/// `FLT:` Biquad フィルタ修飾パラメータです。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VoiceFilterMod {
    pub mode: BiquadMode,
    pub cutoff_hz: f32,
    pub q: f32,
}

/// `LFO:` 変調種別です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum VoiceLfoKind {
    Vibrato,
    Tremolo,
    Bend,
}

/// `LFO:` 変調修飾パラメータです。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VoiceLfoMod {
    pub kind: VoiceLfoKind,
    pub rate_hz: f32,
    pub depth: f32,
}

/// `MIX:` 配置指定です。
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum VoicePlacement {
    /// 先頭からの秒位置に配置します。
    AtSecs(f32),
    /// 直前ボイスの終了フレーム直後に連結配置します。
    AfterPrevious,
}

/// `MIX:` ミックス修飾パラメータです。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VoiceMixMod {
    pub placement: VoicePlacement,
    pub vol: f32,
    pub pan: f32,
    pub pitch: f32,
}

impl Default for VoiceMixMod {
    fn default() -> Self {
        Self::new()
    }
}

impl VoiceMixMod {
    /// 既定ミックス設定（先頭 0.0s / vol 1.0 / pan 0.0 / pitch 1.0）を返します。
    pub const fn new() -> Self {
        Self {
            placement: VoicePlacement::AtSecs(0.0),
            vol: 1.0,
            pan: 0.0,
            pitch: 1.0,
        }
    }
}

/// 1 ボイス分の発音源および修飾設定一式です。
#[derive(Clone, Debug, PartialEq)]
pub struct VoiceSpec {
    pub source: VoiceSourceSpec,
    pub env: Option<VoiceEnvMod>,
    pub filter: Option<VoiceFilterMod>,
    pub lfos: Vec<VoiceLfoMod>,
    pub mix: VoiceMixMod,
}

impl VoiceSpec {
    /// 指定発音源から既定修飾なしのボイス仕様を構築します。
    pub const fn new(source: VoiceSourceSpec) -> Self {
        Self {
            source,
            env: None,
            filter: None,
            lfos: Vec::new(),
            mix: VoiceMixMod::new(),
        }
    }
}

/// プロジェクト状態を変更する非制御ニーモニック文です。
#[derive(Clone, Debug, PartialEq)]
pub enum MnemonicStmt {
    Cfg(SynthConfig),
    Voice(VoiceSourceSpec),
    Env(VoiceEnvMod),
    Flt(VoiceFilterMod),
    Lfo(VoiceLfoMod),
    Mix(VoiceMixMod),
}

/// エディットモード専用の制御命令です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ControlCmd {
    End,
    List,
    Undo,
    Clr,
    Help,
    Quit,
}

/// 1 行分のニーモニック解析結果です。
#[derive(Clone, Debug, PartialEq)]
pub enum ParsedLine {
    Empty,
    Stmt(MnemonicStmt),
    Control(ControlCmd),
}

/// `UNDO:` 再構築および `script` 保存用に原文行と AST を保持するエントリです。
#[derive(Clone, Debug, PartialEq)]
pub struct MnemonicEntry {
    pub raw_line: String,
    pub stmt: MnemonicStmt,
}

/// ニーモニック波形エディタのプロジェクト状態です。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SynthProject {
    pub config: SynthConfig,
    pub voices: Vec<VoiceSpec>,
    pub entries: Vec<MnemonicEntry>,
}

impl SynthProject {
    /// 空のプロジェクトを構築します。
    pub const fn new() -> Self {
        Self {
            config: SynthConfig::new(),
            voices: Vec::new(),
            entries: Vec::new(),
        }
    }

    /// プロジェクトが空（ボイスおよび設定行なし）かを返します。
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    fn apply_stmt_internal(&mut self, stmt: &MnemonicStmt) -> CliResult<()> {
        match stmt {
            MnemonicStmt::Cfg(cfg) => {
                self.config = *cfg;
                Ok(())
            }
            MnemonicStmt::Voice(src) => {
                self.voices.push(VoiceSpec::new(src.clone()));
                Ok(())
            }
            MnemonicStmt::Env(env) => {
                let Some(last) = self.voices.last_mut() else {
                    return Err(CliError::new(
                        CliErrorKind::MnemonicSyntax,
                        "ENV: の前に先行するボイス命令（OSC:/NES:/SFX:/MML:）が必要です",
                    ));
                };
                last.env = Some(*env);
                Ok(())
            }
            MnemonicStmt::Flt(flt) => {
                let Some(last) = self.voices.last_mut() else {
                    return Err(CliError::new(
                        CliErrorKind::MnemonicSyntax,
                        "FLT: の前に先行するボイス命令（OSC:/NES:/SFX:/MML:）が必要です",
                    ));
                };
                last.filter = Some(*flt);
                Ok(())
            }
            MnemonicStmt::Lfo(lfo) => {
                let Some(last) = self.voices.last_mut() else {
                    return Err(CliError::new(
                        CliErrorKind::MnemonicSyntax,
                        "LFO: の前に先行するボイス命令（OSC:/NES:/SFX:/MML:）が必要です",
                    ));
                };
                last.lfos.push(*lfo);
                Ok(())
            }
            MnemonicStmt::Mix(mix) => {
                let Some(last) = self.voices.last_mut() else {
                    return Err(CliError::new(
                        CliErrorKind::MnemonicSyntax,
                        "MIX: の前に先行するボイス命令（OSC:/NES:/SFX:/MML:）が必要です",
                    ));
                };
                last.mix = *mix;
                Ok(())
            }
        }
    }

    /// 1 ステートメントを適用し、成功時に原文行ごと履歴へ記録します。
    pub fn push_statement(&mut self, raw_line: &str, stmt: MnemonicStmt) -> CliResult<()> {
        self.apply_stmt_internal(&stmt)?;
        self.entries.push(MnemonicEntry {
            raw_line: String::from(raw_line.trim_end()),
            stmt,
        });
        Ok(())
    }

    /// 保持している履歴からプロジェクトを決定論的に再構築します。
    pub fn rebuild_from_entries(&mut self) -> CliResult<()> {
        self.config = SynthConfig::new();
        self.voices.clear();
        let saved: Vec<MnemonicStmt> = self.entries.iter().map(|e| e.stmt.clone()).collect();
        for stmt in &saved {
            self.apply_stmt_internal(stmt)?;
        }
        Ok(())
    }

    /// 直近の有効ステートメントを 1 件取り消し、先頭から再構築します。
    pub fn undo_last(&mut self) -> CliResult<Option<String>> {
        let Some(removed) = self.entries.pop() else {
            return Ok(None);
        };
        self.rebuild_from_entries()?;
        Ok(Some(removed.raw_line))
    }

    /// プロジェクト内容と履歴をすべて消去します。
    pub fn clear(&mut self) {
        self.config = SynthConfig::new();
        self.voices.clear();
        self.entries.clear();
    }

    /// 有効な原文ニーモニック行を LF 改行で連結して返します。
    pub fn script_text(&self) -> String {
        let mut out = String::new();
        for entry in &self.entries {
            out.push_str(&entry.raw_line);
            out.push('\n');
        }
        out
    }
}
