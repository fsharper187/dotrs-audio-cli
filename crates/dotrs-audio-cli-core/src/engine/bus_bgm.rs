use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use dotrs::System::IO::{File, Path, Read};
use dotrs::System::MathF;
use dotrs_audio::codec::{
    AudioDecoder, ContainerFormat, FileReader, FlacDecodeOptions, FlacDecoder, OggStreamCodec,
    OpusDecoder, SmfDecodeOptions, SmfDecoder, SmfTimbreProfile, VorbisDecoder,
    WavPackCorrectionDecoder, WavPackDecoder, open_decoder_from_file, probe_container,
    probe_ogg_file_with_quota, quota_to_codec_quota,
};
use dotrs_audio::{AudioQuota, StreamingResampler, map_frame_channels};

use crate::engine::control::BgmSpec;
use crate::engine::routing::MasterFormat;
use crate::error::{CliError, CliErrorKind, CliResult};
use crate::shell::command::MidiProfileArg;

const DECODE_BATCH_FRAMES: usize = 512;
const MAX_CONSECUTIVE_EMPTY_READS: u32 = 2;

fn read_prefix_header(path: Path<'_>) -> CliResult<([u8; 64], usize)> {
    let mut file = File::open(path).map_err(|err| {
        CliError::new(
            CliErrorKind::Io,
            format!("BGM ファイルを開けません: {} ({err})", path.as_str()),
        )
    })?;
    let mut buf = [0u8; 64];
    let mut filled = 0usize;
    while filled < buf.len() {
        let Some(dst) = buf.get_mut(filled..) else {
            break;
        };
        let n = file.read(dst)?;
        if n == 0 {
            break;
        }
        filled = filled.saturating_add(n);
    }
    Ok((buf, filled))
}

fn parse_ascii_u64(raw: &str) -> Option<u64> {
    let trimmed = raw.trim_ascii();
    if trimmed.is_empty() {
        return None;
    }
    let mut acc = 0u64;
    for &b in trimmed.as_bytes() {
        if !b.is_ascii_digit() {
            return None;
        }
        acc = acc.checked_mul(10)?.checked_add(u64::from(b - b'0'))?;
    }
    Some(acc)
}

fn parse_flac_loop_region(comments: &[String], total_frames: Option<u64>) -> Option<(u64, u64)> {
    let mut start: Option<u64> = None;
    let mut length: Option<u64> = None;
    let mut end: Option<u64> = None;

    for entry in comments {
        let Some(eq_pos) = entry.find('=') else {
            continue;
        };
        let Some(key) = entry.get(..eq_pos) else {
            continue;
        };
        let Some(val) = entry.get(eq_pos.saturating_add(1)..) else {
            continue;
        };
        let Some(num) = parse_ascii_u64(val) else {
            continue;
        };
        if (key.eq_ignore_ascii_case("LOOPSTART")
            || key.eq_ignore_ascii_case("LOOP_START")
            || key.eq_ignore_ascii_case("LOOPPOINT"))
            && start.is_none()
        {
            start = Some(num);
        } else if (key.eq_ignore_ascii_case("LOOPLENGTH")
            || key.eq_ignore_ascii_case("LOOP_LENGTH"))
            && length.is_none()
        {
            length = Some(num);
        } else if (key.eq_ignore_ascii_case("LOOPEND") || key.eq_ignore_ascii_case("LOOP_END"))
            && end.is_none()
        {
            end = Some(num);
        }
    }

    let start_frame = start?;
    let raw_end = match (end, length) {
        (Some(e), _) => e,
        (None, Some(len)) => start_frame.saturating_add(len),
        (None, None) => total_frames?,
    };
    let clamped_end = match total_frames {
        Some(total) => raw_end.min(total),
        None => raw_end,
    };
    if clamped_end <= start_frame {
        None
    } else {
        Some((start_frame, clamped_end))
    }
}

