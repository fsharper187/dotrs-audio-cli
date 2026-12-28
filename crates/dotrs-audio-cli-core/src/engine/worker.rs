use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec;
use dotrs::System::Diagnostics::ShutdownSignal;
use dotrs::System::IO::Path;
use dotrs::System::MathF;
use dotrs::System::Threading::sleep_ms;
use dotrs_audio::{
    ActiveBackend, AudioCaptureOptions, AudioOutputOptions, AudioOutputStream, AudioQuota,
    MasterLimiter, MasterLimiterConfig, OutputTarget, PanLaw, ShareMode, SoftClipMode,
    sanitize_samples_f32, stereo_pan_gains,
};

use crate::engine::bus_bgm::BgmSource;
use crate::engine::bus_capture::CaptureBus;
use crate::engine::bus_synth::{SYNTH_SLOT_COUNT, SynthBus};
use crate::engine::control::{
    BgmSpec, EngineCommand, EngineControlQueue, MemoryOutputCapture, SharedEngineTelemetry,
};
use crate::engine::meter::{
    BusLevelRaw, METER_BUS_BGM, METER_BUS_MASTER, METER_BUS_MIC, METER_BUS_SYNTH,
    SOFT_CLIP_THRESHOLD, SharedMeterState, compute_bus_levels,
};
use crate::engine::recorder::{MasterStreamRecorder, RecordingSpec};
use crate::engine::routing::MasterFormat;
use crate::shell::command::{BusTarget, SeekTarget};
use crate::synth_edit::ast::RenderedClip;

/// 1 サイクルあたりの固定ミキシングフレーム数です。
pub const WORKER_CHUNK_FRAMES: usize = 512;

/// ワーカースレッド起動時の初期構成スナップショットです。
pub struct WorkerConfig {
    pub master: MasterFormat,
    pub output_options: AudioOutputOptions,
    pub capture_options: Option<AudioCaptureOptions>,
    pub memory_input_freq_hz: Option<f32>,
    pub quota: AudioQuota,
    pub initial_master_vol: f32,
    pub initial_bgm_vol: f32,
    pub initial_bgm_pan: f32,
    pub initial_bgm_muted: bool,
    pub initial_mic_enabled: bool,
    pub initial_mic_vol: f32,
    pub initial_mic_pan: f32,
    pub initial_mic_muted: bool,
    pub initial_synth_vol: f32,
    pub initial_synth_pan: f32,
    pub initial_synth_muted: bool,
    pub initial_tempo: f32,
    pub initial_bgm: Option<BgmSpec>,
    pub initial_slots: [Option<RenderedClip>; SYNTH_SLOT_COUNT],
    pub initial_synth_track: Option<(RenderedClip, bool)>,
    pub file_only: bool,
    pub initial_recording: Option<RecordingSpec>,
}

struct WorkerState {
    master_vol: f32,
    bgm_vol: f32,
    bgm_pan: f32,
    bgm_muted: bool,
    mic_enabled: bool,
    mic_vol: f32,
    mic_pan: f32,
    mic_muted: bool,
    synth_vol: f32,
    synth_pan: f32,
    synth_muted: bool,
    tempo: f32,
    paused: bool,
    stop: bool,
    total_written_frames: u64,
    bgm: Option<BgmSource>,
    capture: Option<CaptureBus>,
    synth: SynthBus,
    recorder: Option<MasterStreamRecorder>,
}

fn clamp_vol(v: f32) -> f32 {
    if v.is_finite() {
        MathF::clamp(v, 0.0f32, 2.0f32)
    } else {
        1.0f32
    }
}

fn clamp_pan(p: f32) -> f32 {
    if p.is_finite() {
        MathF::clamp(p, -1.0f32, 1.0f32)
    } else {
        0.0f32
    }
}

fn clamp_tempo(t: f32) -> f32 {
    if t.is_finite() {
        MathF::clamp(t, 0.25f32, 4.0f32)
    } else {
        1.0f32
    }
}

fn publish_bgm_telemetry(bgm: Option<&BgmSource>, telemetry: &SharedEngineTelemetry) {
    match bgm {
        Some(src) => telemetry.update_bgm_stats(
            true,
            src.position_frames(),
            src.total_frames().unwrap_or(0),
            src.completed_loops(),
            src.is_finished(),
        ),
        None => telemetry.update_bgm_stats(false, 0, 0, 0, false),
    }
}

