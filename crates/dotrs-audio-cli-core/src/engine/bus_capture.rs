use alloc::vec;
use alloc::vec::Vec;
use dotrs::System::MathF;
use dotrs_audio::{AudioCaptureOptions, AudioCaptureStream, AudioError, sanitize_sample_f32};

use crate::error::CliResult;

/// `mic on/off` 切替時の線形デクリックランプ長（フレーム）です。
pub const MIC_RAMP_FRAMES: usize = 64;

/// 模擬メモリマイク入力のサイン波振幅です。
const MEMORY_MIC_AMPLITUDE: f32 = 0.5f32;

/// 事前確保バッファの最大フレーム数（1 サイクル単位）です。
const DEFAULT_SCRATCH_FRAMES: usize = 512;

/// `AudioCaptureStream` をラップし、ドレイン継続と 64f 脱クリック `mic on/off` を担う入力バスです。
pub struct CaptureBus {
    stream: AudioCaptureStream,
    sample_rate: u32,
    channels: u16,
    memory_freq_hz: Option<f32>,
    memory_phase: f64,
    mic_enabled: bool,
    current_gate: f32,
    inject_buf: Vec<f32>,
    read_buf: Vec<f32>,
}

impl CaptureBus {
    /// 指定オプションで録音ストリームを開き、入力バスを初期化します。
    pub fn open(
        options: &AudioCaptureOptions,
        memory_freq_hz: Option<f32>,
        initial_enabled: bool,
    ) -> CliResult<Self> {
        let stream = AudioCaptureStream::create(options)?;
        let app_fmt = stream.app_format();
        let sample_rate = app_fmt.sample_rate().max(1);
        let channels = app_fmt.channels().max(1);
        let init_len = DEFAULT_SCRATCH_FRAMES.saturating_mul(channels as usize);
        let init_gate = if initial_enabled {
            1.0f32
        } else {
            f32::from_bits(0)
        };
        let sanitized_freq = memory_freq_hz.map(|f| {
            if f.is_finite() && f > 0.0f32 {
                MathF::clamp(f, 1.0f32, 20_000.0f32)
            } else {
                440.0f32
            }
        });

        Ok(Self {
            stream,
            sample_rate,
            channels,
            memory_freq_hz: sanitized_freq,
            memory_phase: 0.0,
            mic_enabled: initial_enabled,
            current_gate: init_gate,
            inject_buf: vec![f32::from_bits(0); init_len],
            read_buf: vec![f32::from_bits(0); init_len],
        })
    }

    /// ライブ `mic on/off` の目標状態を更新します（64 フレームランプで遷移します）。
    pub fn set_enabled(&mut self, enabled: bool) {
        self.mic_enabled = enabled;
    }

    /// 現在の `mic` 有効フラグを返します。
    pub const fn is_enabled(&self) -> bool {
        self.mic_enabled
    }

    /// 録音ストリームを一時停止します。
    pub fn pause(&mut self) -> Result<(), AudioError> {
        self.stream.pause()
    }

    /// 録音ストリームを再開します。
    pub fn resume(&mut self) -> Result<(), AudioError> {
        self.stream.resume()
    }

    /// リングバッファの未読データを破棄します。
    pub fn clear_buffer(&mut self) {
        self.stream.clear_buffer();
    }

    /// 現在のリングバッファ占有率（`0.0..=1.0`）を返します。
    pub fn buffer_fill_ratio(&self) -> f32 {
        self.stream.buffer_fill_ratio()
    }

    /// 累積オーバーランフレーム数を返します。
    pub fn overrun_frames(&self) -> u64 {
        self.stream.overrun_frames()
    }

    /// デバイス側累積キャプチャフレーム数を返します。
    pub fn captured_device_frames(&self) -> u64 {
        self.stream.captured_device_frames()
    }

    /// アプリ側累積キャプチャフレーム数を返します。
    pub fn captured_app_frames(&self) -> u64 {
        self.stream.captured_app_frames()
    }

    /// 録音ストリームをクローズします。
    pub fn close(&mut self) {
        self.stream.close();
    }

    fn ensure_scratch_len(&mut self, sample_len: usize) {
        if self.inject_buf.len() < sample_len {
            self.inject_buf.resize(sample_len, f32::from_bits(0));
        }
        if self.read_buf.len() < sample_len {
            self.read_buf.resize(sample_len, f32::from_bits(0));
        }
    }

    fn pump_memory_sine(&mut self, frames: usize) {
        let Some(freq_hz) = self.memory_freq_hz else {
            return;
        };
        let ch = self.channels as usize;
        if ch == 0 || frames == 0 {
            return;
        }
        let sample_len = frames.saturating_mul(ch);
        let Some(gen_slice) = self.inject_buf.get_mut(..sample_len) else {
            return;
        };

        let phase_step = (freq_hz as f64) / (self.sample_rate as f64);
        let tau = core::f32::consts::TAU;
        let mut phase = self.memory_phase;

        for frame in gen_slice.chunks_exact_mut(ch) {
            let s = MathF::sin((phase as f32) * tau) * MEMORY_MIC_AMPLITUDE;
            for dst in frame.iter_mut() {
                *dst = s;
            }
            phase += phase_step;
            if phase >= 1.0 {
                phase -= (phase as u64) as f64;
            }
        }
        self.memory_phase = phase;

        let _ = self.stream.inject_memory_device_frames_f32(gen_slice);
        let _ = self.stream.pump_device_frames(frames);
    }

    /// 入力チャンクを描画します（`mic off` 中もドレインを継続し、64f ランプで脱クリックします）。
    pub fn render_chunk(&mut self, out_interleaved: &mut [f32]) -> usize {
        let ch = self.channels as usize;
        if ch == 0 || out_interleaved.is_empty() {
            return 0;
        }
        let frames = out_interleaved.len() / ch;
        let sample_len = frames.saturating_mul(ch);
        if sample_len == 0 {
            return 0;
        }

        self.ensure_scratch_len(sample_len);
        self.pump_memory_sine(frames);

        let read_frames = match self.read_buf.get_mut(..sample_len) {
            Some(dst) => {
                for s in dst.iter_mut() {
                    *s = f32::from_bits(0);
                }
                self.stream.read_frames_f32(dst).unwrap_or(0)
            }
            None => 0,
        };

        let target_gate = if self.mic_enabled {
            1.0f32
        } else {
            f32::from_bits(0)
        };
        let ramp_step = 1.0f32 / (MIC_RAMP_FRAMES as f32);
        let mut gate = self.current_gate;

        let Some(out_slice) = out_interleaved.get_mut(..sample_len) else {
            return 0;
        };
        let Some(src_slice) = self.read_buf.get(..sample_len) else {
            return 0;
        };

        for (frame_idx, (out_frame, src_frame)) in out_slice
            .chunks_exact_mut(ch)
            .zip(src_slice.chunks_exact(ch))
            .enumerate()
        {
            if gate < target_gate {
                gate = (gate + ramp_step).min(target_gate);
            } else if gate > target_gate {
                gate = (gate - ramp_step).max(target_gate);
            }

            if frame_idx < read_frames && gate > f32::from_bits(0) {
                for (dst, &src) in out_frame.iter_mut().zip(src_frame.iter()) {
                    *dst = sanitize_sample_f32(src * gate);
                }
            } else {
                for dst in out_frame.iter_mut() {
                    *dst = f32::from_bits(0);
                }
            }
        }

        self.current_gate = gate;
        read_frames
    }
}
