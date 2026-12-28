use alloc::boxed::Box;
use alloc::format;
use alloc::vec;
use alloc::vec::Vec;
use dotrs::System::MathF;
use dotrs_audio::{
    PanLaw, SfxArchetype, SfxGenerator, SynthVoice, map_frame_channels, sanitize_sample_f32,
    stereo_pan_gains,
};

use crate::engine::routing::MasterFormat;
use crate::error::{CliError, CliErrorKind, CliResult};
use crate::shell::command::FireTarget;
use crate::synth_edit::ast::RenderedClip;

/// ライブトリガー重ね撃ちの最大同時発音ボイス数です。
pub const MAX_SYNTH_POLY_VOICES: usize = 16;

/// 登録可能なシンセスロット数です。
pub const SYNTH_SLOT_COUNT: usize = 8;

const Q32_SHIFT: u32 = 32;
const Q32_SCALE: f64 = 4_294_967_296.0;
const Q32_FRAC_MASK: u64 = 0xFFFF_FFFF;

/// 大文字小文字非区別で内蔵 8 種 SE プリセット名と決定論シードを解決します。
pub fn parse_sfx_archetype(name: &str) -> Option<(SfxArchetype, u64)> {
    let lower = name.to_ascii_lowercase();
    match lower.as_str() {
        "blip" => Some((SfxArchetype::Blip, 0x1010_2020_3030_4041)),
        "chime" => Some((SfxArchetype::Chime, 0x1010_2020_3030_4042)),
        "sweep_up" => Some((SfxArchetype::SweepUp, 0x1010_2020_3030_4043)),
        "sweep_down" => Some((SfxArchetype::SweepDown, 0x1010_2020_3030_4044)),
        "laser" => Some((SfxArchetype::Laser, 0x1010_2020_3030_4045)),
        "impact" => Some((SfxArchetype::Impact, 0x1010_2020_3030_4046)),
        "noise_burst" => Some((SfxArchetype::NoiseBurst, 0x1010_2020_3030_4047)),
        "alert" => Some((SfxArchetype::Alert, 0x1010_2020_3030_4048)),
        _ => None,
    }
}

fn clamp_tempo(tempo: f32) -> f32 {
    if tempo.is_finite() {
        MathF::clamp(tempo, 0.25f32, 4.0f32)
    } else {
        1.0f32
    }
}

fn clamp_vol(vol: f32) -> f32 {
    if vol.is_finite() {
        MathF::clamp(vol, 0.0f32, 2.0f32)
    } else {
        1.0f32
    }
}

fn clamp_pan(pan: f32) -> f32 {
    if pan.is_finite() {
        MathF::clamp(pan, -1.0f32, 1.0f32)
    } else {
        0.0f32
    }
}

fn clamp_pitch_scale(scale: f32) -> f32 {
    if scale.is_finite() && scale > 0.0f32 {
        MathF::clamp(scale, 0.0625f32, 16.0f32)
    } else {
        1.0f32
    }
}

fn compute_step_q32(src_rate: u32, dst_rate: u32, rate_mult: f32) -> u64 {
    if src_rate == 0 || dst_rate == 0 {
        return 0;
    }
    let ratio = ((src_rate as f64) / (dst_rate as f64)) * (rate_mult as f64);
    if !ratio.is_finite() || ratio <= 0.0 {
        return 0;
    }
    let scaled = ratio * Q32_SCALE;
    if scaled >= (u64::MAX as f64) {
        u64::MAX
    } else {
        scaled as u64
    }
}

fn sample_clip_at(clip: &RenderedClip, frame: usize, ch: usize) -> f32 {
    let src_ch = clip.channels as usize;
    let idx = frame.saturating_mul(src_ch).saturating_add(ch);
    clip.samples.get(idx).copied().unwrap_or(f32::from_bits(0))
}

/// Q32.32 固定小数点位相＋線形補間による `RenderedClip` 再生状態マシンです。
struct ClipPlayer {
    clip: RenderedClip,
    phase_q32: u64,
    rate_mult: f32,
    loop_enabled: bool,
    active: bool,
    src_frame_buf: Vec<f32>,
    mapped_frame_buf: Vec<f32>,
}

