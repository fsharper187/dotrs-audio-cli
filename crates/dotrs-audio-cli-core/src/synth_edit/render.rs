use alloc::format;
use alloc::vec;
use alloc::vec::Vec;
use dotrs::System::MathF;
use dotrs_audio::{
    AdsrConfig, AudioQuota, BiquadConfig, BiquadFilter, BiquadMode, ChipEnvelope,
    ChiptuneSequencer, ChiptuneSynth, EnvelopeCurve, GateLength, Lfo, LfoConfig, LfoWaveform,
    MasterLimiter, MasterLimiterConfig, MixMode, PanLaw, Pitch, SequencerLoopMode, SfxGenerator,
    SoftClipMode, SynthPatch, SynthSequencer, SynthVoice, TrackTarget, encode_dpcm_1bit,
    parse_mml_song, quota_to_sequencer_quota, sanitize_samples_f32, semitones_to_freq_ratio,
    stereo_pan_gains,
};

use crate::error::{CliError, CliErrorKind, CliResult};
use crate::synth_edit::ast::{
    MAX_SYNTH_DURATION_SECS, MmlVoiceSpec, NesVoiceSpec, OscVoiceSpec, RenderedClip, SfxVoiceSpec,
    SynthProject, VoiceEnvMod, VoiceFilterMod, VoiceLfoKind, VoiceLfoMod, VoicePlacement,
    VoiceSourceSpec, VoiceSpec,
};

const MML_CHUNK_FRAMES: usize = 512;
const Q32_ONE: u64 = 1u64 << 32;
const DPCM_REF_SAMPLES: usize = 256;
// マルチ小節 MML 楽曲が 30 秒で途中切断されないようプロジェクト全体ミックス上限を 120 秒とする
const MAX_PROJECT_RENDER_SECS: f32 = 120.0;

fn max_frames_for_rate(sample_rate: u32) -> usize {
    let by_duration = (sample_rate as u64).saturating_mul(MAX_PROJECT_RENDER_SECS as u64);
    by_duration.min(usize::MAX as u64) as usize
}

fn duration_to_frames(duration_secs: f32, sample_rate: u32) -> CliResult<usize> {
    if !duration_secs.is_finite() || duration_secs <= 0.0 {
        return Err(CliError::new(
            CliErrorKind::MnemonicSyntax,
            "ボイス長は正の有限値で指定してください",
        ));
    }
    let max_frames = max_frames_for_rate(sample_rate);
    let raw = MathF::round(duration_secs * (sample_rate as f32));
    if !raw.is_finite() || raw <= 0.0 {
        return Ok(1);
    }
    let frames = raw as u64;
    if frames > (max_frames as u64) {
        return Err(CliError::new(
            CliErrorKind::QuotaExceeded,
            format!("合成長が上限（{MAX_SYNTH_DURATION_SECS} 秒）を超えています"),
        ));
    }
    Ok(frames.max(1) as usize)
}

