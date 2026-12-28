use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use dotrs::System::Threading::Mutex;
use dotrs_audio::{ActiveBackend, OutputTarget, ShareMode};

use crate::engine::recorder::RecordingSpec;
use crate::engine::routing::{
    active_backend_from_code, active_backend_to_code, output_target_from_code,
    output_target_to_code, share_mode_from_code, share_mode_to_code,
};
use crate::shell::command::{BusTarget, FireTarget, MidiProfileArg, SeekTarget};
use crate::synth_edit::ast::RenderedClip;

/// メモリ出力キャプチャの既定上限（64 MiB 相当の f32 サンプル数）。
pub const MAX_MEMORY_CAPTURE_SAMPLES: usize = (64 * 1024 * 1024) / 4;

/// ワーカースレッドへ渡す純粋な BGM ロード仕様（`Send` 安全）です。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BgmSpec {
    /// 音源ファイルパスです。
    pub path: String,
    /// ループ再生を有効にするかどうかです。
    pub loop_enabled: bool,
    /// SMF（`.mid`）再生時の音色プロファイルです。
    pub midi_profile: MidiProfileArg,
}

impl BgmSpec {
    /// 新しい BGM ロード仕様を構築します。
    pub fn new(path: impl Into<String>, loop_enabled: bool, midi_profile: MidiProfileArg) -> Self {
        Self {
            path: path.into(),
            loop_enabled,
            midi_profile,
        }
    }
}

/// 制御スレッドからワーカースレッドへ送るコマンド列です。
#[derive(Clone, Debug, PartialEq)]
pub enum EngineCommand {
    /// BGM を開いて再生対象へ設定します。
    LoadBgm(BgmSpec),
    /// 現在の BGM を破棄して無音にします。
    ClearBgm,
    /// 再生中の BGM をシークします。
    SeekBgm(SeekTarget),
    /// 再生テンポ倍率を変更します。
    SetTempo(f32),
    /// マスター音量を変更します。
    SetMasterVol(f32),
    /// バス音量を変更します。
    SetBusVol(BusTarget, f32),
    /// バスパンを変更します。
    SetBusPan(BusTarget, f32),
    /// バスミュートを変更します。
    SetBusMute(BusTarget, bool),
    /// ライブ `mic on/off` を切り替えます。
    SetMicEnabled(bool),
    /// `SYNTH` 持続トラックを登録・差し替えます。
    SetSynthTrack {
        clip: RenderedClip,
        loop_enabled: bool,
    },
    /// `SYNTH` 持続トラックをクリアします。
    ClearSynthTrack,
    /// `SYNTH` スロット（0 始まり）へ波形を登録します。
    RegisterSlot {
        slot_index: usize,
        clip: RenderedClip,
    },
    /// スロット波形または内蔵 SE プリセットをライブ発音します。
    FireTrigger {
        target: FireTarget,
        vol: f32,
        pan: f32,
        pitch_scale: f32,
    },
    /// 出力を一時停止します。
    Pause,
    /// 出力を再開します。
    Resume,
    /// 稼働中レコーダを開始（または差し替え）します。
    StartRec(RecordingSpec),
    /// 稼働中レコーダを確定・停止します。
    StopRec,
    /// ワーカースレッドを停止させます。
    Stop,
}

/// `Mutex<Vec<EngineCommand>>` による最小ロック保持の制御コマンドキューです。
pub struct EngineControlQueue {
    inner: Mutex<Vec<EngineCommand>>,
}

impl Default for EngineControlQueue {
    fn default() -> Self {
        Self::new()
    }
}

impl EngineControlQueue {
    /// 空のコマンドキューを構築します。
    pub const fn new() -> Self {
        Self {
            inner: Mutex::new(Vec::new()),
        }
    }

    /// コマンドを末尾へ追加します。
    pub fn push(&self, cmd: EngineCommand) {
        let mut guard = self.inner.lock();
        guard.push(cmd);
    }

    /// 蓄積された全コマンドを取り出してキューを空にします。
    pub fn drain(&self) -> Vec<EngineCommand> {
        let mut guard = self.inner.lock();
        core::mem::take(&mut *guard)
    }

    /// キュー内の未処理コマンドを破棄します。
    pub fn clear(&self) {
        let mut guard = self.inner.lock();
        guard.clear();
    }
}

/// `out memory` 時に捕捉した出力波形を上限付きで保持するバッファです。
pub struct MemoryOutputCapture {
    samples: Mutex<Vec<f32>>,
    max_samples: usize,
}

impl Default for MemoryOutputCapture {
    fn default() -> Self {
        Self::new()
    }
}