impl ClipPlayer {
    fn new(clip: RenderedClip, master_channels: u16, rate_mult: f32, loop_enabled: bool) -> Self {
        let src_ch = (clip.channels as usize).max(1);
        let dst_ch = (master_channels as usize).max(1);
        let active = clip.frames > 0 && clip.sample_rate > 0 && clip.channels > 0;
        Self {
            clip,
            phase_q32: 0,
            rate_mult,
            loop_enabled,
            active,
            src_frame_buf: vec![f32::from_bits(0); src_ch],
            mapped_frame_buf: vec![f32::from_bits(0); dst_ch],
        }
    }

    fn next_frame(&mut self, master_rate: u32, tempo_mult: f32, out_frame: &mut [f32]) -> bool {
        if !self.active {
            return false;
        }
        let total_frames = self.clip.frames;
        let src_ch = self.clip.channels as usize;
        if total_frames == 0 || src_ch == 0 {
            self.active = false;
            return false;
        }

        let f0 = (self.phase_q32 >> Q32_SHIFT) as usize;
        if f0 >= total_frames {
            if self.loop_enabled {
                self.phase_q32 = 0;
            } else {
                self.active = false;
                return false;
            }
        }

        let cur_f0 = ((self.phase_q32 >> Q32_SHIFT) as usize).min(total_frames.saturating_sub(1));
        let cur_f1 = if cur_f0.saturating_add(1) < total_frames {
            cur_f0.saturating_add(1)
        } else if self.loop_enabled {
            0
        } else {
            cur_f0
        };
        let frac = ((self.phase_q32 & Q32_FRAC_MASK) as f64 / Q32_SCALE) as f32;

        for (c, dst) in self.src_frame_buf.iter_mut().enumerate().take(src_ch) {
            let s0 = sample_clip_at(&self.clip, cur_f0, c);
            let s1 = sample_clip_at(&self.clip, cur_f1, c);
            *dst = sanitize_sample_f32(s0 + (s1 - s0) * frac);
        }

        map_frame_channels(&self.src_frame_buf, &mut self.mapped_frame_buf);
        for (dst, &src) in out_frame.iter_mut().zip(self.mapped_frame_buf.iter()) {
            *dst = src;
        }

        let step = compute_step_q32(
            self.clip.sample_rate,
            master_rate,
            self.rate_mult * tempo_mult,
        );
        let next_phase = self.phase_q32.saturating_add(step);
        let limit_q32 = (total_frames as u64).saturating_mul(1u64 << Q32_SHIFT);
        if next_phase >= limit_q32 {
            if self.loop_enabled && limit_q32 > 0 {
                self.phase_q32 = next_phase % limit_q32;
            } else {
                self.phase_q32 = limit_q32;
                self.active = false;
            }
        } else {
            self.phase_q32 = next_phase;
        }
        true
    }
}

enum PolyVoiceKind {
    Empty,
    Clip(ClipPlayer),
    Sfx(Box<SynthVoice>),
}

struct PolyVoice {
    kind: PolyVoiceKind,
    started_order: u64,
    vol: f32,
    pan: f32,
}

impl PolyVoice {
    const fn empty() -> Self {
        Self {
            kind: PolyVoiceKind::Empty,
            started_order: 0,
            vol: 1.0f32,
            pan: 0.0f32,
        }
    }

    const fn is_active(&self) -> bool {
        !matches!(self.kind, PolyVoiceKind::Empty)
    }
}

fn add_scaled_panned_frame(dst: &mut [f32], src: &[f32], vol: f32, pan: f32) {
    let channels = dst.len();
    if channels == 0 {
        return;
    }
    if channels == 1 {
        if let (Some(d), Some(&s)) = (dst.first_mut(), src.first()) {
            *d += s * vol;
        }
        return;
    }
    let (pan_l, pan_r) = stereo_pan_gains(pan, PanLaw::ConstantPower);
    let gain_l = vol * pan_l;
    let gain_r = vol * pan_r;
    if let (Some(dl), Some(&sl)) = (dst.first_mut(), src.first()) {
        *dl += sl * gain_l;
    }
    if let (Some(dr), Some(&sr)) = (dst.get_mut(1), src.get(1)) {
        *dr += sr * gain_r;
    }
    for (d, &s) in dst.iter_mut().zip(src.iter()).skip(2) {
        *d += s * vol;
    }
}

