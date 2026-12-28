use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use dotrs::System::Diagnostics::{ShutdownSignal, Stopwatch};
use dotrs::System::Threading::{ThreadHandle, sleep_ms, spawn_thread};
use dotrs_audio::{AudioQuota, OutputTarget};

use crate::engine::worker::{WorkerConfig, run_engine_worker};
use crate::error::{CliError, CliErrorKind, CliResult};
use crate::shell::command::{
    BackendMutation, BusTarget, CodecCliOptions, FireTarget, InputRouteSpec, SeekTarget,
};
use crate::synth_edit::ast::RenderedClip;

pub use bus_bgm::BgmSource;
pub use bus_capture::{CaptureBus, MIC_RAMP_FRAMES};
pub use bus_synth::{MAX_SYNTH_POLY_VOICES, SYNTH_SLOT_COUNT, SynthBus, parse_sfx_archetype};
pub use control::{
    BgmSpec, EngineCommand, EngineControlQueue, EngineTelemetrySnapshot,
    MAX_MEMORY_CAPTURE_SAMPLES, MemoryOutputCapture, SharedEngineTelemetry,
};
pub use meter::{
    BusLevelRaw, BusMeterSnapshot, METER_BAR_DB_MIN, METER_BAR_WIDTH, METER_BUS_BGM,
    METER_BUS_COUNT, METER_BUS_MASTER, METER_BUS_MIC, METER_BUS_SYNTH, METER_DB_FLOOR,
    MeterSnapshot, SOFT_CLIP_THRESHOLD, SharedMeterState, compute_bus_levels, format_ascii_bar,
    format_meter_snapshot, linear_to_dbfs,
};
pub use recorder::{MasterStreamRecorder, RecordingSpec};
pub use routing::{
    BackendSettings, MasterFormat, active_backend_from_code, active_backend_to_code,
    output_target_from_code, output_target_to_code, share_mode_from_code, share_mode_to_code,
};
pub use worker::WORKER_CHUNK_FRAMES;

pub mod bus_bgm;
pub mod bus_capture;
pub mod bus_synth;
pub mod control;
pub mod meter;
pub mod recorder;
pub mod routing;
pub mod worker;

/// `wait bgm-end` の既定タイムアウト（ミリ秒）です。
pub const DEFAULT_WAIT_BGM_TIMEOUT_MS: u64 = 30_000;

/// OS 条件分岐ゼロで稼働する 3 バスリアルタイム仮想パッチベイミキシングエンジンです。
pub struct PatchbayEngine {
    master: MasterFormat,
    backend: BackendSettings,
    input_route: InputRouteSpec,
    target: OutputTarget,
    dev_index: Option<usize>,
    quota: AudioQuota,
    queue: Arc<EngineControlQueue>,
    telemetry: Arc<SharedEngineTelemetry>,
    meter: Arc<SharedMeterState>,
    capture: Arc<MemoryOutputCapture>,
    worker: Option<ThreadHandle>,
    out_file_only: bool,
    pending_out_recording: Option<RecordingSpec>,
    master_vol: f32,
    bgm_vol: f32,
    bgm_pan: f32,
    bgm_muted: bool,
    mic_enabled: bool,
    mic_explicitly_set: bool,
    mic_vol: f32,
    mic_pan: f32,
    mic_muted: bool,
    synth_vol: f32,
    synth_pan: f32,
    synth_muted: bool,
    tempo: f32,
    pending_bgm: Option<BgmSpec>,
    slots: [Option<RenderedClip>; SYNTH_SLOT_COUNT],
    pending_synth_track: Option<(RenderedClip, bool)>,
}

impl PatchbayEngine {
    /// 指定クォータで停止状態のエンジンを構築します。
    pub fn new(quota: AudioQuota) -> Self {
        Self {
            master: MasterFormat::new(),
            backend: BackendSettings::new(),
            input_route: InputRouteSpec::None,
            target: OutputTarget::Hardware,
            dev_index: None,
            quota,
            queue: Arc::new(EngineControlQueue::new()),
            telemetry: Arc::new(SharedEngineTelemetry::new()),
            meter: Arc::new(SharedMeterState::new()),
            capture: Arc::new(MemoryOutputCapture::new()),
            worker: None,
            out_file_only: false,
            pending_out_recording: None,
            master_vol: 1.0f32,
            bgm_vol: 1.0f32,
            bgm_pan: 0.0f32,
            bgm_muted: false,
            mic_enabled: false,
            mic_explicitly_set: false,
            mic_vol: 1.0f32,
            mic_pan: 0.0f32,
            mic_muted: false,
            synth_vol: 1.0f32,
            synth_pan: 0.0f32,
            synth_muted: false,
            tempo: 1.0f32,
            pending_bgm: None,
            slots: [None, None, None, None, None, None, None, None],
            pending_synth_track: None,
        }
    }