impl MemoryOutputCapture {
    /// 既定上限（64 MiB 相当）のキャプチャバッファを構築します。
    pub const fn new() -> Self {
        Self {
            samples: Mutex::new(Vec::new()),
            max_samples: MAX_MEMORY_CAPTURE_SAMPLES,
        }
    }

    /// 上限を超えない範囲でサンプルを追記します。
    pub fn append(&self, chunk: &[f32]) {
        if chunk.is_empty() {
            return;
        }
        let mut guard = self.samples.lock();
        let remaining = self.max_samples.saturating_sub(guard.len());
        if remaining == 0 {
            return;
        }
        let take = remaining.min(chunk.len());
        if let Some(slice) = chunk.get(..take) {
            guard.extend_from_slice(slice);
        }
    }

    /// 捕捉済みサンプルをすべて取り出してバッファを空にします。
    pub fn take_all(&self) -> Vec<f32> {
        let mut guard = self.samples.lock();
        core::mem::take(&mut *guard)
    }

    /// 捕捉済みサンプルを破棄します。
    pub fn clear(&self) {
        let mut guard = self.samples.lock();
        guard.clear();
    }

    /// 現在保持しているサンプル数を返します。
    pub fn len(&self) -> usize {
        let guard = self.samples.lock();
        guard.len()
    }

    /// 保持サンプルが空かどうかを返します。
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// エンジン稼働状態の読み取りスナップショットです。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EngineTelemetrySnapshot {
    pub running: bool,
    pub paused: bool,
    pub ready: bool,
    pub output_frames: u64,
    pub underrun_frames: u64,
    pub buffer_fill_permille: u32,
    pub mic_enabled: bool,
    pub capture_fill_permille: u32,
    pub capture_overrun_frames: u64,
    pub active_synth_voices: u32,
    pub bgm_loaded: bool,
    pub bgm_pos_frames: u64,
    pub bgm_total_frames: u64,
    pub bgm_completed_loops: u64,
    pub bgm_finished: bool,
    pub active_backend: ActiveBackend,
    pub active_target: OutputTarget,
    pub effective_share_mode: ShareMode,
    pub active_device_name: Option<String>,
    pub rec_active: bool,
    pub rec_frames: u64,
    pub rec_path: Option<String>,
    pub last_error: Option<String>,
}

/// ワーカースレッドと制御スレッド間で共有する Lock-Free テレメトリです。
pub struct SharedEngineTelemetry {
    running: AtomicBool,
    paused: AtomicBool,
    ready: AtomicBool,
    stop_requested: AtomicBool,
    output_frames: AtomicU64,
    underrun_frames: AtomicU64,
    buffer_fill_permille: AtomicU32,
    mic_enabled: AtomicBool,
    capture_fill_permille: AtomicU32,
    capture_overrun_frames: AtomicU64,
    active_synth_voices: AtomicU32,
    bgm_pos_frames: AtomicU64,
    bgm_total_frames: AtomicU64,
    bgm_completed_loops: AtomicU64,
    bgm_finished: AtomicBool,
    bgm_loaded: AtomicBool,
    active_backend_code: AtomicU32,
    active_target_code: AtomicU32,
    effective_share_code: AtomicU32,
    active_device_name: Mutex<Option<String>>,
    rec_active: AtomicBool,
    rec_frames: AtomicU64,
    rec_ack_seq: AtomicU64,
    rec_path: Mutex<Option<String>>,
    last_rec_error: Mutex<Option<String>>,
    last_error: Mutex<Option<String>>,
}

impl Default for SharedEngineTelemetry {
    fn default() -> Self {
        Self::new()
    }
}

impl SharedEngineTelemetry {
    /// 初期状態の共有テレメトリを構築します。
    pub const fn new() -> Self {
        Self {
            running: AtomicBool::new(false),
            paused: AtomicBool::new(false),
            ready: AtomicBool::new(false),
            stop_requested: AtomicBool::new(false),
            output_frames: AtomicU64::new(0),
            underrun_frames: AtomicU64::new(0),
            buffer_fill_permille: AtomicU32::new(0),
            mic_enabled: AtomicBool::new(false),
            capture_fill_permille: AtomicU32::new(0),
            capture_overrun_frames: AtomicU64::new(0),
            active_synth_voices: AtomicU32::new(0),
            bgm_pos_frames: AtomicU64::new(0),
            bgm_total_frames: AtomicU64::new(0),
            bgm_completed_loops: AtomicU64::new(0),
            bgm_finished: AtomicBool::new(false),
            bgm_loaded: AtomicBool::new(false),
            active_backend_code: AtomicU32::new(0),
            active_target_code: AtomicU32::new(0),
            effective_share_code: AtomicU32::new(0),
            active_device_name: Mutex::new(None),
            rec_active: AtomicBool::new(false),
            rec_frames: AtomicU64::new(0),
            rec_ack_seq: AtomicU64::new(0),
            rec_path: Mutex::new(None),
            last_rec_error: Mutex::new(None),
            last_error: Mutex::new(None),
        }
    }