/// 持続トラック再生＋16 ボイス重ね撃ちプール（8 スロット波形 & 8 種 SE）を統合する `SYNTH` バスです。
pub struct SynthBus {
    master: MasterFormat,
    tempo: f32,
    track: Option<ClipPlayer>,
    slots: [Option<RenderedClip>; SYNTH_SLOT_COUNT],
    voices: Vec<PolyVoice>,
    next_order: u64,
    frame_scratch: Vec<f32>,
}

impl SynthBus {
    /// 指定マスターフォーマットで空の `SYNTH` バスを構築します。
    pub fn new(master: MasterFormat) -> Self {
        let mut voices = Vec::with_capacity(MAX_SYNTH_POLY_VOICES);
        for _ in 0..MAX_SYNTH_POLY_VOICES {
            voices.push(PolyVoice::empty());
        }
        let ch = (master.channels as usize).max(1);
        Self {
            master,
            tempo: 1.0f32,
            track: None,
            slots: [None, None, None, None, None, None, None, None],
            voices,
            next_order: 1,
            frame_scratch: vec![f32::from_bits(0); ch],
        }
    }

    /// 再生テンポ倍率（`0.25..=4.0`）を更新します。
    pub fn set_tempo(&mut self, tempo: f32) {
        self.tempo = clamp_tempo(tempo);
    }

    /// 持続トラックを登録・差し替えます。
    pub fn set_track(&mut self, clip: RenderedClip, loop_enabled: bool) {
        let player = ClipPlayer::new(clip, self.master.channels, 1.0f32, loop_enabled);
        if player.active {
            self.track = Some(player);
        } else {
            self.track = None;
        }
    }

    /// 持続トラックをクリアします。
    pub fn clear_track(&mut self) {
        self.track = None;
    }

    /// 指定スロット番号（0 始まり `0..8`）に波形クリップを登録します。
    pub fn register_slot(&mut self, slot_index: usize, clip: RenderedClip) {
        if let Some(slot) = self.slots.get_mut(slot_index) {
            *slot = Some(clip);
        }
    }

    /// 持続トラックが再生中かを返します。
    pub fn is_track_active(&self) -> bool {
        self.track.as_ref().is_some_and(|t| t.active)
    }

    /// 現在アクティブな `fire` 重ね撃ちボイス数を返します。
    pub fn active_voice_count(&self) -> usize {
        self.voices.iter().filter(|v| v.is_active()).count()
    }

    fn alloc_voice_slot(&mut self) -> Option<&mut PolyVoice> {
        if let Some(idx) = self.voices.iter().position(|v| !v.is_active()) {
            return self.voices.get_mut(idx);
        }
        let mut oldest_idx = 0usize;
        let mut oldest_order = u64::MAX;
        for (idx, voice) in self.voices.iter().enumerate() {
            if voice.started_order < oldest_order {
                oldest_order = voice.started_order;
                oldest_idx = idx;
            }
        }
        self.voices.get_mut(oldest_idx)
    }