    /// エンジンが現在稼働中かを返します。
    pub fn is_running(&self) -> bool {
        self.telemetry.is_running()
    }

    /// エンジンが一時停止中かを返します。
    pub fn is_paused(&self) -> bool {
        self.telemetry.is_paused()
    }

    /// 現在のマスター出力フォーマットを返します。
    pub const fn master_format(&self) -> MasterFormat {
        self.master
    }

    /// 現在のバックエンド設定参照を返します。
    pub const fn backend_settings(&self) -> &BackendSettings {
        &self.backend
    }

    /// 現在の入力ルート参照を返します。
    pub const fn input_route(&self) -> &InputRouteSpec {
        &self.input_route
    }

    /// 現在の出力ターゲット種別を返します。
    pub const fn output_target(&self) -> OutputTarget {
        self.target
    }

    /// 現在の `mic` 有効状態を返します。
    pub const fn mic_enabled(&self) -> bool {
        self.mic_enabled
    }

    /// 現在予約・再生中の BGM 仕様参照を返します。
    pub const fn current_bgm_spec(&self) -> Option<&BgmSpec> {
        self.pending_bgm.as_ref()
    }

    /// エンジン停止中のみマスターフォーマットを変更します。
    pub fn set_master_format(&mut self, format: MasterFormat) -> CliResult<()> {
        if self.is_running() {
            return Err(CliError::new(
                CliErrorKind::InvalidState,
                "エンジン稼働中はフォーマットを変更できません（先に stop してください）",
            ));
        }
        format.validate(&self.quota)?;
        self.master = format;
        Ok(())
    }

    /// バックエンド設定全体を置き換えます。
    pub fn set_backend_settings(&mut self, settings: BackendSettings) {
        self.backend = settings;
    }

    /// `backend` コマンドの変更指定を適用します。
    pub fn apply_backend_mutation(&mut self, mutation: BackendMutation) {
        self.backend.apply_mutation(mutation);
    }

    /// エンジン停止中のみ入力ルートを変更します。
    pub fn set_input_route(&mut self, route: InputRouteSpec) -> CliResult<()> {
        if self.is_running() {
            return Err(CliError::new(
                CliErrorKind::InvalidState,
                "エンジン稼働中は入力ルートを変更できません（先に stop してください）",
            ));
        }
        let has_input = !matches!(route, InputRouteSpec::None);
        if !self.mic_explicitly_set {
            self.mic_enabled = has_input;
        }
        self.input_route = route;
        Ok(())
    }

    /// エンジン停止中のみ出力ターゲットを変更します。
    pub fn set_output_route(
        &mut self,
        target: OutputTarget,
        dev_index: Option<usize>,
    ) -> CliResult<()> {
        if self.is_running() {
            return Err(CliError::new(
                CliErrorKind::InvalidState,
                "エンジン稼働中は出力ルートを変更できません（先に stop してください）",
            ));
        }
        self.target = target;
        self.dev_index = dev_index;
        self.out_file_only = false;
        self.pending_out_recording = None;
        Ok(())
    }

    /// エンジン停止中のみファイル録音専用ルート（`out file`）を設定します。
    pub fn set_output_file_route(&mut self, spec: RecordingSpec) -> CliResult<()> {
        if self.is_running() {
            return Err(CliError::new(
                CliErrorKind::InvalidState,
                "エンジン稼働中は出力ルートを変更できません（先に stop してください）",
            ));
        }
        self.target = OutputTarget::Null;
        self.dev_index = None;
        self.out_file_only = true;
        self.pending_out_recording = Some(spec);
        Ok(())
    }

    /// エンジン停止中のみ再生＋録音同時ルート（`out both`）を設定します。
    pub fn set_output_both_route(
        &mut self,
        target: OutputTarget,
        dev_index: Option<usize>,
        spec: RecordingSpec,
    ) -> CliResult<()> {
        if self.is_running() {
            return Err(CliError::new(
                CliErrorKind::InvalidState,
                "エンジン稼働中は出力ルートを変更できません（先に stop してください）",
            ));
        }
        self.target = target;
        self.dev_index = dev_index;
        self.out_file_only = false;
        self.pending_out_recording = Some(spec);
        Ok(())
    }