fn apply_patch_mods(
    mut patch: SynthPatch,
    duration_secs: f32,
    env_opt: Option<VoiceEnvMod>,
    flt_opt: Option<VoiceFilterMod>,
    lfos: &[VoiceLfoMod],
) -> SynthPatch {
    if let Some(env) = env_opt {
        let used = env.attack_secs + env.decay_secs + env.release_secs;
        let hold = if duration_secs > used {
            duration_secs - used
        } else {
            0.0
        };
        let adsr = AdsrConfig::new()
            .with_attack_secs(env.attack_secs)
            .with_decay_secs(env.decay_secs)
            .with_sustain_level(env.sustain_level)
            .with_release_secs(env.release_secs)
            .with_sustain_hold_secs(Some(hold))
            .with_curve(EnvelopeCurve::Linear);
        patch = patch.with_adsr(adsr);
    }
    if let Some(flt) = flt_opt {
        let cfg = BiquadConfig::new()
            .with_mode(flt.mode)
            .with_cutoff_hz(flt.cutoff_hz)
            .with_q(flt.q);
        patch = patch.with_filter_config(cfg);
    }

    let mut mod_cfg = patch.modulation();
    let mut pitch_env = patch.pitch_envelope();
    for lfo in lfos {
        let lfo_cfg = LfoConfig::new()
            .with_waveform(LfoWaveform::Sine)
            .with_rate_hz(lfo.rate_hz);
        match lfo.kind {
            VoiceLfoKind::Vibrato => {
                mod_cfg = mod_cfg.with_vibrato(lfo_cfg, lfo.depth);
            }
            VoiceLfoKind::Tremolo => {
                mod_cfg = mod_cfg.with_tremolo(lfo_cfg, lfo.depth);
            }
            VoiceLfoKind::Bend => {
                pitch_env = pitch_env
                    .with_start_semitones(0.0)
                    .with_end_semitones(lfo.depth)
                    .with_sweep_secs(duration_secs.max(0.01));
            }
        }
    }
    patch = patch
        .with_modulation(mod_cfg)
        .with_pitch_envelope(pitch_env);
    patch
}

fn render_synth_voice_stereo(
    patch: &SynthPatch,
    sample_rate: u32,
    target_frames: usize,
) -> CliResult<Vec<f32>> {
    let max_frames = max_frames_for_rate(sample_rate);
    let capped = target_frames.min(max_frames).max(1);
    let mut voice = SynthVoice::new(sample_rate);
    voice.trigger_oneshot(patch);
    let mut out = Vec::with_capacity(capped.saturating_mul(2));
    for _ in 0..capped {
        let s = voice.next_sample();
        out.push(s);
        out.push(s);
    }
    Ok(out)
}

fn render_osc_voice(spec: &OscVoiceSpec, voice_spec: &VoiceSpec, sr: u32) -> CliResult<Vec<f32>> {
    let frames = duration_to_frames(spec.duration_secs, sr)?;
    let adsr = AdsrConfig::new()
        .with_attack_secs(0.005)
        .with_decay_secs(0.04)
        .with_sustain_level(0.85)
        .with_release_secs(0.04)
        .with_sustain_hold_secs(Some((spec.duration_secs - 0.085).max(0.0)));
    let base = SynthPatch::new()
        .with_waveform(spec.kind.to_synth_waveform())
        .with_pulse_duty(spec.duty)
        .with_base_freq_hz(spec.freq_hz)
        .with_gain(spec.amp)
        .with_adsr(adsr);
    let patch = apply_patch_mods(
        base,
        spec.duration_secs,
        voice_spec.env,
        voice_spec.filter,
        &voice_spec.lfos,
    );
    render_synth_voice_stereo(&patch, sr, frames)
}

fn render_sfx_voice(spec: &SfxVoiceSpec, voice_spec: &VoiceSpec, sr: u32) -> CliResult<Vec<f32>> {
    let mut base = SfxGenerator::generate(spec.archetype, spec.seed);
    if let Some(hz) = spec.pitch_hz {
        base = base.with_base_freq_hz(hz);
    }
    let dur = spec.duration_secs.unwrap_or_else(|| {
        let a = base.adsr();
        (a.attack_secs()
            + a.decay_secs()
            + a.sustain_hold_secs().unwrap_or(0.08)
            + a.release_secs())
        .clamp(0.02, MAX_SYNTH_DURATION_SECS)
    });
    let frames = duration_to_frames(dur, sr)?;
    if spec.duration_secs.is_some() && voice_spec.env.is_none() {
        let a = base.adsr();
        let used = a.attack_secs() + a.decay_secs() + a.release_secs();
        let hold = if dur > used { dur - used } else { 0.0 };
        base = base.with_adsr(a.with_sustain_hold_secs(Some(hold)));
    }
    let patch = apply_patch_mods(
        base,
        dur,
        voice_spec.env,
        voice_spec.filter,
        &voice_spec.lfos,
    );
    render_synth_voice_stereo(&patch, sr, frames)
}