fn open_bgm_decoder(
    spec: &BgmSpec,
    master: MasterFormat,
    quota: &AudioQuota,
) -> CliResult<(Box<dyn AudioDecoder>, Option<(u64, u64)>)> {
    let path = Path::new(&spec.path);
    let (header_buf, filled) = read_prefix_header(path)?;
    let prefix = header_buf.get(..filled).unwrap_or(&[]);
    let container = probe_container(prefix);
    let cq = quota_to_codec_quota(quota);

    match container {
        ContainerFormat::Flac => {
            let opts = FlacDecodeOptions::new().with_quota(cq);
            let reader = FileReader::open(path)?;
            let dec = FlacDecoder::open_seekable(reader, &opts)?;
            let total = dec.stream_info().total_frames;
            let loop_region = dec
                .vorbis_comments()
                .and_then(|vc| parse_flac_loop_region(&vc.comments, total));
            Ok((Box::new(dec), loop_region))
        }
        ContainerFormat::Ogg => {
            let bos = probe_ogg_file_with_quota(path, quota)?;
            match bos.codec {
                OggStreamCodec::Vorbis => {
                    let reader = FileReader::open(path)?;
                    let dec = VorbisDecoder::open_with_quota(reader, cq)?;
                    let total = dec.total_frames().or(dec.stream_info().total_frames);
                    let loop_region = match (dec.loop_info(), total) {
                        (Some(li), Some(t)) => li.resolve_for_total_frames(t),
                        _ => None,
                    };
                    Ok((Box::new(dec), loop_region))
                }
                OggStreamCodec::Opus => {
                    let reader = FileReader::open(path)?;
                    let dec = OpusDecoder::open_with_quota(reader, cq)?;
                    let total = dec.total_frames().or(dec.stream_info().total_frames);
                    let loop_region = match (dec.loop_info(), total) {
                        (Some(li), Some(t)) => li.resolve_for_total_frames(t),
                        _ => None,
                    };
                    Ok((Box::new(dec), loop_region))
                }
                other => Err(CliError::new(
                    CliErrorKind::UnsupportedFormat,
                    format!("未対応の Ogg ストリーム形式です: {other:?}"),
                )),
            }
        }
        ContainerFormat::Smf => {
            let profile = match spec.midi_profile {
                MidiProfileArg::Gm => SmfTimbreProfile::GeneralSynth,
                MidiProfileArg::Nes => SmfTimbreProfile::ChiptuneNes,
            };
            let opts = SmfDecodeOptions::new()
                .with_sample_rate(master.sample_rate)
                .with_timbre_profile(profile)
                .with_quota(cq);
            let reader = FileReader::open(path)?;
            let dec = SmfDecoder::open_with_options(reader, &opts)?;
            let total = dec.total_frames();
            let li = dec.loop_info();
            let loop_region = if let Some(start) = li.loop_start_frame {
                let end = li.loop_end_frame.unwrap_or(total).min(total);
                if start < end {
                    Some((start, end))
                } else {
                    None
                }
            } else {
                None
            };
            Ok((Box::new(dec), loop_region))
        }
        ContainerFormat::WavPack => {
            let wvc_path = path.with_extension("wvc");
            if wvc_path.is_file() {
                let wv_reader = FileReader::open(path)?;
                let wvc_reader = FileReader::open(wvc_path.as_path())?;
                let dec = WavPackCorrectionDecoder::open(wv_reader, wvc_reader, &cq)?;
                Ok((Box::new(dec), None))
            } else {
                let reader = FileReader::open(path)?;
                let dec = WavPackDecoder::open(reader, &cq)?;
                Ok((Box::new(dec), None))
            }
        }
        _ => {
            let dec = open_decoder_from_file(path, &cq)?;
            Ok((dec, None))
        }
    }
}

fn sanitize_tempo(tempo: f32) -> f32 {
    if tempo.is_finite() {
        MathF::clamp(tempo, 0.25f32, 4.0f32)
    } else {
        1.0f32
    }
}

fn compute_effective_src_rate(src_rate: u32, tempo: f32, max_rate: u32) -> u32 {
    let scaled = (src_rate as f64) * (tempo as f64);
    let rounded = if scaled.is_finite() {
        (scaled + 0.5) as u64
    } else {
        u64::from(src_rate)
    };
    let upper = u64::from(max_rate.min(384_000));
    rounded.clamp(1_000, upper.max(1_000)) as u32
}

/// ワーカースレッド内部専用の BGM ストリーミング再生ソースです。
pub struct BgmSource {
    decoder: Box<dyn AudioDecoder>,
    src_rate: u32,
    src_channels: u16,
    master: MasterFormat,
    quota: AudioQuota,
    total_frames: Option<u64>,
    loop_enabled: bool,
    loop_region: Option<(u64, u64)>,
    completed_loops: u64,
    finished: bool,
    consecutive_empty_reads: u32,
    tempo: f32,
    resampler: Option<StreamingResampler>,
    src_chunk_buf: Vec<f32>,
    src_chunk_cursor: usize,
    src_chunk_frames: usize,
    src_frame_buf: Vec<f32>,
    mapped_frame_buf: Vec<f32>,
}

