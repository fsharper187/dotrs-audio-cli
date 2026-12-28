use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use dotrs::System::Diagnostics::Stopwatch;
use dotrs::System::IO::Hashing::{Crc32, XxHash64};
use dotrs::System::IO::Path;
use dotrs::System::{Math, MathF};
use dotrs_audio::AudioQuota;
use dotrs_audio::codec::{
    AiffEncodeOptions, AiffSampleEncoding, AuEncodeOptions, AuSampleEncoding, CafEncodeOptions,
    FlacCompressionLevel, FlacEncodeOptions, M4aEncodeOptions, OggOpusEncodeOptions,
    OpusApplication, OpusEncodeOptions, QoaEncodeOptions, VorbisEncodeOptions, WavEncodeOptions,
    WavPackCompressionLevel, WavPackEncodeMode, WavPackEncodeOptions, WaveSampleEncoding,
    decode_audio_bytes_to_f32, decode_wavpack_bytes_with_correction_to_f32,
    encode_aiff_bytes_with_options, encode_au_bytes_with_options, encode_caf_bytes_with_options,
    encode_flac_bytes_with_options, encode_m4a_bytes_with_options, encode_opus_bytes_with_options,
    encode_qoa_bytes_with_options, encode_vorbis_bytes_with_options, encode_wav_bytes_with_options,
    encode_wavpack_bytes_with_options, encode_wavpack_hybrid_pair_bytes_with_options,
    quota_to_codec_quota,
};

use crate::error::{CliError, CliErrorKind, CliResult};

/// 1 コーデックターゲットのベンチマーク結果行です。
#[derive(Clone, Debug, PartialEq)]
pub struct BenchRow {
    /// ターゲット表示名です。
    pub name: &'static str,
    /// 主出力バイト数です。
    pub output_bytes: usize,
    /// `.wvc` 補正バイト数（ハイブリッド補正あり時のみ）です。
    pub wvc_bytes: usize,
    /// 基準 PCM16 サイズに対する圧縮率（%）です。
    pub ratio_pct: f64,
    /// エンコード所要時間（ms）です。
    pub encode_ms: f64,
    /// デコード所要時間（ms）です。
    pub decode_ms: f64,
    /// 入力 `f32` 波形に対する最大絶対誤差です。
    pub max_abs_err: f32,
    /// 信号対雑音比 SNR（dB）。誤差 `0.0` の完全可逆時は `None` です。
    pub snr_db: Option<f64>,
    /// 復号波形が入力と完全一致（最大絶対誤差 `0.0`）したかどうかです。
    pub is_exact: bool,
    /// 出力バイト列の CRC-32 ハッシュ値です。
    pub crc32: u32,
    /// 復号 `f32` ビット列の xxHash64 ハッシュ値です。
    pub xxhash64: u64,
}

/// 一斉ベンチマーク全体のレポートです。
#[derive(Clone, Debug, PartialEq)]
pub struct BenchReport {
    /// 入力ソースの説明文字列です。
    pub source_label: String,
    /// 入力サンプルレート（Hz）です。
    pub sample_rate: u32,
    /// 入力チャンネル数です。
    pub channels: u16,
    /// 入力フレーム数です。
    pub frames: usize,
    /// 基準非圧縮 16-bit PCM サイズ（bytes）です。
    pub raw_pcm16_bytes: usize,
    /// 全 15 ターゲットの計測結果行です。
    pub rows: Vec<BenchRow>,
}

/// 決定論テスト音源（48 kHz / 2ch / 24,000 フレーム = 0.5 秒）をメモリ生成します。
fn generate_deterministic_source() -> (u32, u16, Vec<f32>) {
    let sample_rate = 48_000u32;
    let channels = 2u16;
    let frames = 24_000usize;
    let mut pcm = Vec::with_capacity(frames.saturating_mul(channels as usize));
    let sr = sample_rate as f32;
    let tau = MathF::TAU;

    let mut i = 0usize;
    while i < frames {
        let t = (i as f32) / sr;
        let frac = (i as f32) / (frames as f32);
        let tone1 = MathF::sin(tau * 440.0f32 * t) * 0.45f32;
        let tone2 = MathF::sin(tau * 880.0f32 * t) * 0.25f32;
        // 緩やかなチャープ（220 Hz -> 660 Hz）
        let chirp_phase = tau * (220.0f32 * t + 220.0f32 * t * frac);
        let chirp = MathF::sin(chirp_phase) * 0.30f32;
        let left = (tone1 + tone2 + chirp) * 0.6f32;
        let right = (tone1 * 0.9f32 - tone2 * 0.8f32 + chirp) * 0.6f32;
        pcm.push(left);
        pcm.push(right);
        i = i.saturating_add(1);
    }
    (sample_rate, channels, pcm)
}