fn build_deterministic_dpcm_bytes(initial_level: u8) -> CliResult<Vec<u8>> {
    let mut ref_wave = Vec::with_capacity(DPCM_REF_SAMPLES);
    for i in 0..DPCM_REF_SAMPLES {
        let phase = (i as f32) / (DPCM_REF_SAMPLES as f32);
        let s = MathF::sin(phase * core::f32::consts::TAU * 2.0) * 0.75;
        ref_wave.push(s);
    }
    Ok(encode_dpcm_1bit(
        &ref_wave,
        initial_level,
        DPCM_REF_SAMPLES / 8,
    )?)
}

fn chip_envelope_from_mod(env_opt: Option<VoiceEnvMod>, fallback_dur: f32) -> ChipEnvelope {
    if let Some(env) = env_opt {
        let decay_t = (env.attack_secs + env.decay_secs + env.release_secs).max(0.02);
        if env.sustain_level <= 0.01 {
            ChipEnvelope::decay(1.0, decay_t, false)
        } else {
            ChipEnvelope::decay_to_sustain(1.0, env.sustain_level, decay_t)
        }
    } else {
        ChipEnvelope::decay_to_sustain(1.0, 0.85, (fallback_dur * 0.25).max(0.02))
    }
}

fn apply_post_dsp_stereo(
    buf: &mut Vec<f32>,
    sr: u32,
    flt_opt: Option<VoiceFilterMod>,
    lfos: &[VoiceLfoMod],
) {
    if let Some(flt) = flt_opt
        && flt.mode != BiquadMode::Bypass
    {
        let cfg = BiquadConfig::new()
            .with_mode(flt.mode)
            .with_cutoff_hz(flt.cutoff_hz)
            .with_q(flt.q);
        let mut flt_l = BiquadFilter::new(cfg, sr);
        let mut flt_r = BiquadFilter::new(cfg, sr);
        for frame in buf.chunks_exact_mut(2) {
            if let Some(l) = frame.first_mut() {
                *l = flt_l.process_sample(*l);
            }
            if let Some(r) = frame.get_mut(1) {
                *r = flt_r.process_sample(*r);
            }
        }
    }

    for lfo_mod in lfos {
        if lfo_mod.depth <= 0.0 {
            continue;
        }
        match lfo_mod.kind {
            VoiceLfoKind::Tremolo => {
                let mut lfo = Lfo::new(
                    LfoConfig::new()
                        .with_waveform(LfoWaveform::Sine)
                        .with_rate_hz(lfo_mod.rate_hz),
                    sr,
                );
                for frame in buf.chunks_exact_mut(2) {
                    let g = (1.0 - lfo_mod.depth * lfo.next_unipolar()).clamp(0.0, 1.0);
                    if let Some(l) = frame.first_mut() {
                        *l *= g;
                    }
                    if let Some(r) = frame.get_mut(1) {
                        *r *= g;
                    }
                }
            }
            VoiceLfoKind::Vibrato | VoiceLfoKind::Bend => {
                let total_frames = buf.len() / 2;
                if total_frames < 2 {
                    continue;
                }
                let mut lfo = Lfo::new(
                    LfoConfig::new()
                        .with_waveform(LfoWaveform::Sine)
                        .with_rate_hz(lfo_mod.rate_hz),
                    sr,
                );
                let mut dst = Vec::with_capacity(buf.len());
                let mut pos = 0.0f64;
                let max_pos = total_frames.saturating_sub(1) as f64;
                for frame_idx in 0..total_frames {
                    let semis = match lfo_mod.kind {
                        VoiceLfoKind::Vibrato => lfo.next_bipolar() * lfo_mod.depth,
                        VoiceLfoKind::Bend => {
                            let t = (frame_idx as f32) / (total_frames.max(1) as f32);
                            lfo_mod.depth * t
                        }
                        VoiceLfoKind::Tremolo => 0.0,
                    };
                    let ratio = semitones_to_freq_ratio(semis) as f64;
                    let idx0 = (pos as usize).min(total_frames.saturating_sub(1));
                    let idx1 = idx0.saturating_add(1).min(total_frames.saturating_sub(1));
                    let frac = (pos - (idx0 as f64)) as f32;
                    let l0 = buf.get(idx0.saturating_mul(2)).copied().unwrap_or(0.0);
                    let r0 = buf
                        .get(idx0.saturating_mul(2).saturating_add(1))
                        .copied()
                        .unwrap_or(0.0);
                    let l1 = buf.get(idx1.saturating_mul(2)).copied().unwrap_or(0.0);
                    let r1 = buf
                        .get(idx1.saturating_mul(2).saturating_add(1))
                        .copied()
                        .unwrap_or(0.0);
                    dst.push(l0 + (l1 - l0) * frac);
                    dst.push(r0 + (r1 - r0) * frac);
                    pos = (pos + ratio).clamp(0.0, max_pos);
                }
                *buf = dst;
            }
        }
    }
}

