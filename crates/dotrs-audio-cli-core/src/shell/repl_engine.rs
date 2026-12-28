use alloc::format;
use alloc::vec::Vec;
use dotrs::System::Threading::sleep_ms;
use dotrs_audio::{OutputTarget, semitones_to_freq_ratio};

use crate::engine::{
    BgmSpec, DEFAULT_WAIT_BGM_TIMEOUT_MS, MasterFormat, PatchbayEngine, RecordingSpec,
    format_meter_snapshot,
};
use crate::error::CliResult;
use crate::shell::command::{
    BackendMutation, BgmCommand, BusTarget, FireTarget, InputRouteSpec, OutputRouteSpec,
    RecCommand, SeekTarget, VolTarget, WaitTarget,
};
use crate::shell::repl::{CliSession, SessionOutput};

impl CliSession {
    /// 内蔵リアルタイムエンジンの参照を返します。
    pub const fn engine(&self) -> &PatchbayEngine {
        &self.engine
    }

    /// 内蔵リアルタイムエンジンの可変参照を返します。
    pub fn engine_mut(&mut self) -> &mut PatchbayEngine {
        &mut self.engine
    }

    /// `out memory` 稼働時に捕捉された出力サンプルを回収します。
    pub fn take_memory_output_samples(&self) -> Vec<f32> {
        self.engine.take_memory_output_samples()
    }

    pub(crate) fn handle_in_route(
        &mut self,
        route: InputRouteSpec,
        out: &mut dyn SessionOutput,
    ) -> CliResult<()> {
        self.engine.set_input_route(route.clone())?;
        self.settings.input = route;
        self.settings.mic_enabled = self.engine.mic_enabled();
        out.write_line("入力ルートを更新しました。");
        Ok(())
    }

    pub(crate) fn handle_mic(&mut self, enabled: bool, out: &mut dyn SessionOutput) {
        self.engine.set_mic_enabled(enabled);
        self.settings.mic_enabled = enabled;
        out.write_line(&format!(
            "マイク入力を{}にしました。",
            if enabled { "有効" } else { "無効" }
        ));
    }

    pub(crate) fn handle_fire(
        &mut self,
        target: FireTarget,
        vol: Option<f32>,
        pan: Option<f32>,
        pitch_semitones: Option<f32>,
        out: &mut dyn SessionOutput,
    ) -> CliResult<()> {
        let eff_vol = vol.unwrap_or(1.0f32);
        let eff_pan = pan.unwrap_or(0.0f32);
        // parse_fire の --pitch は半音指定（-24..=24）のため周波数倍率へ変換する
        let pitch_scale = pitch_semitones
            .map(semitones_to_freq_ratio)
            .unwrap_or(1.0f32);
        let label = match &target {
            FireTarget::Slot(s) => format!("slot {s}"),
            FireTarget::Preset(name) => name.clone(),
        };
        self.engine.fire(target, eff_vol, eff_pan, pitch_scale)?;
        out.write_line(&format!(
            "SE 発音要求を投入しました: {label} (vol={eff_vol:.2}, pan={eff_pan:.2}, pitch={pitch_scale:.3}x)"
        ));
        Ok(())
    }

    pub(crate) fn handle_out_route(
        &mut self,
        route: OutputRouteSpec,
        out: &mut dyn SessionOutput,
    ) -> CliResult<()> {
        match &route {
            OutputRouteSpec::Speaker(idx) => {
                self.engine.set_output_route(OutputTarget::Hardware, *idx)?;
            }
            OutputRouteSpec::Memory => {
                self.engine.set_output_route(OutputTarget::Memory, None)?;
            }
            OutputRouteSpec::Null => {
                self.engine.set_output_route(OutputTarget::Null, None)?;
            }
            OutputRouteSpec::File { path, codec } => {
                let spec = RecordingSpec::new(path.clone(), codec.clone());
                self.engine.set_output_file_route(spec)?;
            }
            OutputRouteSpec::Both { path, codec } => {
                let target = if self.settings.headless {
                    OutputTarget::Memory
                } else {
                    OutputTarget::Hardware
                };
                let spec = RecordingSpec::new(path.clone(), codec.clone());
                self.engine.set_output_both_route(target, None, spec)?;
            }
        }
        self.settings.output = route;
        out.write_line("出力ルートを更新しました。");
        Ok(())
    }