    /// 稼働中エンジンへ途中録音開始（`rec start`）を要求し、確定まで待機します。
    pub fn start_recording(&self, path: &str, codec: CodecCliOptions) -> CliResult<()> {
        if !self.is_running() {
            return Err(CliError::new(
                CliErrorKind::InvalidState,
                "エンジン停止中は rec start を実行できません（先に start してください）",
            ));
        }
        let prev_ack = self.telemetry.rec_ack_seq();
        self.queue
            .push(EngineCommand::StartRec(RecordingSpec::new(path, codec)));
        let sw = Stopwatch::start_new();
        while self.telemetry.rec_ack_seq() == prev_ack && sw.elapsed_millis() < 5_000 {
            if !self.is_running() {
                break;
            }
            sleep_ms(1);
        }
        if let Some(err) = self.telemetry.take_last_rec_error() {
            return Err(CliError::new(CliErrorKind::Audio, err));
        }
        if self.telemetry.rec_ack_seq() == prev_ack {
            return Err(CliError::new(
                CliErrorKind::Internal,
                "録音開始の完了待機がタイムアウトしました",
            ));
        }
        Ok(())
    }

    /// 稼働中エンジンの途中録音を停止・確定（`rec stop`）し、直前録音情報を返します。
    pub fn stop_recording(&self) -> CliResult<Option<(String, u64)>> {
        if !self.is_running() {
            return Err(CliError::new(
                CliErrorKind::InvalidState,
                "エンジン停止中は rec stop を実行できません",
            ));
        }
        let was_active = self.telemetry.is_recording();
        let prev_ack = self.telemetry.rec_ack_seq();
        self.queue.push(EngineCommand::StopRec);
        let sw = Stopwatch::start_new();
        while self.telemetry.rec_ack_seq() == prev_ack && sw.elapsed_millis() < 5_000 {
            if !self.is_running() {
                break;
            }
            sleep_ms(1);
        }
        if let Some(err) = self.telemetry.take_last_rec_error() {
            return Err(CliError::new(CliErrorKind::Audio, err));
        }
        if !was_active {
            return Ok(None);
        }
        let path = self.telemetry.recording_path().unwrap_or_default();
        let frames = self.telemetry.recording_frames();
        Ok(Some((path, frames)))
    }

    /// ライブ `mic on/off` を切り替えます（開始前の指定は起動後も維持されます）。
    pub fn set_mic_enabled(&mut self, enabled: bool) {
        self.mic_enabled = enabled;
        self.mic_explicitly_set = true;
        if self.is_running() {
            self.queue.push(EngineCommand::SetMicEnabled(enabled));
        }
    }

    /// BGM を設定します（稼働中はワーカースレッドへ即時投入します）。
    pub fn load_bgm(&mut self, spec: BgmSpec) {
        self.pending_bgm = Some(spec.clone());
        if self.is_running() {
            self.queue.push(EngineCommand::LoadBgm(spec));
        }
    }

    /// BGM をクリアします。
    pub fn clear_bgm(&mut self) {
        self.pending_bgm = None;
        if self.is_running() {
            self.queue.push(EngineCommand::ClearBgm);
        }
    }

    /// 稼働中 BGM のシーク命令を送信します。
    pub fn seek_bgm(&self, target: SeekTarget) -> CliResult<()> {
        if !self.is_running() {
            return Err(CliError::new(
                CliErrorKind::InvalidState,
                "エンジン停止中はシークできません",
            ));
        }
        self.queue.push(EngineCommand::SeekBgm(target));
        Ok(())
    }

    /// `SYNTH` 持続トラックを設定します（稼働中は即時反映します）。
    pub fn set_synth_track(&mut self, clip: RenderedClip, loop_enabled: bool) {
        self.pending_synth_track = Some((clip.clone(), loop_enabled));
        if self.is_running() {
            self.queue
                .push(EngineCommand::SetSynthTrack { clip, loop_enabled });
        }
    }

    /// `SYNTH` 持続トラックをクリアします。
    pub fn clear_synth_track(&mut self) {
        self.pending_synth_track = None;
        if self.is_running() {
            self.queue.push(EngineCommand::ClearSynthTrack);
        }
    }

    /// `SYNTH` スロット（0 始まり `0..8`）へ波形を登録します（稼働中は即時反映します）。
    pub fn register_slot(&mut self, slot_index: usize, clip: RenderedClip) -> CliResult<()> {
        let Some(dst) = self.slots.get_mut(slot_index) else {
            return Err(CliError::new(
                CliErrorKind::InvalidArgs,
                "スロット番号が範囲外です（0..8）",
            ));
        };
        *dst = Some(clip.clone());
        if self.is_running() {
            self.queue
                .push(EngineCommand::RegisterSlot { slot_index, clip });
        }
        Ok(())
    }