impl BgmSource {
    /// 指定仕様で BGM ファイルを開き、デコーダとリサンプラを準備します。
    pub fn open(spec: &BgmSpec, master: MasterFormat, quota: &AudioQuota) -> CliResult<Self> {
        let (decoder, loop_region) = open_bgm_decoder(spec, master, quota)?;
        let info = *decoder.stream_info();
        if info.channels == 0 || info.sample_rate == 0 {
            return Err(CliError::new(
                CliErrorKind::UnsupportedFormat,
                "BGM のサンプルレートまたはチャンネル数が不正です",
            ));
        }

        let resampler = if info.sample_rate != master.sample_rate {
            Some(StreamingResampler::create_with_quota(
                info.sample_rate,
                master.sample_rate,
                master.channels,
                quota,
            )?)
        } else {
            None
        };

        let src_ch = info.channels as usize;
        let master_ch = master.channels as usize;
        let chunk_samples = DECODE_BATCH_FRAMES.checked_mul(src_ch).ok_or_else(|| {
            CliError::new(CliErrorKind::QuotaExceeded, "バッファサイズが溢れました")
        })?;

        Ok(Self {
            decoder,
            src_rate: info.sample_rate,
            src_channels: info.channels,
            master,
            quota: *quota,
            total_frames: info.total_frames,
            loop_enabled: spec.loop_enabled,
            loop_region,
            completed_loops: 0,
            finished: false,
            consecutive_empty_reads: 0,
            tempo: 1.0f32,
            resampler,
            src_chunk_buf: vec![0.0f32; chunk_samples],
            src_chunk_cursor: 0,
            src_chunk_frames: 0,
            src_frame_buf: vec![0.0f32; src_ch],
            mapped_frame_buf: vec![0.0f32; master_ch],
        })
    }

    /// ソース側のサンプルレート（Hz）を返します。
    pub const fn src_sample_rate(&self) -> u32 {
        self.src_rate
    }

    /// ソース側のチャンネル数を返します。
    pub const fn src_channels(&self) -> u16 {
        self.src_channels
    }

    /// 総フレーム数（判明している場合）を返します。
    pub const fn total_frames(&self) -> Option<u64> {
        self.total_frames
    }

    /// 検出されたループ区間 `(start, end)` を返します。
    pub const fn loop_region(&self) -> Option<(u64, u64)> {
        self.loop_region
    }

    /// 完了したループ回数を返します。
    pub const fn completed_loops(&self) -> u64 {
        self.completed_loops
    }

    /// 非ループ再生で終端へ到達したかを返します。
    pub const fn is_finished(&self) -> bool {
        self.finished
    }

    /// 未消費のプリフェッチ分を差し引いた正確なソース再生位置（フレーム）を返します。
    pub fn position_frames(&self) -> u64 {
        let unread = self.src_chunk_frames.saturating_sub(self.src_chunk_cursor) as u64;
        self.decoder.position_frames().saturating_sub(unread)
    }

    /// 再生テンポ倍率（`0.25..=4.0`）を更新します。
    pub fn set_tempo(&mut self, tempo: f32) -> CliResult<()> {
        let clamped = sanitize_tempo(tempo);
        if (clamped - self.tempo).abs() <= f32::EPSILON {
            return Ok(());
        }
        self.tempo = clamped;
        let eff_rate =
            compute_effective_src_rate(self.src_rate, self.tempo, self.quota.max_sample_rate());
        if eff_rate == self.master.sample_rate {
            self.resampler = None;
        } else {
            self.resampler = Some(StreamingResampler::create_with_quota(
                eff_rate,
                self.master.sample_rate,
                self.master.channels,
                &self.quota,
            )?);
        }
        Ok(())
    }

    /// 指定のソースフレーム位置へシークします。
    pub fn seek_to_frame(&mut self, target_frame: u64) -> CliResult<u64> {
        let clamped = match self.total_frames {
            Some(total) if total > 0 => target_frame.min(total.saturating_sub(1)),
            _ => target_frame,
        };
        let actual = self.decoder.seek_to_frame(clamped)?;
        self.src_chunk_cursor = 0;
        self.src_chunk_frames = 0;
        self.finished = false;
        self.consecutive_empty_reads = 0;
        if let Some(rs) = self.resampler.as_mut() {
            rs.reset();
        }
        Ok(actual)
    }