    pub(crate) fn handle_rec_command(
        &mut self,
        cmd: RecCommand,
        out: &mut dyn SessionOutput,
    ) -> CliResult<()> {
        match cmd {
            RecCommand::Start { path, codec } => {
                self.engine.start_recording(&path, codec)?;
                out.write_line(&format!("途中録音を開始しました: {path}"));
            }
            RecCommand::Stop => match self.engine.stop_recording()? {
                Some((path, frames)) => {
                    out.write_line(&format!("途中録音を確定しました: {path} ({frames} frames)"));
                }
                None => {
                    out.write_line("現在アクティブな録音はありません。");
                }
            },
        }
        Ok(())
    }

    pub(crate) fn handle_meter(
        &self,
        snapshots: Option<usize>,
        out: &mut dyn SessionOutput,
    ) -> CliResult<()> {
        let count = snapshots.unwrap_or(1).clamp(1, 100);
        let mut idx = 0usize;
        while idx < count {
            let snap = self.engine.meter_snapshot();
            if count > 1 {
                out.write_line(&format!(
                    "=== メータ [{}/{count}] ===",
                    idx.saturating_add(1)
                ));
            } else {
                out.write_line("=== 4 バスレベルメータ ===");
            }
            for line in format_meter_snapshot(&snap) {
                out.write_line(&line);
            }
            idx = idx.saturating_add(1);
            if idx < count {
                sleep_ms(50);
            }
        }
        Ok(())
    }

    pub(crate) fn handle_backend_mutation(
        &mut self,
        mutation: BackendMutation,
        out: &mut dyn SessionOutput,
    ) {
        self.engine.apply_backend_mutation(mutation);
        let msg = match mutation {
            BackendMutation::Drive(mode) => {
                self.settings.drive_mode = mode;
                format!("駆動方式を更新しました: {mode:?}")
            }
            BackendMutation::WinShare(mode) => {
                self.settings.win_share_mode = mode;
                format!("共有モードを更新しました: {mode:?}")
            }
            BackendMutation::Linux(policy) => {
                self.settings.linux_policy = policy;
                format!("Linux バックエンド方針を更新しました: {policy:?}")
            }
            BackendMutation::Frames(frames) => {
                self.settings.buffer_frames = frames;
                format!("バッファフレーム数を更新しました: {frames}")
            }
            BackendMutation::Fallback(policy) => {
                self.settings.fallback_policy = policy;
                format!("フォールバック方針を更新しました: {policy:?}")
            }
        };
        out.write_line(&msg);
    }

    pub(crate) fn handle_format(
        &mut self,
        sample_rate: u32,
        channels: u16,
        out: &mut dyn SessionOutput,
    ) -> CliResult<()> {
        let fmt = MasterFormat::with_values(sample_rate, channels);
        self.engine.set_master_format(fmt)?;
        self.settings.sample_rate = sample_rate;
        self.settings.channels = channels;
        out.write_line(&format!(
            "形式を更新しました: {sample_rate} Hz / {channels} ch"
        ));
        Ok(())
    }

    pub(crate) fn handle_bgm_command(
        &mut self,
        cmd: BgmCommand,
        out: &mut dyn SessionOutput,
    ) -> CliResult<()> {
        match cmd {
            BgmCommand::Clear => {
                self.engine.clear_bgm();
                out.write_line("BGM をクリアしました。");
            }
            BgmCommand::Load {
                path,
                loop_enabled,
                midi_profile,
            } => {
                let spec = BgmSpec::new(path.clone(), loop_enabled, midi_profile);
                self.engine.load_bgm(spec);
                out.write_line(&format!(
                    "BGM を設定しました: {path} (loop={}, midi={})",
                    if loop_enabled { "on" } else { "off" },
                    midi_profile.as_str()
                ));
            }
        }
        Ok(())
    }

    pub(crate) fn handle_start(&mut self, out: &mut dyn SessionOutput) -> CliResult<()> {
        self.engine.start()?;
        let snap = self.engine.telemetry_snapshot();
        out.write_line(&format!(
            "エンジンを起動しました（backend={:?}, target={:?}）。",
            snap.active_backend, snap.active_target
        ));
        if let Some(err) = snap.last_error {
            out.write_error(&format!("警告: {err}"));
        }
        Ok(())
    }