    /// 稼働中エンジンでスロット波形または内蔵 SE プリセットをライブ発音します。
    pub fn fire(&self, target: FireTarget, vol: f32, pan: f32, pitch_scale: f32) -> CliResult<()> {
        if !self.is_running() {
            return Err(CliError::new(
                CliErrorKind::InvalidState,
                "エンジン停止中は fire 発音できません",
            ));
        }
        self.queue.push(EngineCommand::FireTrigger {
            target,
            vol,
            pan,
            pitch_scale,
        });
        Ok(())
    }

    /// マスター音量を更新します。
    pub fn set_master_vol(&mut self, vol: f32) {
        self.master_vol = vol;
        if self.is_running() {
            self.queue.push(EngineCommand::SetMasterVol(vol));
        }
    }

    /// バス音量を更新します。
    pub fn set_bus_vol(&mut self, target: BusTarget, vol: f32) {
        match target {
            BusTarget::Bgm => self.bgm_vol = vol,
            BusTarget::Mic => self.mic_vol = vol,
            BusTarget::Synth => self.synth_vol = vol,
        }
        if self.is_running() {
            self.queue.push(EngineCommand::SetBusVol(target, vol));
        }
    }

    /// バスパンを更新します。
    pub fn set_bus_pan(&mut self, target: BusTarget, pan: f32) {
        match target {
            BusTarget::Bgm => self.bgm_pan = pan,
            BusTarget::Mic => self.mic_pan = pan,
            BusTarget::Synth => self.synth_pan = pan,
        }
        if self.is_running() {
            self.queue.push(EngineCommand::SetBusPan(target, pan));
        }
    }

    /// バスミュートを更新します。
    pub fn set_bus_mute(&mut self, target: BusTarget, muted: bool) {
        match target {
            BusTarget::Bgm => self.bgm_muted = muted,
            BusTarget::Mic => self.mic_muted = muted,
            BusTarget::Synth => self.synth_muted = muted,
        }
        if self.is_running() {
            self.queue.push(EngineCommand::SetBusMute(target, muted));
        }
    }

    /// 再生テンポ倍率を更新します。
    pub fn set_tempo(&mut self, tempo: f32) {
        self.tempo = tempo;
        if self.is_running() {
            self.queue.push(EngineCommand::SetTempo(tempo));
        }
    }

    /// エンジンを起動してバックグラウンドワーカースレッドを開始します。
    pub fn start(&mut self) -> CliResult<()> {
        if self.is_running() {
            return Err(CliError::new(
                CliErrorKind::InvalidState,
                "エンジンは既に稼働中です",
            ));
        }
        if let Some(old) = self.worker.take() {
            let _ = old.join();
        }

        let output_options = self.backend.build_output_options(
            self.target,
            self.dev_index,
            self.master,
            &self.quota,
        )?;
        let capture_options =
            self.backend
                .build_capture_options(&self.input_route, self.master, &self.quota)?;
        let memory_input_freq_hz = match self.input_route {
            InputRouteSpec::Memory(freq) => Some(freq),
            _ => None,
        };

        self.queue.clear();
        self.capture.clear();
        self.meter.reset();
        self.telemetry.reset_for_start();

        let config = WorkerConfig {
            master: self.master,
            output_options,
            capture_options,
            memory_input_freq_hz,
            quota: self.quota,
            initial_master_vol: self.master_vol,
            initial_bgm_vol: self.bgm_vol,
            initial_bgm_pan: self.bgm_pan,
            initial_bgm_muted: self.bgm_muted,
            initial_mic_enabled: self.mic_enabled,
            initial_mic_vol: self.mic_vol,
            initial_mic_pan: self.mic_pan,
            initial_mic_muted: self.mic_muted,
            initial_synth_vol: self.synth_vol,
            initial_synth_pan: self.synth_pan,
            initial_synth_muted: self.synth_muted,
            initial_tempo: self.tempo,
            initial_bgm: self.pending_bgm.clone(),
            initial_slots: self.slots.clone(),
            initial_synth_track: self.pending_synth_track.clone(),
            file_only: self.out_file_only,
            initial_recording: self.pending_out_recording.clone(),
        };

        let queue = Arc::clone(&self.queue);
        let telemetry = Arc::clone(&self.telemetry);
        let meter = Arc::clone(&self.meter);
        let capture = Arc::clone(&self.capture);

        let handle = spawn_thread(move || {
            run_engine_worker(config, queue, telemetry, meter, capture);
        })
        .ok_or_else(|| {
            self.telemetry.set_running(false);
            CliError::new(
                CliErrorKind::Internal,
                "ワーカースレッドの起動に失敗しました",
            )
        })?;
        self.worker = Some(handle);

        let sw = Stopwatch::start_new();
        while !self.telemetry.is_ready() && sw.elapsed_millis() < 5_000 {
            sleep_ms(1);
        }
        if !self.telemetry.is_running() {
            if let Some(old) = self.worker.take() {
                let _ = old.join();
            }
            let msg = self
                .telemetry
                .last_error()
                .unwrap_or_else(|| String::from("入出力ストリームの初期化に失敗しました"));
            return Err(CliError::new(CliErrorKind::Audio, msg));
        }
        Ok(())
    }