fn render_nes_voice(
    spec: &NesVoiceSpec,
    voice_spec: &VoiceSpec,
    sr: u32,
    mix_mode: MixMode,
) -> CliResult<Vec<f32>> {
    let mut chip = ChiptuneSynth::create(sr, 2)?;
    chip.set_mix_mode(mix_mode);

    let frames = match *spec {
        NesVoiceSpec::Pulse {
            freq_hz,
            duration_secs,
            duty,
            sweep,
        } => {
            let f = duration_to_frames(duration_secs, sr)?;
            let p1 = chip.pulse1_mut();
            p1.set_duty(duty);
            p1.set_envelope(chip_envelope_from_mod(voice_spec.env, duration_secs));
            p1.set_sweep(sweep);
            p1.note_on(Pitch::hz(freq_hz), GateLength::Seconds(duration_secs))?;
            f
        }
        NesVoiceSpec::Tri {
            freq_hz,
            duration_secs,
        } => {
            let f = duration_to_frames(duration_secs, sr)?;
            let tri = chip.triangle_mut();
            if voice_spec.env.is_some() {
                tri.set_envelope(chip_envelope_from_mod(voice_spec.env, duration_secs));
            }
            tri.note_on(Pitch::hz(freq_hz), GateLength::Seconds(duration_secs))?;
            f
        }
        NesVoiceSpec::Noise {
            period_index,
            duration_secs,
            mode,
        } => {
            let f = duration_to_frames(duration_secs, sr)?;
            let ns = chip.noise_mut();
            ns.set_mode(mode);
            ns.set_envelope(chip_envelope_from_mod(voice_spec.env, duration_secs));
            ns.trigger_preset(period_index, GateLength::Seconds(duration_secs))?;
            f
        }
        NesVoiceSpec::Dpcm {
            rate_index,
            duration_secs,
            initial_level,
            loop_enabled,
        } => {
            let f = duration_to_frames(duration_secs, sr)?;
            let dpcm_bytes = build_deterministic_dpcm_bytes(initial_level)?;
            chip.dpcm_mut()
                .play_preset(&dpcm_bytes, rate_index, initial_level, loop_enabled)?;
            f
        }
    };

    let mut out = vec![0.0f32; frames.saturating_mul(2)];
    let _ = chip.render_frames_f32(&mut out)?;
    apply_post_dsp_stereo(&mut out, sr, voice_spec.filter, &voice_spec.lfos);
    Ok(out)
}

fn mml_target_header(target: TrackTarget) -> &'static str {
    match target {
        TrackTarget::ChiptunePulse1 => "P1",
        TrackTarget::ChiptunePulse2 => "P2",
        TrackTarget::ChiptuneTriangle => "TRI",
        TrackTarget::ChiptuneNoise => "NOISE",
        TrackTarget::ChiptuneDpcm => "DPCM",
        TrackTarget::SynthSlot(0) => "S1",
        TrackTarget::SynthSlot(1) => "S2",
        TrackTarget::SynthSlot(2) => "S3",
        TrackTarget::SynthSlot(3) => "S4",
        TrackTarget::SynthSlot(4) => "S5",
        TrackTarget::SynthSlot(5) => "S6",
        TrackTarget::SynthSlot(6) => "S7",
        TrackTarget::SynthSlot(_) => "S8",
    }
}