fn publish_capture_telemetry(state: &WorkerState, telemetry: &SharedEngineTelemetry) {
    match state.capture.as_ref() {
        Some(cap) => telemetry.update_capture_stats(
            cap.is_enabled(),
            cap.buffer_fill_ratio(),
            cap.overrun_frames(),
        ),
        None => telemetry.update_capture_stats(state.mic_enabled, 0.0f32, 0),
    }
}

fn publish_rec_state(
    active: bool,
    frames: u64,
    path: Option<String>,
    telemetry: &SharedEngineTelemetry,
    meter: &SharedMeterState,
) {
    telemetry.set_recording_state(active, frames, path.clone());
    meter.set_recording_state(active, frames, path);
}

fn finalize_active_recorder(
    state: &mut WorkerState,
    telemetry: &SharedEngineTelemetry,
    meter: &SharedMeterState,
) -> Option<String> {
    let Some(rec) = state.recorder.take() else {
        return None;
    };
    let path = String::from(rec.path());
    let fallback_frames = rec.written_frames();
    match rec.finalize() {
        Ok(info) => {
            let frames = info.total_frames.unwrap_or(fallback_frames);
            publish_rec_state(false, frames, Some(path), telemetry, meter);
            None
        }
        Err(err) => {
            let msg = format!("録音 finalize 失敗 ({path}): {err}");
            telemetry.set_error(msg.clone());
            publish_rec_state(false, fallback_frames, Some(path), telemetry, meter);
            Some(msg)
        }
    }
}