    /// 指定ターゲット（スロット `1..=8` または内蔵 SE プリセット）を 1 ボイス発音します。
    pub fn fire(
        &mut self,
        target: &FireTarget,
        vol: f32,
        pan: f32,
        pitch_scale: f32,
    ) -> CliResult<()> {
        let clamped_vol = clamp_vol(vol);
        let clamped_pan = clamp_pan(pan);
        let clamped_pitch = clamp_pitch_scale(pitch_scale);

        let kind = match target {
            FireTarget::Slot(slot_no) => {
                if !(1..=SYNTH_SLOT_COUNT).contains(slot_no) {
                    return Err(CliError::new(
                        CliErrorKind::InvalidArgs,
                        format!("スロット番号が範囲外です: {slot_no}"),
                    ));
                }
                let idx = slot_no.saturating_sub(1);
                let clip = self
                    .slots
                    .get(idx)
                    .and_then(Option::as_ref)
                    .cloned()
                    .ok_or_else(|| {
                        CliError::new(
                            CliErrorKind::InvalidState,
                            format!("スロット {slot_no} に波形が登録されていません"),
                        )
                    })?;
                let player = ClipPlayer::new(clip, self.master.channels, clamped_pitch, false);
                if !player.active {
                    return Err(CliError::new(
                        CliErrorKind::InvalidState,
                        format!("スロット {slot_no} の波形データが空です"),
                    ));
                }
                PolyVoiceKind::Clip(player)
            }
            FireTarget::Preset(name) => {
                let (archetype, seed) = parse_sfx_archetype(name).ok_or_else(|| {
                    CliError::new(
                        CliErrorKind::InvalidArgs,
                        format!("未知の SE プリセット名です: {name}"),
                    )
                })?;
                let patch = SfxGenerator::generate(archetype, seed);
                let mut voice = SynthVoice::new(self.master.sample_rate);
                voice.trigger_oneshot(&patch);
                voice.set_pitch_scale(clamped_pitch);
                PolyVoiceKind::Sfx(Box::new(voice))
            }
        };

        let order = self.next_order;
        self.next_order = self.next_order.saturating_add(1);
        if let Some(slot) = self.alloc_voice_slot() {
            slot.kind = kind;
            slot.started_order = order;
            slot.vol = clamped_vol;
            slot.pan = clamped_pan;
        }
        Ok(())
    }

    /// 持続トラックおよび全アクティブ重ね撃ちボイスを描画・加算します。
    pub fn render_chunk(&mut self, out_interleaved: &mut [f32]) -> usize {
        let ch = self.master.channels as usize;
        if ch == 0 || out_interleaved.is_empty() {
            return 0;
        }
        let frames = out_interleaved.len() / ch;
        let sample_len = frames.saturating_mul(ch);
        let Some(out_slice) = out_interleaved.get_mut(..sample_len) else {
            return 0;
        };
        for s in out_slice.iter_mut() {
            *s = f32::from_bits(0);
        }

        let master_rate = self.master.sample_rate;
        let tempo = self.tempo;
        let mut any_rendered = false;

        if let Some(track) = self.track.as_mut() {
            for dst_frame in out_slice.chunks_exact_mut(ch) {
                if track.next_frame(master_rate, tempo, &mut self.frame_scratch) {
                    for (d, &s) in dst_frame.iter_mut().zip(self.frame_scratch.iter()) {
                        *d += s;
                    }
                    any_rendered = true;
                } else {
                    break;
                }
            }
            if !track.active {
                self.track = None;
            }
        }

        for voice in self.voices.iter_mut() {
            if !voice.is_active() {
                continue;
            }
            let vol = voice.vol;
            let pan = voice.pan;
            let mut finished = false;

            for dst_frame in out_slice.chunks_exact_mut(ch) {
                let got = match &mut voice.kind {
                    PolyVoiceKind::Empty => false,
                    PolyVoiceKind::Clip(player) => {
                        player.next_frame(master_rate, 1.0f32, &mut self.frame_scratch)
                    }
                    PolyVoiceKind::Sfx(sfx) => {
                        if sfx.is_active() {
                            let s = sanitize_sample_f32(sfx.next_sample());
                            for d in self.frame_scratch.iter_mut() {
                                *d = s;
                            }
                            true
                        } else {
                            false
                        }
                    }
                };
                if got {
                    add_scaled_panned_frame(dst_frame, &self.frame_scratch, vol, pan);
                    any_rendered = true;
                } else {
                    finished = true;
                    break;
                }
            }

            let inactive_after = match &voice.kind {
                PolyVoiceKind::Empty => true,
                PolyVoiceKind::Clip(player) => !player.active,
                PolyVoiceKind::Sfx(sfx) => !sfx.is_active(),
            };
            if finished || inactive_after {
                voice.kind = PolyVoiceKind::Empty;
            }
        }

        if any_rendered { frames } else { 0 }
    }
}