fn render_mml_voice(
    spec: &MmlVoiceSpec,
    voice_spec: &VoiceSpec,
    sr: u32,
    quota: &AudioQuota,
) -> CliResult<Vec<f32>> {
    let seq_quota = quota_to_sequencer_quota(quota);
    // 先頭の t<BPM> / @tempo / @ppqn を欠落させないため parse_mml_song 経由で構築する
    let full_mml = format!("{}: {}", mml_target_header(spec.target), spec.body);
    let score = parse_mml_song(&full_mml, &seq_quota)?;
    let max_frames = max_frames_for_rate(sr);
    let mut out = Vec::new();
    let mut scratch = [0.0f32; MML_CHUNK_FRAMES * 2];
    let mut rendered_frames = 0usize;

    if spec.target.is_chiptune() {
        let mut seq = ChiptuneSequencer::create(score, sr, SequencerLoopMode::OneShot)?;
        while !seq.is_finished() && rendered_frames < max_frames {
            let remain = max_frames
                .saturating_sub(rendered_frames)
                .min(MML_CHUNK_FRAMES);
            let Some(slice) = scratch.get_mut(..remain.saturating_mul(2)) else {
                break;
            };
            let n = seq.render_stereo(slice);
            if n == 0 {
                break;
            }
            if let Some(valid) = slice.get(..n.saturating_mul(2)) {
                out.extend_from_slice(valid);
            }
            rendered_frames = rendered_frames.saturating_add(n);
        }
    } else {
        let mut seq = SynthSequencer::create(score, sr, SequencerLoopMode::OneShot)?;
        while !seq.is_finished() && rendered_frames < max_frames {
            let remain = max_frames
                .saturating_sub(rendered_frames)
                .min(MML_CHUNK_FRAMES);
            let Some(slice) = scratch.get_mut(..remain.saturating_mul(2)) else {
                break;
            };
            let n = seq.render_stereo(slice);
            if n == 0 {
                break;
            }
            if let Some(valid) = slice.get(..n.saturating_mul(2)) {
                out.extend_from_slice(valid);
            }
            rendered_frames = rendered_frames.saturating_add(n);
        }
    }

    if out.is_empty() {
        out.push(0.0);
        out.push(0.0);
    }
    apply_post_dsp_stereo(&mut out, sr, voice_spec.filter, &voice_spec.lfos);
    Ok(out)
}

fn render_single_voice_stereo(
    voice: &VoiceSpec,
    sr: u32,
    mix_mode: MixMode,
    quota: &AudioQuota,
) -> CliResult<Vec<f32>> {
    match &voice.source {
        VoiceSourceSpec::Osc(osc) => render_osc_voice(osc, voice, sr),
        VoiceSourceSpec::Nes(nes) => render_nes_voice(nes, voice, sr, mix_mode),
        VoiceSourceSpec::Sfx(sfx) => render_sfx_voice(sfx, voice, sr),
        VoiceSourceSpec::Mml(mml) => render_mml_voice(mml, voice, sr, quota),
    }
}