fn load_bench_source(
    in_path: Option<Path<'_>>,
    quota: &AudioQuota,
) -> CliResult<(String, u32, u16, Vec<f32>)> {
    let Some(path) = in_path else {
        let (sr, ch, pcm) = generate_deterministic_source();
        return Ok((
            String::from("決定論テスト音源 (440+880Hz+チャープ)"),
            sr,
            ch,
            pcm,
        ));
    };
    let (info, pcm) = dotrs_audio::codec::decode_audio_file_to_f32(path, quota)?;
    if info.channels == 0 || info.sample_rate == 0 || pcm.is_empty() {
        return Err(CliError::new(
            CliErrorKind::InvalidArgs,
            "ベンチマーク入力ファイルのサンプル数が 0 または形式が不正です",
        ));
    }
    Ok((
        String::from(path.as_str()),
        info.sample_rate,
        info.channels,
        pcm,
    ))
}

fn hash_f32_bits_xxhash64(samples: &[f32]) -> u64 {
    let mut h = XxHash64::new();
    for &s in samples {
        h.update(&s.to_bits().to_le_bytes());
    }
    h.finalize()
}

fn compute_quality(reference: &[f32], decoded: &[f32]) -> (f32, Option<f64>, bool) {
    let n = reference.len().min(decoded.len());
    if n == 0 {
        return (1.0f32, Some(0.0f64), false);
    }
    let mut max_err = 0.0f32;
    let mut sig_power = 0.0f64;
    let mut err_power = 0.0f64;

    for (&r, &d) in reference.iter().zip(decoded.iter()).take(n) {
        let diff = (r - d).abs();
        if diff > max_err {
            max_err = diff;
        }
        let rf = r as f64;
        let df = (r as f64) - (d as f64);
        sig_power += rf * rf;
        err_power += df * df;
    }

    if max_err == 0.0f32 && err_power == 0.0f64 {
        return (0.0f32, None, true);
    }
    if err_power <= 0.0f64 || sig_power <= 0.0f64 {
        return (max_err, None, max_err == 0.0f32);
    }
    let snr = 10.0f64 * Math::log10(sig_power / err_power);
    (max_err, Some(snr), false)
}

fn finalize_row(
    name: &'static str,
    primary_bytes: &[u8],
    wvc_bytes: &[u8],
    raw_pcm16_bytes: usize,
    encode_us: i64,
    decode_us: i64,
    reference: &[f32],
    decoded: &[f32],
) -> BenchRow {
    let total_bytes = primary_bytes.len().saturating_add(wvc_bytes.len());
    let ratio_pct = if raw_pcm16_bytes > 0 {
        ((total_bytes as f64) * 100.0f64) / (raw_pcm16_bytes as f64)
    } else {
        0.0f64
    };
    let mut crc = Crc32::new();
    crc.update(primary_bytes);
    if !wvc_bytes.is_empty() {
        crc.update(wvc_bytes);
    }
    let (max_abs_err, snr_db, is_exact) = compute_quality(reference, decoded);
    BenchRow {
        name,
        output_bytes: primary_bytes.len(),
        wvc_bytes: wvc_bytes.len(),
        ratio_pct,
        encode_ms: (encode_us.max(0) as f64) / 1_000.0f64,
        decode_ms: (decode_us.max(0) as f64) / 1_000.0f64,
        max_abs_err,
        snr_db,
        is_exact,
        crc32: crc.finalize(),
        xxhash64: hash_f32_bits_xxhash64(decoded),
    }
}