    /// 出力を一時停止します。
    pub fn pause(&self) -> CliResult<()> {
        if !self.is_running() {
            return Err(CliError::new(
                CliErrorKind::InvalidState,
                "エンジン停止中は一時停止できません",
            ));
        }
        self.queue.push(EngineCommand::Pause);
        Ok(())
    }

    /// 出力を再開します。
    pub fn resume(&self) -> CliResult<()> {
        if !self.is_running() {
            return Err(CliError::new(
                CliErrorKind::InvalidState,
                "エンジン停止中は再開できません",
            ));
        }
        self.queue.push(EngineCommand::Resume);
        Ok(())
    }

    /// エンジンを停止し、ワーカースレッドの終了を完全に待機します。
    pub fn stop(&mut self) {
        self.telemetry.request_stop();
        self.queue.push(EngineCommand::Stop);
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
        self.telemetry.set_running(false);
        self.telemetry.set_paused(false);
    }

    /// 指定ミリ秒だけ待機します（終了シグナルまたは停止で早期脱出します）。
    pub fn wait_ms(&self, millis: u64) {
        let sw = Stopwatch::start_new();
        let target = i64::try_from(millis).unwrap_or(i64::MAX);
        while sw.elapsed_millis() < target {
            if ShutdownSignal::is_requested() || !self.is_running() {
                break;
            }
            let rem = target.saturating_sub(sw.elapsed_millis());
            let step = rem.clamp(1, 10) as u32;
            sleep_ms(step);
        }
    }

    /// BGM の終端到達または 1 周ループ完了まで待機します。
    pub fn wait_bgm_end(&self, timeout_ms: u64) -> CliResult<bool> {
        if !self.is_running() {
            return Err(CliError::new(
                CliErrorKind::InvalidState,
                "エンジン停止中は bgm-end を待機できません",
            ));
        }
        let sw = Stopwatch::start_new();
        let limit = i64::try_from(timeout_ms).unwrap_or(i64::MAX);
        while sw.elapsed_millis() < limit {
            if ShutdownSignal::is_requested() || !self.is_running() {
                return Ok(false);
            }
            if self.telemetry.is_bgm_loaded()
                && (self.telemetry.is_bgm_finished() || self.telemetry.bgm_completed_loops() >= 1)
            {
                return Ok(true);
            }
            sleep_ms(5);
        }
        Ok(false)
    }

    /// 現在のテレメトリスナップショットを取得します。
    pub fn telemetry_snapshot(&self) -> EngineTelemetrySnapshot {
        self.telemetry.snapshot()
    }

    /// 現在の 4 バス Peak/RMS レベルメータスナップショットを取得します。
    pub fn meter_snapshot(&self) -> MeterSnapshot {
        let snap = self.telemetry.snapshot();
        self.meter.snapshot(
            snap.buffer_fill_permille,
            snap.capture_fill_permille,
            snap.underrun_frames,
            snap.capture_overrun_frames,
        )
    }

    /// `out memory` 時に捕捉した出力サンプルを回収します。
    pub fn take_memory_output_samples(&self) -> Vec<f32> {
        self.capture.take_all()
    }

    /// 現在保持しているメモリ出力サンプル数を返します。
    pub fn memory_output_len(&self) -> usize {
        self.capture.len()
    }

    /// 直近のワーカー側エラーメッセージを返します。
    pub fn last_error(&self) -> Option<String> {
        self.telemetry.last_error()
    }
}

impl Drop for PatchbayEngine {
    fn drop(&mut self) {
        self.stop();
    }
}