fn resample_stereo_q32(src: &[f32], pitch: f32, max_frames: usize) -> CliResult<Vec<f32>> {
    if (pitch - 1.0).abs() <= 1.0e-6 {
        return Ok(src.to_vec());
    }
    let src_frames = src.len() / 2;
    if src_frames == 0 {
        return Ok(Vec::new());
    }
    let step_q32 = MathF::round(pitch.clamp(0.25, 4.0) * (Q32_ONE as f32)) as u64;
    let step_safe = step_q32.max(1);
    let est_frames = (((src_frames as u64).saturating_mul(Q32_ONE)) / step_safe) as usize;
    let out_frames = est_frames.max(1);
    if out_frames > max_frames {
        return Err(CliError::new(
            CliErrorKind::QuotaExceeded,
            "ピッチ変換後のフレーム数がクォータ上限を超過しました",
        ));
    }
    let mut out = Vec::with_capacity(out_frames.saturating_mul(2));
    let mut pos_q32 = 0u64;
    let last_idx = src_frames.saturating_sub(1);
    for _ in 0..out_frames {
        let idx0 = ((pos_q32 >> 32) as usize).min(last_idx);
        let idx1 = idx0.saturating_add(1).min(last_idx);
        let frac = ((pos_q32 & 0xFFFF_FFFF) as f32) * (1.0 / (Q32_ONE as f32));
        let l0 = src.get(idx0.saturating_mul(2)).copied().unwrap_or(0.0);
        let r0 = src
            .get(idx0.saturating_mul(2).saturating_add(1))
            .copied()
            .unwrap_or(0.0);
        let l1 = src.get(idx1.saturating_mul(2)).copied().unwrap_or(0.0);
        let r1 = src
            .get(idx1.saturating_mul(2).saturating_add(1))
            .copied()
            .unwrap_or(0.0);
        out.push(l0 + (l1 - l0) * frac);
        out.push(r0 + (r1 - r0) * frac);
        pos_q32 = pos_q32.saturating_add(step_safe);
    }
    Ok(out)
}

fn finalize_clip_from_stereo(
    mut stereo: Vec<f32>,
    sr: u32,
    channels: u16,
    master_gain: f32,
    label: alloc::string::String,
) -> RenderedClip {
    let mut limiter = MasterLimiter::new(MasterLimiterConfig::new(), sr);
    for frame in stereo.chunks_exact_mut(2) {
        let l_in = frame.first().copied().unwrap_or(0.0) * master_gain;
        let r_in = frame.get(1).copied().unwrap_or(0.0) * master_gain;
        let (l_out, r_out) = limiter.process_frame(l_in, r_in, SoftClipMode::PolynomialCubic);
        if let Some(dst_l) = frame.first_mut() {
            *dst_l = l_out;
        }
        if let Some(dst_r) = frame.get_mut(1) {
            *dst_r = r_out;
        }
    }
    sanitize_samples_f32(&mut stereo);

    let frames = stereo.len() / 2;
    let samples = if channels == 1 {
        let mut mono = Vec::with_capacity(frames);
        for frame in stereo.chunks_exact(2) {
            let l = frame.first().copied().unwrap_or(0.0);
            let r = frame.get(1).copied().unwrap_or(0.0);
            mono.push(((l + r) * 0.5).clamp(-1.0, 1.0));
        }
        mono
    } else {
        stereo
    };

    RenderedClip {
        samples,
        sample_rate: sr,
        channels,
        frames,
        label,
    }
}

/// プロジェクト内の各ボイスを個別クリップへ分割レンダリングします。
pub fn render_project_split(
    project: &SynthProject,
    quota: &AudioQuota,
) -> CliResult<Vec<RenderedClip>> {
    if project.voices.is_empty() {
        return Err(CliError::new(
            CliErrorKind::InvalidState,
            "レンダリング対象のボイスが定義されていません",
        ));
    }
    let cfg = project.config;
    let max_frames = max_frames_for_rate(cfg.sample_rate);
    let mut clips = Vec::with_capacity(project.voices.len());

    for (idx, voice) in project.voices.iter().enumerate() {
        let raw_stereo = render_single_voice_stereo(voice, cfg.sample_rate, cfg.mix_mode, quota)?;
        let mut stereo = resample_stereo_q32(&raw_stereo, voice.mix.pitch, max_frames)?;
        let (gl, gr) = stereo_pan_gains(voice.mix.pan, PanLaw::ConstantPower);
        let vol = voice.mix.vol;
        for frame in stereo.chunks_exact_mut(2) {
            let l = frame.first().copied().unwrap_or(0.0);
            let r = frame.get(1).copied().unwrap_or(0.0);
            let mono = (l + r) * 0.5 * vol;
            if let Some(dst_l) = frame.first_mut() {
                *dst_l = mono * gl;
            }
            if let Some(dst_r) = frame.get_mut(1) {
                *dst_r = mono * gr;
            }
        }
        let label = format!(
            "voice_{:02}_{}",
            idx.saturating_add(1),
            voice.source.kind_label()
        );
        clips.push(finalize_clip_from_stereo(
            stereo,
            cfg.sample_rate,
            cfg.channels,
            cfg.master,
            label,
        ));
    }
    Ok(clips)
}