fn apply_command(
    cmd: EngineCommand,
    state: &mut WorkerState,
    stream: Option<&mut AudioOutputStream>,
    config: &WorkerConfig,
    telemetry: &SharedEngineTelemetry,
    meter: &SharedMeterState,
) {
    match cmd {
        EngineCommand::LoadBgm(spec) => {
            match BgmSource::open(&spec, config.master, &config.quota) {
                Ok(mut src) => {
                    if let Err(err) = src.set_tempo(state.tempo) {
                        telemetry.set_error(format!("BGM テンポ設定失敗: {err}"));
                    }
                    state.bgm = Some(src);
                    publish_bgm_telemetry(state.bgm.as_ref(), telemetry);
                }
                Err(err) => {
                    telemetry.set_error(format!("BGM ロード失敗: {err}"));
                    publish_bgm_telemetry(state.bgm.as_ref(), telemetry);
                }
            }
        }
        EngineCommand::ClearBgm => {
            state.bgm = None;
            publish_bgm_telemetry(None, telemetry);
        }
        EngineCommand::SeekBgm(target) => {
            if let Some(src) = state.bgm.as_mut() {
                let frame = match target {
                    SeekTarget::Frame(f) => f,
                    SeekTarget::Seconds(secs) => {
                        let s = if secs.is_finite() && secs > 0.0f32 {
                            secs as f64
                        } else {
                            0.0
                        };
                        (s * (src.src_sample_rate() as f64)) as u64
                    }
                };
                if let Err(err) = src.seek_to_frame(frame) {
                    telemetry.set_error(format!("BGM シーク失敗: {err}"));
                }
                publish_bgm_telemetry(Some(src), telemetry);
            }
        }
        EngineCommand::SetTempo(t) => {
            let clamped = clamp_tempo(t);
            state.tempo = clamped;
            state.synth.set_tempo(clamped);
            if let Some(src) = state.bgm.as_mut()
                && let Err(err) = src.set_tempo(clamped)
            {
                telemetry.set_error(format!("テンポ変更失敗: {err}"));
            }
        }
        EngineCommand::SetMasterVol(v) => state.master_vol = clamp_vol(v),
        EngineCommand::SetBusVol(BusTarget::Bgm, v) => state.bgm_vol = clamp_vol(v),
        EngineCommand::SetBusVol(BusTarget::Mic, v) => state.mic_vol = clamp_vol(v),
        EngineCommand::SetBusVol(BusTarget::Synth, v) => state.synth_vol = clamp_vol(v),
        EngineCommand::SetBusPan(BusTarget::Bgm, p) => state.bgm_pan = clamp_pan(p),
        EngineCommand::SetBusPan(BusTarget::Mic, p) => state.mic_pan = clamp_pan(p),
        EngineCommand::SetBusPan(BusTarget::Synth, p) => state.synth_pan = clamp_pan(p),
        EngineCommand::SetBusMute(BusTarget::Bgm, m) => state.bgm_muted = m,
        EngineCommand::SetBusMute(BusTarget::Mic, m) => state.mic_muted = m,
        EngineCommand::SetBusMute(BusTarget::Synth, m) => state.synth_muted = m,
        EngineCommand::SetMicEnabled(enabled) => {
            state.mic_enabled = enabled;
            if let Some(cap) = state.capture.as_mut() {
                cap.set_enabled(enabled);
            }
            telemetry.set_mic_enabled(enabled);
        }
        EngineCommand::SetSynthTrack { clip, loop_enabled } => {
            state.synth.set_track(clip, loop_enabled);
        }
        EngineCommand::ClearSynthTrack => state.synth.clear_track(),
        EngineCommand::RegisterSlot { slot_index, clip } => {
            state.synth.register_slot(slot_index, clip);
        }
        EngineCommand::FireTrigger {
            target,
            vol,
            pan,
            pitch_scale,
        } => {
            if let Err(err) = state.synth.fire(&target, vol, pan, pitch_scale) {
                telemetry.set_error(format!("SE 発音失敗: {err}"));
            }
            telemetry.update_synth_stats(state.synth.active_voice_count());
        }
        EngineCommand::Pause => {
            state.paused = true;
            if let Some(s) = stream {
                s.pause();
            }
            if let Some(cap) = state.capture.as_mut()
                && let Err(err) = cap.pause()
            {
                telemetry.set_error(format!("入力ストリーム一時停止失敗: {err}"));
            }
            telemetry.set_paused(true);
        }
        EngineCommand::Resume => {
            state.paused = false;
            if let Some(s) = stream {
                s.resume();
            }
            if let Some(cap) = state.capture.as_mut()
                && let Err(err) = cap.resume()
            {
                telemetry.set_error(format!("入力ストリーム再開失敗: {err}"));
            }
            telemetry.set_paused(false);
        }
        EngineCommand::StartRec(spec) => {
            let prev_err = finalize_active_recorder(state, telemetry, meter);
            match MasterStreamRecorder::open(
                Path::new(&spec.path),
                config.master.sample_rate,
                config.master.channels,
                &spec.codec,
                &config.quota,
            ) {
                Ok(rec) => {
                    publish_rec_state(true, 0, Some(spec.path), telemetry, meter);
                    state.recorder = Some(rec);
                    telemetry.bump_rec_ack(prev_err);
                }
                Err(err) => {
                    let msg = format!("録音開始失敗 ({}): {err}", spec.path);
                    telemetry.set_error(msg.clone());
                    telemetry.bump_rec_ack(Some(msg));
                }
            }
        }
        EngineCommand::StopRec => {
            let err = finalize_active_recorder(state, telemetry, meter);
            telemetry.bump_rec_ack(err);
        }
        EngineCommand::Stop => state.stop = true,
    }
}

fn add_bus_with_gain_and_pan(
    mix_buf: &mut [f32],
    bus_buf: &[f32],
    channels: usize,
    gain: f32,
    pan: f32,
) {
    if channels == 0 || gain <= f32::from_bits(0) {
        return;
    }
    if channels == 1 {
        for (dst, &src) in mix_buf.iter_mut().zip(bus_buf.iter()) {
            *dst += src * gain;
        }
        return;
    }
    let (pan_l, pan_r) = stereo_pan_gains(pan, PanLaw::ConstantPower);
    let gain_l = gain * pan_l;
    let gain_r = gain * pan_r;
    for (dst_frame, src_frame) in mix_buf
        .chunks_exact_mut(channels)
        .zip(bus_buf.chunks_exact(channels))
    {
        if let (Some(dl), Some(&sl)) = (dst_frame.first_mut(), src_frame.first()) {
            *dl += sl * gain_l;
        }
        if let (Some(dr), Some(&sr)) = (dst_frame.get_mut(1), src_frame.get(1)) {
            *dr += sr * gain_r;
        }
        for (d, &s) in dst_frame.iter_mut().zip(src_frame.iter()).skip(2) {
            *d += s * gain;
        }
    }
}