    pub(crate) fn handle_stop(&mut self, out: &mut dyn SessionOutput) {
        self.engine.stop();
        let snap = self.engine.telemetry_snapshot();
        if let Some(path) = snap.rec_path.as_deref() {
            out.write_line(&format!(
                "エンジンを停止しました（録音確定: {path}, {} frames）。",
                snap.rec_frames
            ));
        } else {
            out.write_line("エンジンを停止しました。");
        }
    }

    pub(crate) fn handle_pause(&mut self, out: &mut dyn SessionOutput) -> CliResult<()> {
        self.engine.pause()?;
        out.write_line("出力を一時停止しました。");
        Ok(())
    }

    pub(crate) fn handle_resume(&mut self, out: &mut dyn SessionOutput) -> CliResult<()> {
        self.engine.resume()?;
        out.write_line("出力を再開しました。");
        Ok(())
    }

    pub(crate) fn handle_vol(
        &mut self,
        target: VolTarget,
        value: f32,
        out: &mut dyn SessionOutput,
    ) {
        match target {
            VolTarget::Master => {
                self.settings.master_vol = value;
                self.engine.set_master_vol(value);
            }
            VolTarget::Bgm => {
                self.settings.bgm_vol = value;
                self.engine.set_bus_vol(BusTarget::Bgm, value);
            }
            VolTarget::Mic => {
                self.settings.mic_vol = value;
                self.engine.set_bus_vol(BusTarget::Mic, value);
            }
            VolTarget::Synth => {
                self.settings.synth_vol = value;
                self.engine.set_bus_vol(BusTarget::Synth, value);
            }
        }
        out.write_line(&format!(
            "音量を更新しました: {} = {value:.2}",
            target.as_str()
        ));
    }

    pub(crate) fn handle_pan(
        &mut self,
        target: BusTarget,
        value: f32,
        out: &mut dyn SessionOutput,
    ) {
        match target {
            BusTarget::Bgm => self.settings.bgm_pan = value,
            BusTarget::Mic => self.settings.mic_pan = value,
            BusTarget::Synth => self.settings.synth_pan = value,
        }
        self.engine.set_bus_pan(target, value);
        out.write_line(&format!(
            "パンを更新しました: {} = {value:.2}",
            target.as_str()
        ));
    }

    pub(crate) fn handle_seek(
        &mut self,
        target: SeekTarget,
        out: &mut dyn SessionOutput,
    ) -> CliResult<()> {
        self.engine.seek_bgm(target)?;
        match target {
            SeekTarget::Seconds(secs) => {
                out.write_line(&format!("BGM シークを要求しました: {secs:.3} 秒"));
            }
            SeekTarget::Frame(frame) => {
                out.write_line(&format!("BGM シークを要求しました: frame {frame}"));
            }
        }
        Ok(())
    }

    pub(crate) fn handle_tempo(&mut self, mult: f32, out: &mut dyn SessionOutput) {
        self.settings.tempo = mult;
        self.engine.set_tempo(mult);
        out.write_line(&format!("テンポ倍率を更新しました: {mult:.2}x"));
    }

    pub(crate) fn handle_wait(
        &mut self,
        target: WaitTarget,
        out: &mut dyn SessionOutput,
    ) -> CliResult<()> {
        match target {
            WaitTarget::Millis(ms) => {
                if self.engine.is_running() {
                    self.engine.wait_ms(ms);
                } else {
                    dotrs::System::Threading::sleep_ms(ms.min(u32::MAX as u64) as u32);
                }
                Ok(())
            }
            WaitTarget::BgmEnd => {
                let done = self.engine.wait_bgm_end(DEFAULT_WAIT_BGM_TIMEOUT_MS)?;
                if done {
                    let snap = self.engine.telemetry_snapshot();
                    out.write_line(&format!(
                        "BGM 待機完了: loops={} finished={}",
                        snap.bgm_completed_loops,
                        if snap.bgm_finished { "yes" } else { "no" }
                    ));
                } else {
                    out.write_line("BGM 待機が中断またはタイムアウトしました。");
                }
                Ok(())
            }
        }
    }
}