    /// エンジン起動前に各種カウンタ・フラグを初期化します。
    pub fn reset_for_start(&self) {
        self.running.store(true, Ordering::Release);
        self.paused.store(false, Ordering::Release);
        self.ready.store(false, Ordering::Release);
        self.stop_requested.store(false, Ordering::Release);
        self.output_frames.store(0, Ordering::Release);
        self.underrun_frames.store(0, Ordering::Release);
        self.buffer_fill_permille.store(0, Ordering::Release);
        self.mic_enabled.store(false, Ordering::Release);
        self.capture_fill_permille.store(0, Ordering::Release);
        self.capture_overrun_frames.store(0, Ordering::Release);
        self.active_synth_voices.store(0, Ordering::Release);
        self.bgm_pos_frames.store(0, Ordering::Release);
        self.bgm_total_frames.store(0, Ordering::Release);
        self.bgm_completed_loops.store(0, Ordering::Release);
        self.bgm_finished.store(false, Ordering::Release);
        self.bgm_loaded.store(false, Ordering::Release);
        self.rec_active.store(false, Ordering::Release);
        self.rec_frames.store(0, Ordering::Release);
        self.rec_ack_seq.store(0, Ordering::Release);
        {
            let mut dev = self.active_device_name.lock();
            *dev = None;
        }
        {
            let mut rp = self.rec_path.lock();
            *rp = None;
        }
        {
            let mut rerr = self.last_rec_error.lock();
            *rerr = None;
        }
        {
            let mut err = self.last_error.lock();
            *err = None;
        }
    }

    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::Acquire)
    }

    pub fn set_running(&self, val: bool) {
        self.running.store(val, Ordering::Release);
    }

    pub fn is_paused(&self) -> bool {
        self.paused.load(Ordering::Acquire)
    }

    pub fn set_paused(&self, val: bool) {
        self.paused.store(val, Ordering::Release);
    }

    pub fn is_ready(&self) -> bool {
        self.ready.load(Ordering::Acquire)
    }

    pub fn set_ready(&self, val: bool) {
        self.ready.store(val, Ordering::Release);
    }

    pub fn is_stop_requested(&self) -> bool {
        self.stop_requested.load(Ordering::Acquire)
    }

    pub fn request_stop(&self) {
        self.stop_requested.store(true, Ordering::Release);
    }

    pub fn set_stream_info(
        &self,
        backend: ActiveBackend,
        target: OutputTarget,
        share: ShareMode,
        device_name: Option<String>,
    ) {
        self.active_backend_code
            .store(active_backend_to_code(backend), Ordering::Release);
        self.active_target_code
            .store(output_target_to_code(target), Ordering::Release);
        self.effective_share_code
            .store(share_mode_to_code(share), Ordering::Release);
        let mut dev = self.active_device_name.lock();
        *dev = device_name;
    }

    pub fn update_stream_stats(&self, output_frames: u64, underrun_frames: u64, fill_ratio: f32) {
        self.output_frames.store(output_frames, Ordering::Release);
        self.underrun_frames
            .store(underrun_frames, Ordering::Release);
        let permille = if fill_ratio.is_finite() {
            (fill_ratio.clamp(0.0, 1.0) * 1000.0) as u32
        } else {
            0
        };
        self.buffer_fill_permille.store(permille, Ordering::Release);
    }

    pub fn update_capture_stats(&self, mic_enabled: bool, fill_ratio: f32, overrun_frames: u64) {
        self.mic_enabled.store(mic_enabled, Ordering::Release);
        let permille = if fill_ratio.is_finite() {
            (fill_ratio.clamp(0.0, 1.0) * 1000.0) as u32
        } else {
            0
        };
        self.capture_fill_permille
            .store(permille, Ordering::Release);
        self.capture_overrun_frames
            .store(overrun_frames, Ordering::Release);
    }

    pub fn update_synth_stats(&self, active_voices: usize) {
        let clamped = u32::try_from(active_voices).unwrap_or(u32::MAX);
        self.active_synth_voices.store(clamped, Ordering::Release);
    }

    pub fn set_mic_enabled(&self, enabled: bool) {
        self.mic_enabled.store(enabled, Ordering::Release);
    }

    pub fn update_bgm_stats(
        &self,
        loaded: bool,
        pos_frames: u64,
        total_frames: u64,
        completed_loops: u64,
        finished: bool,
    ) {
        self.bgm_loaded.store(loaded, Ordering::Release);
        self.bgm_pos_frames.store(pos_frames, Ordering::Release);
        self.bgm_total_frames.store(total_frames, Ordering::Release);
        self.bgm_completed_loops
            .store(completed_loops, Ordering::Release);
        self.bgm_finished.store(finished, Ordering::Release);
    }

    pub fn is_bgm_loaded(&self) -> bool {
        self.bgm_loaded.load(Ordering::Acquire)
    }

    pub fn is_bgm_finished(&self) -> bool {
        self.bgm_finished.load(Ordering::Acquire)
    }

    pub fn bgm_completed_loops(&self) -> u64 {
        self.bgm_completed_loops.load(Ordering::Acquire)
    }

    pub fn set_recording_state(&self, active: bool, frames: u64, path: Option<String>) {
        self.rec_active.store(active, Ordering::Release);
        self.rec_frames.store(frames, Ordering::Release);
        let mut rp = self.rec_path.lock();
        *rp = path;
    }

    pub fn set_recording_frames(&self, frames: u64) {
        self.rec_frames.store(frames, Ordering::Release);
    }

    pub fn rec_ack_seq(&self) -> u64 {
        self.rec_ack_seq.load(Ordering::Acquire)
    }

    pub fn bump_rec_ack(&self, err: Option<String>) {
        {
            let mut guard = self.last_rec_error.lock();
            *guard = err;
        }
        self.rec_ack_seq.fetch_add(1, Ordering::AcqRel);
    }

    pub fn take_last_rec_error(&self) -> Option<String> {
        let mut guard = self.last_rec_error.lock();
        guard.take()
    }

    pub fn recording_path(&self) -> Option<String> {
        let guard = self.rec_path.lock();
        guard.clone()
    }

    pub fn recording_frames(&self) -> u64 {
        self.rec_frames.load(Ordering::Acquire)
    }

    pub fn is_recording(&self) -> bool {
        self.rec_active.load(Ordering::Acquire)
    }

    pub fn set_error(&self, message: String) {
        let mut err = self.last_error.lock();
        *err = Some(message);
    }

    pub fn last_error(&self) -> Option<String> {
        let err = self.last_error.lock();
        err.clone()
    }

    pub fn take_last_error(&self) -> Option<String> {
        let mut err = self.last_error.lock();
        err.take()
    }

    /// 現在の全テレメトリ値をスナップショットとして取得します。
    pub fn snapshot(&self) -> EngineTelemetrySnapshot {
        let device_name = {
            let dev = self.active_device_name.lock();
            dev.clone()
        };
        let rec_path = {
            let rp = self.rec_path.lock();
            rp.clone()
        };
        let error = {
            let err = self.last_error.lock();
            err.clone()
        };
        EngineTelemetrySnapshot {
            running: self.running.load(Ordering::Acquire),
            paused: self.paused.load(Ordering::Acquire),
            ready: self.ready.load(Ordering::Acquire),
            output_frames: self.output_frames.load(Ordering::Acquire),
            underrun_frames: self.underrun_frames.load(Ordering::Acquire),
            buffer_fill_permille: self.buffer_fill_permille.load(Ordering::Acquire),
            mic_enabled: self.mic_enabled.load(Ordering::Acquire),
            capture_fill_permille: self.capture_fill_permille.load(Ordering::Acquire),
            capture_overrun_frames: self.capture_overrun_frames.load(Ordering::Acquire),
            active_synth_voices: self.active_synth_voices.load(Ordering::Acquire),
            bgm_loaded: self.bgm_loaded.load(Ordering::Acquire),
            bgm_pos_frames: self.bgm_pos_frames.load(Ordering::Acquire),
            bgm_total_frames: self.bgm_total_frames.load(Ordering::Acquire),
            bgm_completed_loops: self.bgm_completed_loops.load(Ordering::Acquire),
            bgm_finished: self.bgm_finished.load(Ordering::Acquire),
            active_backend: active_backend_from_code(
                self.active_backend_code.load(Ordering::Acquire),
            ),
            active_target: output_target_from_code(self.active_target_code.load(Ordering::Acquire)),
            effective_share_mode: share_mode_from_code(
                self.effective_share_code.load(Ordering::Acquire),
            ),
            active_device_name: device_name,
            rec_active: self.rec_active.load(Ordering::Acquire),
            rec_frames: self.rec_frames.load(Ordering::Acquire),
            rec_path,
            last_error: error,
        }
    }
}