    fn restart_loop(&mut self) -> bool {
        let target = self.loop_region.map(|(s, _)| s).unwrap_or(0);
        if self.decoder.seek_to_frame(target).is_err() {
            self.finished = true;
            return false;
        }
        self.src_chunk_cursor = 0;
        self.src_chunk_frames = 0;
        self.completed_loops = self.completed_loops.saturating_add(1);
        true
    }

    fn refill_source_chunk(&mut self) -> bool {
        let src_ch = self.src_channels as usize;
        if src_ch == 0 {
            self.finished = true;
            return false;
        }
        loop {
            if self.finished {
                return false;
            }
            let cur_pos = self.decoder.position_frames();
            let mut max_frames = DECODE_BATCH_FRAMES;
            if self.loop_enabled
                && let Some((_start, end)) = self.loop_region
            {
                if cur_pos >= end {
                    if self.consecutive_empty_reads >= MAX_CONSECUTIVE_EMPTY_READS {
                        self.finished = true;
                        return false;
                    }
                    self.consecutive_empty_reads = self.consecutive_empty_reads.saturating_add(1);
                    if !self.restart_loop() {
                        return false;
                    }
                    continue;
                }
                let rem = end.saturating_sub(cur_pos);
                max_frames = max_frames.min(rem as usize);
                if max_frames == 0 {
                    if !self.restart_loop() {
                        return false;
                    }
                    continue;
                }
            }

            let req_samples = max_frames.saturating_mul(src_ch);
            let Some(dst) = self.src_chunk_buf.get_mut(..req_samples) else {
                self.finished = true;
                return false;
            };
            match self.decoder.decode_frames_f32(dst) {
                Ok(0) => {
                    if !self.loop_enabled {
                        self.finished = true;
                        return false;
                    }
                    self.consecutive_empty_reads = self.consecutive_empty_reads.saturating_add(1);
                    if self.consecutive_empty_reads >= MAX_CONSECUTIVE_EMPTY_READS {
                        self.finished = true;
                        return false;
                    }
                    if !self.restart_loop() {
                        return false;
                    }
                }
                Ok(n) => {
                    self.consecutive_empty_reads = 0;
                    self.src_chunk_cursor = 0;
                    self.src_chunk_frames = n;
                    return true;
                }
                Err(_) => {
                    self.finished = true;
                    return false;
                }
            }
        }
    }

    fn pull_one_mapped_frame(&mut self) -> bool {
        if self.src_chunk_cursor >= self.src_chunk_frames && !self.refill_source_chunk() {
            return false;
        }
        let src_ch = self.src_channels as usize;
        let start = self.src_chunk_cursor.saturating_mul(src_ch);
        let end = start.saturating_add(src_ch);
        let Some(src_slice) = self.src_chunk_buf.get(start..end) else {
            return false;
        };
        if self.src_frame_buf.len() == src_slice.len() {
            self.src_frame_buf.copy_from_slice(src_slice);
        } else {
            return false;
        }
        self.src_chunk_cursor = self.src_chunk_cursor.saturating_add(1);
        map_frame_channels(&self.src_frame_buf, &mut self.mapped_frame_buf);
        true
    }

    /// マスター形式のインターリーブ `f32` チャンクへ復号・ループ・リサンプルして描画します。
    pub fn render_chunk(&mut self, out_interleaved: &mut [f32]) -> usize {
        let master_ch = self.master.channels as usize;
        if master_ch == 0 {
            return 0;
        }
        let req_frames = out_interleaved.len() / master_ch;
        let mut produced = 0usize;

        let Some(valid_out) = out_interleaved.get_mut(..req_frames.saturating_mul(master_ch))
        else {
            return 0;
        };

        for dst_frame in valid_out.chunks_exact_mut(master_ch) {
            let ok = if let Some(mut rs) = self.resampler.take() {
                let got = rs.next_frame(dst_frame, |src_dst| {
                    if self.pull_one_mapped_frame() {
                        src_dst.copy_from_slice(&self.mapped_frame_buf);
                        true
                    } else {
                        false
                    }
                });
                self.resampler = Some(rs);
                got
            } else if self.pull_one_mapped_frame() {
                dst_frame.copy_from_slice(&self.mapped_frame_buf);
                true
            } else {
                false
            };

            if ok {
                produced = produced.saturating_add(1);
            } else {
                for s in dst_frame.iter_mut() {
                    *s = f32::from_bits(0);
                }
            }
        }
        produced
    }
}