fn run_single_target(
    rows: &mut Vec<BenchRow>,
    name: &'static str,
    raw_pcm16_bytes: usize,
    reference: &[f32],
    quota: &AudioQuota,
    encode_fn: &mut dyn FnMut() -> CliResult<Vec<u8>>,
) -> CliResult<()> {
    let enc_sw = Stopwatch::start_new();
    let encoded = encode_fn()?;
    let encode_us = enc_sw.elapsed_micros();

    let dec_sw = Stopwatch::start_new();
    let (_info, decoded) = decode_audio_bytes_to_f32(&encoded, quota)?;
    let decode_us = dec_sw.elapsed_micros();

    rows.push(finalize_row(
        name,
        &encoded,
        &[],
        raw_pcm16_bytes,
        encode_us,
        decode_us,
        reference,
        &decoded,
    ));
    Ok(())
}

/// 全 15 ターゲットをインメモリで一斉エンコード／再デコードし、圧縮率・速度・品質・ハッシュを比較します。
pub fn run_bench(in_path: Option<Path<'_>>, quota: &AudioQuota) -> CliResult<BenchReport> {
    let (source_label, sr, ch, pcm) = load_bench_source(in_path, quota)?;
    let ch_usize = ch as usize;
    if ch_usize == 0 || pcm.is_empty() || pcm.len() % ch_usize != 0 {
        return Err(CliError::new(
            CliErrorKind::InvalidArgs,
            "ベンチマーク音源のサンプル構成が不正です",
        ));
    }
    let frames = pcm.len() / ch_usize;
    let raw_pcm16_bytes = pcm.len().saturating_mul(2);
    let cq = quota_to_codec_quota(quota);
    let mut rows = Vec::with_capacity(15);

    run_single_target(
        &mut rows,
        "WAV PCM16",
        raw_pcm16_bytes,
        &pcm,
        quota,
        &mut || {
            let opts = WavEncodeOptions::new(sr, ch, WaveSampleEncoding::LpcmI16Le).with_quota(cq);
            Ok(encode_wav_bytes_with_options(&pcm, &opts)?)
        },
    )?;

    run_single_target(
        &mut rows,
        "WAV Float32",
        raw_pcm16_bytes,
        &pcm,
        quota,
        &mut || {
            let opts =
                WavEncodeOptions::new(sr, ch, WaveSampleEncoding::IeeeFloat32Le).with_quota(cq);
            Ok(encode_wav_bytes_with_options(&pcm, &opts)?)
        },
    )?;

    run_single_target(
        &mut rows,
        "WAV IMA-ADPCM",
        raw_pcm16_bytes,
        &pcm,
        quota,
        &mut || {
            let opts = WavEncodeOptions::new(sr, ch, WaveSampleEncoding::ImaAdpcm).with_quota(cq);
            Ok(encode_wav_bytes_with_options(&pcm, &opts)?)
        },
    )?;

    run_single_target(
        &mut rows,
        "AIFF PCM16",
        raw_pcm16_bytes,
        &pcm,
        quota,
        &mut || {
            let opts = AiffEncodeOptions::new(sr, ch, AiffSampleEncoding::LpcmI16Be).with_quota(cq);
            Ok(encode_aiff_bytes_with_options(&pcm, &opts)?)
        },
    )?;

    run_single_target(
        &mut rows,
        "AIFC IMA4",
        raw_pcm16_bytes,
        &pcm,
        quota,
        &mut || {
            let opts = AiffEncodeOptions::new(sr, ch, AiffSampleEncoding::Ima4Adpcm).with_quota(cq);
            Ok(encode_aiff_bytes_with_options(&pcm, &opts)?)
        },
    )?;

    run_single_target(
        &mut rows,
        "AU PCM16",
        raw_pcm16_bytes,
        &pcm,
        quota,
        &mut || {
            let opts = AuEncodeOptions::new(sr, ch, AuSampleEncoding::LpcmI16Be).with_quota(cq);
            Ok(encode_au_bytes_with_options(&pcm, &opts)?)
        },
    )?;

    run_single_target(&mut rows, "QOA", raw_pcm16_bytes, &pcm, quota, &mut || {
        let opts = QoaEncodeOptions::new(sr, ch).with_quota(cq);
        Ok(encode_qoa_bytes_with_options(&pcm, &opts)?)
    })?;

    run_single_target(
        &mut rows,
        "FLAC L5-16bit",
        raw_pcm16_bytes,
        &pcm,
        quota,
        &mut || {
            let opts = FlacEncodeOptions::new()
                .with_sample_rate(sr)
                .with_channels(ch)
                .with_bits_per_sample(16)
                .with_compression_level(FlacCompressionLevel::Level5)
                .with_quota(cq);
            Ok(encode_flac_bytes_with_options(&pcm, &opts)?)
        },
    )?;

    run_single_target(
        &mut rows,
        "Ogg Vorbis",
        raw_pcm16_bytes,
        &pcm,
        quota,
        &mut || {
            let opts = VorbisEncodeOptions::new().with_quality(0.5);
            Ok(encode_vorbis_bytes_with_options(
                &pcm, sr, ch, &opts, quota,
            )?)
        },
    )?;

    run_single_target(
        &mut rows,
        "Ogg Opus",
        raw_pcm16_bytes,
        &pcm,
        quota,
        &mut || {
            let pkt = OpusEncodeOptions::new()
                .with_application(OpusApplication::Audio)
                .with_bitrate_bps(64_000);
            let opts = OggOpusEncodeOptions::new().with_packet_options(pkt);
            Ok(encode_opus_bytes_with_options(&pcm, sr, ch, &opts, quota)?)
        },
    )?;

    run_single_target(
        &mut rows,
        "ALAC CAF-16",
        raw_pcm16_bytes,
        &pcm,
        quota,
        &mut || {
            let opts = CafEncodeOptions::new(sr, ch)
                .with_alac_bit_depth(16)
                .with_quota(cq);
            Ok(encode_caf_bytes_with_options(&pcm, &opts)?)
        },
    )?;

    run_single_target(
        &mut rows,
        "ALAC M4A-16",
        raw_pcm16_bytes,
        &pcm,
        quota,
        &mut || {
            let opts = M4aEncodeOptions::new(sr, ch)
                .with_bit_depth(16)
                .with_quota(cq);
            Ok(encode_m4a_bytes_with_options(&pcm, &opts)?)
        },
    )?;

    run_single_target(
        &mut rows,
        "WavPack Lossless",
        raw_pcm16_bytes,
        &pcm,
        quota,
        &mut || {
            let opts = WavPackEncodeOptions::new(sr, ch)
                .with_compression_level(WavPackCompressionLevel::Normal)
                .with_quota(cq);
            Ok(encode_wavpack_bytes_with_options(&pcm, &opts)?)
        },
    )?;

    let hybrid_opts = WavPackEncodeOptions::new(sr, ch)
        .with_compression_level(WavPackCompressionLevel::Normal)
        .with_mode(WavPackEncodeMode::hybrid_kbps(192, sr, ch, true))
        .with_quota(cq);

    run_single_target(
        &mut rows,
        "WavPack Hybrid",
        raw_pcm16_bytes,
        &pcm,
        quota,
        &mut || Ok(encode_wavpack_bytes_with_options(&pcm, &hybrid_opts)?),
    )?;

    // 15. WavPack Hybrid + .wvc 補正復元
    let enc_sw = Stopwatch::start_new();
    let (wv_bytes, wvc_bytes) = encode_wavpack_hybrid_pair_bytes_with_options(&pcm, &hybrid_opts)?;
    let enc_us = enc_sw.elapsed_micros();

    let dec_sw = Stopwatch::start_new();
    let (_info, decoded_corr) =
        decode_wavpack_bytes_with_correction_to_f32(&wv_bytes, &wvc_bytes, quota)?;
    let dec_us = dec_sw.elapsed_micros();

    rows.push(finalize_row(
        "WavPack Hybrid+.wvc",
        &wv_bytes,
        &wvc_bytes,
        raw_pcm16_bytes,
        enc_us,
        dec_us,
        &pcm,
        &decoded_corr,
    ));

    if rows.len() != 15 {
        return Err(CliError::new(
            CliErrorKind::Internal,
            format!("ベンチマーク行数が想定外です: {}", rows.len()),
        ));
    }

    Ok(BenchReport {
        source_label,
        sample_rate: sr,
        channels: ch,
        frames,
        raw_pcm16_bytes,
        rows,
    })
}