fn apply_master_stage(
    mix_buf: &mut [f32],
    channels: usize,
    master_vol: f32,
    limiter: &mut MasterLimiter,
) -> (f32, u64) {
    if channels == 0 {
        return (1.0f32, 0);
    }
    let mut added_clips = 0u64;
    for s in mix_buf.iter_mut() {
        *s *= master_vol;
        if s.is_finite() && MathF::abs(*s) > SOFT_CLIP_THRESHOLD {
            added_clips = added_clips.saturating_add(1);
        }
    }
    let mut min_gr = 1.0f32;
    if channels >= 2 {
        for frame in mix_buf.chunks_exact_mut(channels) {
            let l = frame.first().copied().unwrap_or(0.0);
            let r = frame.get(1).copied().unwrap_or(0.0);
            let (ol, or) = limiter.process_frame(l, r, SoftClipMode::PolynomialCubic);
            min_gr = MathF::min(min_gr, limiter.current_gain_reduction());
            if let Some(dst_l) = frame.first_mut() {
                *dst_l = ol;
            }
            if let Some(dst_r) = frame.get_mut(1) {
                *dst_r = or;
            }
        }
    } else {
        for s in mix_buf.iter_mut() {
            let (ol, _) = limiter.process_frame(*s, *s, SoftClipMode::PolynomialCubic);
            min_gr = MathF::min(min_gr, limiter.current_gain_reduction());
            *s = ol;
        }
    }
    sanitize_samples_f32(mix_buf);
    (min_gr, added_clips)
}

fn clear_slice(buf: &mut [f32]) {
    for s in buf.iter_mut() {
        *s = f32::from_bits(0);
    }
}

