use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use dotrs::System::Diagnostics::Stopwatch;
use dotrs::System::IO::{File, Path, Read};
use dotrs_audio::codec::{
    ContainerFormat, SmfDecodeOptions, SmfTimbreProfile, decode_audio_file_to_f32,
    decode_wavpack_file_to_f32, decode_wavpack_files_with_correction_to_f32, probe_container,
    quota_to_codec_quota, render_smf_file_with_options,
};
use dotrs_audio::{AudioQuota, StreamingResampler, map_frame_channels};

use crate::error::{CliError, CliErrorKind, CliResult};
use crate::shell::command::{CodecCliOptions, MidiProfileArg};
use crate::tools::encode_out::{extract_extension_lower, write_pcm_to_path};

const OPUS_NATIVE_RATES: &[u32] = &[8_000, 12_000, 16_000, 24_000, 48_000];

/// `convert` コマンドの変換結果レポートです。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ConvertReport {
    /// 入力ファイルパスです。
    pub input_path: String,
    /// 出力ファイルパスです。
    pub output_path: String,
    /// 生成された `.wvc` 補正ファイルパス（生成時のみ）です。
    pub correction_path: Option<String>,
    /// 入力コンテナ形式です。
    pub input_container: ContainerFormat,
    /// 出力コンテナ形式です。
    pub output_container: ContainerFormat,
    /// 入力サンプルレート（Hz）です。
    pub src_sample_rate: u32,
    /// 入力チャンネル数です。
    pub src_channels: u16,
    /// 出力サンプルレート（Hz）です。
    pub dst_sample_rate: u32,
    /// 出力チャンネル数です。
    pub dst_channels: u16,
    /// 書き出した総フレーム数です。
    pub frames: u64,
    /// 出力ファイルサイズ（bytes）です。
    pub output_bytes: u64,
    /// `.wvc` 補正ファイルサイズ（生成時のみ、bytes）です。
    pub correction_bytes: u64,
    /// 入力 `.wv` の復号時に `.wvc` 補正ファイルを自動適用したかどうかです。
    pub used_wvc_correction: bool,
    /// 変換所要時間（ミリ秒）です。
    pub elapsed_ms: u64,
    /// 自動リサンプル等の補足メッセージです。
    pub note: Option<String>,
}

fn read_header_prefix(path: Path<'_>) -> CliResult<(u64, [u8; 64], usize)> {
    let mut file = File::open(path).map_err(|err| {
        CliError::new(
            CliErrorKind::Io,
            format!("入力ファイルを開けません: {} ({err})", path.as_str()),
        )
    })?;
    let size = file.len()?;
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
    Ok((size, buf, filled))
}

fn file_size_of(path: Path<'_>) -> CliResult<u64> {
    let file = File::open(path).map_err(|err| {
        CliError::new(
            CliErrorKind::Io,
            format!(
                "出力ファイルのサイズ取得に失敗しました: {} ({err})",
                path.as_str()
            ),
        )
    })?;
    Ok(file.len()?)
}

fn map_channels_interleaved(
    src: &[f32],
    src_ch: u16,
    dst_ch: u16,
    quota: &AudioQuota,
) -> CliResult<Vec<f32>> {
    if src_ch == dst_ch {
        return Ok(src.to_vec());
    }
    quota.validate_channels(src_ch)?;
    quota.validate_channels(dst_ch)?;

    let s_ch = src_ch as usize;
    let d_ch = dst_ch as usize;
    let frames = src.len() / s_ch;
    let out_len = frames.checked_mul(d_ch).ok_or_else(|| {
        CliError::new(CliErrorKind::QuotaExceeded, "変換後サンプル数が溢れました")
    })?;
    let max_samples = quota.max_wav_bytes() / 4;
    if out_len > max_samples {
        return Err(CliError::new(
            CliErrorKind::QuotaExceeded,
            "チャンネル変換後のサイズがクォータ上限を超過しました",
        ));
    }

    let mut out = vec![0.0f32; out_len];
    let mut f = 0usize;
    while f < frames {
        let s_start = f.saturating_mul(s_ch);
        let s_end = s_start.saturating_add(s_ch);
        let d_start = f.saturating_mul(d_ch);
        let d_end = d_start.saturating_add(d_ch);
        if let (Some(src_frame), Some(dst_frame)) =
            (src.get(s_start..s_end), out.get_mut(d_start..d_end))
        {
            map_frame_channels(src_frame, dst_frame);
        }
        f = f.saturating_add(1);
    }
    Ok(out)
}

fn resample_interleaved(
    src: &[f32],
    src_rate: u32,
    dst_rate: u32,
    channels: u16,
    quota: &AudioQuota,
) -> CliResult<Vec<f32>> {
    if src_rate == dst_rate {
        return Ok(src.to_vec());
    }
    let ch = channels as usize;
    if ch == 0 {
        return Err(CliError::new(
            CliErrorKind::InvalidArgs,
            "チャンネル数は 1 以上を指定してください",
        ));
    }
    let src_frames = src.len() / ch;
    if src_frames == 0 {
        return Ok(Vec::new());
    }

    let est_frames = ((src_frames as u128)
        .saturating_mul(dst_rate as u128)
        .saturating_div(src_rate.max(1) as u128))
    .saturating_add(1);
    let max_samples = quota.max_wav_bytes() / 4;
    let est_samples = est_frames.saturating_mul(ch as u128);
    if est_samples > (max_samples as u128) {
        return Err(CliError::new(
            CliErrorKind::QuotaExceeded,
            "リサンプル後のサイズがクォータ上限を超過しました",
        ));
    }

    let mut resampler = StreamingResampler::create_with_quota(src_rate, dst_rate, channels, quota)?;
    let mut out = Vec::with_capacity(est_samples as usize);
    let mut frame_buf = vec![0.0f32; ch];
    let mut cursor = 0usize;

    let max_frames = max_samples / ch;
    while out.len() / ch < max_frames {
        let produced = resampler.next_frame(&mut frame_buf, |dst| {
            let start = cursor.saturating_mul(ch);
            let end = start.saturating_add(ch);
            let Some(src_frame) = src.get(start..end) else {
                return false;
            };
            dst.copy_from_slice(src_frame);
            cursor = cursor.saturating_add(1);
            true
        });
        if !produced {
            break;
        }
        out.extend_from_slice(&frame_buf);
    }

    Ok(out)
}