/// プロジェクト内の全ボイスを配置・パン・リミッタ統合して単一クリップへ合成します。
pub fn render_project_mixed(project: &SynthProject, quota: &AudioQuota) -> CliResult<RenderedClip> {
    if project.voices.is_empty() {
        return Err(CliError::new(
            CliErrorKind::InvalidState,
            "レンダリング対象のボイスが定義されていません",
        ));
    }
    let cfg = project.config;
    let max_frames = max_frames_for_rate(cfg.sample_rate);
    let mut placements: Vec<(usize, Vec<f32>, f32, f32, f32)> =
        Vec::with_capacity(project.voices.len());
    let mut prev_end_frame = 0usize;
    let mut total_frames = 0usize;

    for voice in &project.voices {
        let raw_stereo = render_single_voice_stereo(voice, cfg.sample_rate, cfg.mix_mode, quota)?;
        let resampled = resample_stereo_q32(&raw_stereo, voice.mix.pitch, max_frames)?;
        let v_frames = resampled.len() / 2;
        let start_frame = match voice.mix.placement {
            VoicePlacement::AtSecs(secs) => {
                let raw = MathF::round(secs.max(0.0) * (cfg.sample_rate as f32));
                if !raw.is_finite() || raw < 0.0 {
                    0
                } else {
                    raw as usize
                }
            }
            VoicePlacement::AfterPrevious => prev_end_frame,
        };
        let end_frame = start_frame.checked_add(v_frames).ok_or_else(|| {
            CliError::new(
                CliErrorKind::QuotaExceeded,
                "配置後の総フレーム数がオーバーフローしました",
            )
        })?;
        if end_frame > max_frames {
            return Err(CliError::new(
                CliErrorKind::QuotaExceeded,
                format!("MIX: 配置後の総長が上限（{MAX_PROJECT_RENDER_SECS} 秒）を超過しました"),
            ));
        }
        prev_end_frame = end_frame;
        if end_frame > total_frames {
            total_frames = end_frame;
        }
        let (gl, gr) = stereo_pan_gains(voice.mix.pan, PanLaw::ConstantPower);
        placements.push((start_frame, resampled, voice.mix.vol, gl, gr));
    }

    let mut mix_buf = vec![0.0f32; total_frames.saturating_mul(2)];
    for (start_frame, buf, vol, gl, gr) in placements {
        for (i, frame) in buf.chunks_exact(2).enumerate() {
            let dst_frame = start_frame.saturating_add(i);
            let dst_base = dst_frame.saturating_mul(2);
            let l_src = frame.first().copied().unwrap_or(0.0);
            let r_src = frame.get(1).copied().unwrap_or(0.0);
            let mono = (l_src + r_src) * 0.5 * vol;
            if let Some(dst_l) = mix_buf.get_mut(dst_base) {
                *dst_l += mono * gl;
            }
            if let Some(dst_r) = mix_buf.get_mut(dst_base.saturating_add(1)) {
                *dst_r += mono * gr;
            }
        }
    }

    Ok(finalize_clip_from_stereo(
        mix_buf,
        cfg.sample_rate,
        cfg.channels,
        cfg.master,
        alloc::string::String::from("synth_mix"),
    ))
}