/// バックグラウンド 3 バス（`BGM` + `MIC` + `SYNTH`）ミキシングワーカースレッド本体です。
pub fn run_engine_worker(
    config: WorkerConfig,
    queue: Arc<EngineControlQueue>,
    telemetry: Arc<SharedEngineTelemetry>,
    meter: Arc<SharedMeterState>,
    capture_out: Arc<MemoryOutputCapture>,
) {
    // 外部ドライブ等のファイル読込中に WASAPI が空バッファで走り始めるのを防ぐため BGM を先に開く
    let initial_bgm = match config.initial_bgm.as_ref() {
        Some(spec) => match BgmSource::open(spec, config.master, &config.quota) {
            Ok(mut src) => {
                if let Err(err) = src.set_tempo(clamp_tempo(config.initial_tempo)) {
                    telemetry.set_error(format!("BGM テンポ設定失敗: {err}"));
                }
                Some(src)
            }
            Err(err) => {
                telemetry.set_error(format!("BGM ロード失敗: {err}"));
                None
            }
        },
        None => None,
    };

    let mut stream = if config.file_only {
        None
    } else {
        match AudioOutputStream::create(&config.output_options) {
            Ok(s) => Some(s),
            Err(err) => {
                telemetry.set_error(format!("出力ストリームを開けません: {err}"));
                telemetry.set_running(false);
                telemetry.set_ready(true);
                return;
            }
        }
    };

    let initial_recorder = match config.initial_recording.as_ref() {
        Some(spec) => match MasterStreamRecorder::open(
            Path::new(&spec.path),
            config.master.sample_rate,
            config.master.channels,
            &spec.codec,
            &config.quota,
        ) {
            Ok(rec) => {
                publish_rec_state(true, 0, Some(spec.path.clone()), &telemetry, &meter);
                Some(rec)
            }
            Err(err) => {
                if let Some(s) = stream.as_mut() {
                    s.close();
                }
                telemetry.set_error(format!("録音ファイルを開けません ({}): {err}", spec.path));
                telemetry.set_running(false);
                telemetry.set_ready(true);
                return;
            }
        },
        None => None,
    };

    let capture_bus = match config.capture_options.as_ref() {
        Some(cap_opts) => {
            match CaptureBus::open(
                cap_opts,
                config.memory_input_freq_hz,
                config.initial_mic_enabled,
            ) {
                Ok(bus) => Some(bus),
                Err(err) => {
                    drop(initial_recorder);
                    if let Some(s) = stream.as_mut() {
                        s.close();
                    }
                    telemetry.set_error(format!("入力ストリームを開けません: {err}"));
                    telemetry.set_running(false);
                    telemetry.set_ready(true);
                    return;
                }
            }
        }
        None => None,
    };

    if let Some(s) = stream.as_ref() {
        telemetry.set_stream_info(
            s.active_backend(),
            s.active_target(),
            s.effective_share_mode(),
            s.active_device_name().map(String::from),
        );
    } else {
        let dev_name = initial_recorder.as_ref().map(|r| String::from(r.path()));
        telemetry.set_stream_info(
            ActiveBackend::Null,
            OutputTarget::Null,
            ShareMode::Shared,
            dev_name,
        );
    }

    let mut synth = SynthBus::new(config.master);
    let init_tempo = clamp_tempo(config.initial_tempo);
    synth.set_tempo(init_tempo);
    for (idx, opt_clip) in config.initial_slots.iter().enumerate() {
        if let Some(clip) = opt_clip {
            synth.register_slot(idx, clip.clone());
        }
    }
    if let Some((clip, loop_enabled)) = config.initial_synth_track.as_ref() {
        synth.set_track(clip.clone(), *loop_enabled);
    }

    let mut state = WorkerState {
        master_vol: clamp_vol(config.initial_master_vol),
        bgm_vol: clamp_vol(config.initial_bgm_vol),
        bgm_pan: clamp_pan(config.initial_bgm_pan),
        bgm_muted: config.initial_bgm_muted,
        mic_enabled: config.initial_mic_enabled,
        mic_vol: clamp_vol(config.initial_mic_vol),
        mic_pan: clamp_pan(config.initial_mic_pan),
        mic_muted: config.initial_mic_muted,
        synth_vol: clamp_vol(config.initial_synth_vol),
        synth_pan: clamp_pan(config.initial_synth_pan),
        synth_muted: config.initial_synth_muted,
        tempo: init_tempo,
        paused: false,
        stop: false,
        total_written_frames: 0,
        bgm: initial_bgm,
        capture: capture_bus,
        synth,
        recorder: initial_recorder,
    };

    publish_bgm_telemetry(state.bgm.as_ref(), &telemetry);
    publish_capture_telemetry(&state, &telemetry);
    telemetry.update_synth_stats(state.synth.active_voice_count());
    telemetry.set_ready(true);

    let channels = config.master.channels as usize;
    let chunk_samples = WORKER_CHUNK_FRAMES.saturating_mul(channels);
    let mut mix_buf = vec![f32::from_bits(0); chunk_samples];
    let mut bgm_buf = vec![f32::from_bits(0); chunk_samples];
    let mut mic_buf = vec![f32::from_bits(0); chunk_samples];
    let mut synth_buf = vec![f32::from_bits(0); chunk_samples];
    let mut limiter = MasterLimiter::new(MasterLimiterConfig::new(), config.master.sample_rate);

    while !ShutdownSignal::is_requested() && !telemetry.is_stop_requested() && !state.stop {
        for cmd in queue.drain() {
            apply_command(
                cmd,
                &mut state,
                stream.as_mut(),
                &config,
                &telemetry,
                &meter,
            );
            if state.stop {
                break;
            }
        }
        if state.stop || telemetry.is_stop_requested() || ShutdownSignal::is_requested() {
            break;
        }

        if state.paused {
            let (underrun, fill) = match stream.as_ref() {
                Some(s) => (s.underrun_frames(), s.buffer_fill_ratio()),
                None => (0, 0.0f32),
            };
            telemetry.update_stream_stats(state.total_written_frames, underrun, fill);
            publish_capture_telemetry(&state, &telemetry);
            sleep_ms(5);
            continue;
        }

        if let Some(s) = stream.as_ref()
            && s.active_target() == OutputTarget::Hardware
            && s.available_write_frames() < WORKER_CHUNK_FRAMES
        {
            sleep_ms(2);
            continue;
        }

        clear_slice(&mut mix_buf);

        let bgm_level = if let Some(bgm) = state.bgm.as_mut() {
            clear_slice(&mut bgm_buf);
            let _ = bgm.render_chunk(&mut bgm_buf);
            let bgm_gain = if state.bgm_muted {
                f32::from_bits(0)
            } else {
                state.bgm_vol
            };
            add_bus_with_gain_and_pan(&mut mix_buf, &bgm_buf, channels, bgm_gain, state.bgm_pan);
            compute_bus_levels(&bgm_buf, channels, bgm_gain)
        } else {
            BusLevelRaw::zero()
        };

        let mic_level = if let Some(cap) = state.capture.as_mut() {
            clear_slice(&mut mic_buf);
            let _ = cap.render_chunk(&mut mic_buf);
            let mic_gain = if state.mic_muted {
                f32::from_bits(0)
            } else {
                state.mic_vol
            };
            add_bus_with_gain_and_pan(&mut mix_buf, &mic_buf, channels, mic_gain, state.mic_pan);
            compute_bus_levels(&mic_buf, channels, mic_gain)
        } else {
            BusLevelRaw::zero()
        };

        let synth_level = if state.synth.is_track_active() || state.synth.active_voice_count() > 0 {
            clear_slice(&mut synth_buf);
            let _ = state.synth.render_chunk(&mut synth_buf);
            let synth_gain = if state.synth_muted {
                f32::from_bits(0)
            } else {
                state.synth_vol
            };
            add_bus_with_gain_and_pan(
                &mut mix_buf,
                &synth_buf,
                channels,
                synth_gain,
                state.synth_pan,
            );
            compute_bus_levels(&synth_buf, channels, synth_gain)
        } else {
            BusLevelRaw::zero()
        };

        let (min_gr, added_clips) =
            apply_master_stage(&mut mix_buf, channels, state.master_vol, &mut limiter);
        let master_level = compute_bus_levels(&mix_buf, channels, 1.0f32);
        meter.update_bus(METER_BUS_BGM, bgm_level);
        meter.update_bus(METER_BUS_MIC, mic_level);
        meter.update_bus(METER_BUS_SYNTH, synth_level);
        meter.update_bus(METER_BUS_MASTER, master_level);
        meter.update_limiter_and_clips(min_gr, added_clips);

        let written = if let Some(s) = stream.as_mut() {
            let n = match s.write_frames_f32(&mix_buf) {
                Ok(n) => n,
                Err(err) => {
                    telemetry.set_error(format!("出力書き込みエラー: {err}"));
                    break;
                }
            };
            if s.active_target() != OutputTarget::Hardware {
                let _ = s.pump_device_frames(n);
                if s.active_target() == OutputTarget::Memory {
                    let captured = s.take_captured_device_samples();
                    if !captured.is_empty() {
                        capture_out.append(&captured);
                    }
                }
            }
            if let Some(rec) = state.recorder.as_mut() {
                let rec_samples = n.saturating_mul(channels);
                if let Some(slice) = mix_buf.get(..rec_samples) {
                    if let Err(err) = rec.write_frames_f32(slice) {
                        telemetry.set_error(format!("録音書き込みエラー: {err}"));
                        let _ = finalize_active_recorder(&mut state, &telemetry, &meter);
                    } else {
                        let rf = rec.written_frames();
                        telemetry.set_recording_frames(rf);
                        meter.set_recording_frames(rf);
                    }
                }
            }
            n
        } else if let Some(rec) = state.recorder.as_mut() {
            match rec.write_frames_f32(&mix_buf) {
                Ok(n) => {
                    let rf = rec.written_frames();
                    telemetry.set_recording_frames(rf);
                    meter.set_recording_frames(rf);
                    n
                }
                Err(err) => {
                    telemetry.set_error(format!("ファイル出力エラー: {err}"));
                    break;
                }
            }
        } else {
            WORKER_CHUNK_FRAMES
        };

        state.total_written_frames = state.total_written_frames.saturating_add(written as u64);
        let (underrun, fill) = match stream.as_ref() {
            Some(s) => (s.underrun_frames(), s.buffer_fill_ratio()),
            None => (0, 0.0f32),
        };
        telemetry.update_stream_stats(state.total_written_frames, underrun, fill);
        publish_bgm_telemetry(state.bgm.as_ref(), &telemetry);
        publish_capture_telemetry(&state, &telemetry);
        telemetry.update_synth_stats(state.synth.active_voice_count());
        let is_hardware = stream
            .as_ref()
            .is_some_and(|s| s.active_target() == OutputTarget::Hardware);
        if is_hardware {
            // 実機出力時は空きがある限り休止せず連続充填し、先頭の空き判定で休止する
            if written == 0 {
                sleep_ms(2);
            }
        } else {
            sleep_ms(1);
        }
    }

    let _ = finalize_active_recorder(&mut state, &telemetry, &meter);
    if let Some(cap) = state.capture.as_mut() {
        cap.close();
    }
    if let Some(s) = stream.as_mut() {
        s.close();
    }
    telemetry.set_paused(false);
    telemetry.set_running(false);
}