fn is_opus_native_rate(rate: u32) -> bool {
    OPUS_NATIVE_RATES.contains(&rate)
}

/// 全 11 系統オーディオファイル（＋SMF）を自動判別し、リサンプル・チャンネル変換を経て出力形式へ相互変換します。
pub fn convert_audio_file(
    in_path: Path<'_>,
    out_path: Path<'_>,
    target_rate: Option<u32>,
    target_channels: Option<u16>,
    codec: &CodecCliOptions,
    quota: &AudioQuota,
) -> CliResult<ConvertReport> {
    let sw = Stopwatch::start_new();
    let (file_size, prefix, filled) = read_header_prefix(in_path)?;
    if file_size == 0 || filled == 0 {
        return Err(CliError::new(
            CliErrorKind::UnsupportedFormat,
            format!("入力ファイルが空です: {}", in_path.as_str()),
        ));
    }
    let header_slice = prefix.get(..filled).unwrap_or(&[]);
    let input_container = probe_container(header_slice);
    if input_container == ContainerFormat::Unknown {
        return Err(CliError::new(
            CliErrorKind::UnsupportedFormat,
            format!("未知の入力コンテナ形式です: {}", in_path.as_str()),
        ));
    }

    let mut used_wvc_correction = false;
    let (info, src_samples) = match input_container {
        ContainerFormat::WavPack => {
            let wvc_path = in_path.with_extension("wvc");
            if wvc_path.is_file() {
                used_wvc_correction = true;
                decode_wavpack_files_with_correction_to_f32(in_path, wvc_path.as_path(), quota)?
            } else {
                decode_wavpack_file_to_f32(in_path, quota)?
            }
        }
        ContainerFormat::Smf => {
            let smf_rate = target_rate.unwrap_or(48_000);
            let profile = match codec.midi_profile {
                MidiProfileArg::Gm => SmfTimbreProfile::GeneralSynth,
                MidiProfileArg::Nes => SmfTimbreProfile::ChiptuneNes,
            };
            let smf_opts = SmfDecodeOptions::new()
                .with_sample_rate(smf_rate)
                .with_timbre_profile(profile)
                .with_quota(quota_to_codec_quota(quota));
            render_smf_file_with_options(in_path, &smf_opts)?
        }
        _ => decode_audio_file_to_f32(in_path, quota)?,
    };

    if info.channels == 0 || info.sample_rate == 0 {
        return Err(CliError::new(
            CliErrorKind::UnsupportedFormat,
            "入力オーディオのサンプルレートまたはチャンネル数が不正です",
        ));
    }
    let src_ch = info.channels as usize;
    if src_samples.len() % src_ch != 0 {
        return Err(CliError::new(
            CliErrorKind::Codec,
            "復号された PCM サンプル長がチャンネル数の倍数になっていません",
        ));
    }

    let dst_channels = target_channels.unwrap_or(info.channels);
    quota.validate_channels(dst_channels)?;

    let mut dst_sample_rate = target_rate.unwrap_or(info.sample_rate);
    quota.validate_sample_rate(dst_sample_rate)?;

    let mut note: Option<String> = None;
    let out_ext = extract_extension_lower(out_path.as_str());
    if out_ext == "opus" && !is_opus_native_rate(dst_sample_rate) {
        let orig = dst_sample_rate;
        dst_sample_rate = 48_000;
        note = Some(format!(
            "Opus 非対応レート {orig} Hz のため 48000 Hz へ自動リサンプルしました"
        ));
    }

    let ch_converted = map_channels_interleaved(&src_samples, info.channels, dst_channels, quota)?;
    let final_pcm = resample_interleaved(
        &ch_converted,
        info.sample_rate,
        dst_sample_rate,
        dst_channels,
        quota,
    )?;

    let summary = write_pcm_to_path(
        out_path,
        &final_pcm,
        dst_sample_rate,
        dst_channels,
        codec,
        quota,
    )?;
    let output_bytes = file_size_of(out_path)?;
    let correction_bytes = match &summary.correction_path {
        Some(wvc_str) => file_size_of(Path::new(wvc_str))?,
        None => 0,
    };

    Ok(ConvertReport {
        input_path: String::from(in_path.as_str()),
        output_path: summary.path,
        correction_path: summary.correction_path,
        input_container,
        output_container: summary.container,
        src_sample_rate: info.sample_rate,
        src_channels: info.channels,
        dst_sample_rate: summary.sample_rate,
        dst_channels: summary.channels,
        frames: summary.frames,
        output_bytes,
        correction_bytes,
        used_wvc_correction,
        elapsed_ms: sw.elapsed_millis().max(0) as u64,
        note,
    })
}
