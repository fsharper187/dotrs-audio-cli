use alloc::format;
use alloc::string::String;
use dotrs::System::IO::Path;
use dotrs_audio::AudioQuota;
use dotrs_audio::codec::{
    AiffEncodeOptions, AiffSampleEncoding, AuEncodeOptions, AuSampleEncoding, CafEncodeOptions,
    CodecQuota, ContainerFormat, FlacCompressionLevel, FlacEncodeOptions, M4aEncodeOptions,
    OggOpusEncodeOptions, OpusApplication, OpusEncodeOptions, QoaEncodeOptions,
    VorbisEncodeOptions, WavContainerMode, WavEncodeOptions, WavPackCompressionLevel,
    WavPackEncodeMode, WavPackEncodeOptions, WaveSampleEncoding, quota_to_codec_quota,
    write_aiff_file_with_options, write_au_file_with_options, write_caf_file_with_options,
    write_flac_file_with_options, write_m4a_file_with_options, write_opus_file_with_options,
    write_qoa_file_with_options, write_vorbis_file_with_options, write_wav_file_with_options,
    write_wavpack_file_with_options, write_wavpack_hybrid_files_with_options,
};

use crate::error::{CliError, CliErrorKind, CliResult};
use crate::shell::command::CodecCliOptions;

/// エンコード書き出し完了時のサマリ情報です。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EncodedFileSummary {
    /// 書き出したファイルパス文字列です。
    pub path: String,
    /// コンテナ形式種別です。
    pub container: ContainerFormat,
    /// サンプルレート（Hz）です。
    pub sample_rate: u32,
    /// チャンネル数です。
    pub channels: u16,
    /// 書き出した総フレーム数です。
    pub frames: u64,
    /// 併せて生成した `.wvc` 補正ファイルパス（ハイブリッド時のみ）です。
    pub correction_path: Option<String>,
}

pub(crate) fn extract_extension_lower(path_str: &str) -> String {
    let base = match path_str.rfind(|c| c == '/' || c == '\\') {
        Some(pos) => path_str.get(pos.saturating_add(1)..).unwrap_or(""),
        None => path_str,
    };
    let Some(dot) = base.rfind('.') else {
        return String::new();
    };
    let ext = base.get(dot.saturating_add(1)..).unwrap_or("");
    let mut lower = String::with_capacity(ext.len());
    for ch in ext.chars() {
        lower.push(ch.to_ascii_lowercase());
    }
    lower
}

pub(crate) fn replace_extension(path_str: &str, new_ext: &str) -> String {
    let last_sep = path_str.rfind(|c| c == '/' || c == '\\');
    let dot_pos = path_str.rfind('.');
    let stem = match (last_sep, dot_pos) {
        (Some(sep), Some(dot)) if dot > sep => path_str.get(..dot).unwrap_or(path_str),
        (None, Some(dot)) => path_str.get(..dot).unwrap_or(path_str),
        _ => path_str,
    };
    format!("{stem}.{new_ext}")
}

pub(crate) fn parse_wav_encoding(enc: Option<&str>) -> CliResult<WaveSampleEncoding> {
    match enc.map(str::to_ascii_lowercase).as_deref() {
        None | Some("pcm16") => Ok(WaveSampleEncoding::LpcmI16Le),
        Some("pcm8") => Ok(WaveSampleEncoding::LpcmU8),
        Some("pcm24") => Ok(WaveSampleEncoding::LpcmI24Le),
        Some("pcm32") => Ok(WaveSampleEncoding::LpcmI32Le),
        Some("f32") => Ok(WaveSampleEncoding::IeeeFloat32Le),
        Some("f64") => Ok(WaveSampleEncoding::IeeeFloat64Le),
        Some("ima-adpcm") => Ok(WaveSampleEncoding::ImaAdpcm),
        Some("ms-adpcm") => Ok(WaveSampleEncoding::MsAdpcm),
        Some("alaw") => Ok(WaveSampleEncoding::G711ALaw),
        Some("mulaw") => Ok(WaveSampleEncoding::G711MuLaw),
        Some("rf64") | Some("w64") => Ok(WaveSampleEncoding::LpcmI16Le),
        Some(other) => Err(CliError::new(
            CliErrorKind::UnsupportedFormat,
            format!("未対応の WAV 符号化形式です: {other}"),
        )),
    }
}

pub(crate) fn parse_wav_mode(ext: &str, enc: Option<&str>) -> WavContainerMode {
    if ext == "rf64" || matches!(enc, Some(s) if s.eq_ignore_ascii_case("rf64")) {
        WavContainerMode::Rf64
    } else if ext == "w64" || matches!(enc, Some(s) if s.eq_ignore_ascii_case("w64")) {
        WavContainerMode::Wave64
    } else {
        WavContainerMode::Wav
    }
}

pub(crate) fn parse_aiff_encoding(enc: Option<&str>) -> CliResult<AiffSampleEncoding> {
    match enc.map(str::to_ascii_lowercase).as_deref() {
        None | Some("pcm16") | Some("be16") => Ok(AiffSampleEncoding::LpcmI16Be),
        Some("sowt") => Ok(AiffSampleEncoding::LpcmI16Le),
        Some("raw") => Ok(AiffSampleEncoding::LpcmU8),
        Some("pcm8") => Ok(AiffSampleEncoding::LpcmI8),
        Some("pcm24") => Ok(AiffSampleEncoding::LpcmI24Be),
        Some("pcm32") => Ok(AiffSampleEncoding::LpcmI32Be),
        Some("fl32") | Some("f32") => Ok(AiffSampleEncoding::IeeeFloat32Be),
        Some("fl64") | Some("f64") => Ok(AiffSampleEncoding::IeeeFloat64Be),
        Some("ulaw") | Some("mulaw") => Ok(AiffSampleEncoding::G711MuLaw),
        Some("alaw") => Ok(AiffSampleEncoding::G711ALaw),
        Some("ima4") => Ok(AiffSampleEncoding::Ima4Adpcm),
        Some(other) => Err(CliError::new(
            CliErrorKind::UnsupportedFormat,
            format!("未対応の AIFF 符号化形式です: {other}"),
        )),
    }
}

pub(crate) fn parse_au_encoding(enc: Option<&str>) -> CliResult<AuSampleEncoding> {
    match enc.map(str::to_ascii_lowercase).as_deref() {
        None | Some("pcm16") => Ok(AuSampleEncoding::LpcmI16Be),
        Some("pcm8") => Ok(AuSampleEncoding::LpcmI8),
        Some("pcm24") => Ok(AuSampleEncoding::LpcmI24Be),
        Some("pcm32") => Ok(AuSampleEncoding::LpcmI32Be),
        Some("f32") => Ok(AuSampleEncoding::IeeeFloat32Be),
        Some("f64") => Ok(AuSampleEncoding::IeeeFloat64Be),
        Some("alaw") => Ok(AuSampleEncoding::G711ALaw),
        Some("mulaw") | Some("ulaw") => Ok(AuSampleEncoding::G711MuLaw),
        Some(other) => Err(CliError::new(
            CliErrorKind::UnsupportedFormat,
            format!("未対応の AU 符号化形式です: {other}"),
        )),
    }
}

pub(crate) fn resolve_vorbis_quality(opts: &CodecCliOptions) -> f32 {
    if let Some(q) = opts.quality
        && q.is_finite()
    {
        return q.clamp(-0.1, 1.0);
    }
    if let Some(kbps) = opts.bitrate_kbps {
        let norm = ((kbps as f32) - 48.0) / 256.0;
        return norm.clamp(-0.1, 1.0);
    }
    0.5
}

pub(crate) fn resolve_opus_bitrate_bps(opts: &CodecCliOptions) -> CliResult<u32> {
    let Some(kbps) = opts.bitrate_kbps else {
        return Ok(0);
    };
    if !(6..=510).contains(&kbps) {
        return Err(CliError::new(
            CliErrorKind::InvalidArgs,
            "Opus のビットレートは 6〜510 kbps の範囲で指定してください",
        ));
    }
    Ok(kbps.saturating_mul(1_000))
}

pub(crate) fn resolve_flac_bits(enc: Option<&str>) -> CliResult<u8> {
    match enc.map(str::to_ascii_lowercase).as_deref() {
        None | Some("flac") | Some("flac16") | Some("pcm16") => Ok(16),
        Some("flac24") | Some("pcm24") => Ok(24),
        Some(other) => Err(CliError::new(
            CliErrorKind::UnsupportedFormat,
            format!("未対応の FLAC 符号化形式です: {other}"),
        )),
    }
}

pub(crate) fn resolve_caf_options(
    enc: Option<&str>,
    sample_rate: u32,
    channels: u16,
    cq: CodecQuota,
) -> CliResult<CafEncodeOptions> {
    let base = CafEncodeOptions::new(sample_rate, channels).with_quota(cq);
    match enc.map(str::to_ascii_lowercase).as_deref() {
        None | Some("alac") | Some("alac16") | Some("pcm16") => Ok(base.with_alac_bit_depth(16)),
        Some("alac24") | Some("pcm24") => Ok(base.with_alac_bit_depth(24)),
        Some("lpcm16") => Ok(base.with_lpcm_encoding(WaveSampleEncoding::LpcmI16Le)),
        Some("lpcm24") => Ok(base.with_lpcm_encoding(WaveSampleEncoding::LpcmI24Le)),
        Some("f32") | Some("fl32") => {
            Ok(base.with_lpcm_encoding(WaveSampleEncoding::IeeeFloat32Le))
        }
        Some(other) => Err(CliError::new(
            CliErrorKind::UnsupportedFormat,
            format!("未対応の CAF 符号化形式です: {other}"),
        )),
    }
}

pub(crate) fn resolve_alac_bits(enc: Option<&str>) -> CliResult<u8> {
    match enc.map(str::to_ascii_lowercase).as_deref() {
        None | Some("alac") | Some("alac16") | Some("pcm16") => Ok(16),
        Some("alac24") | Some("pcm24") => Ok(24),
        Some(other) => Err(CliError::new(
            CliErrorKind::UnsupportedFormat,
            format!("未対応の ALAC 符号化形式です: {other}"),
        )),
    }
}

pub(crate) fn ensure_matching_enc(
    enc: Option<&str>,
    allowed: &[&str],
    container_name: &str,
) -> CliResult<()> {
    let Some(raw) = enc else {
        return Ok(());
    };
    for &item in allowed {
        if raw.eq_ignore_ascii_case(item) {
            return Ok(());
        }
    }
    Err(CliError::new(
        CliErrorKind::UnsupportedFormat,
        format!("未対応の {container_name} 符号化形式です: {raw}"),
    ))
}

pub(crate) fn resolve_wavpack_options(
    sample_rate: u32,
    channels: u16,
    opts: &CodecCliOptions,
    cq: CodecQuota,
) -> CliResult<WavPackEncodeOptions> {
    let mut wv_opts = WavPackEncodeOptions::new(sample_rate, channels)
        .with_compression_level(WavPackCompressionLevel::Normal)
        .with_quota(cq);
    let enc_lower = opts.enc.as_deref().map(str::to_ascii_lowercase);
    let (is_hybrid, is_float) = match enc_lower.as_deref() {
        None | Some("lossless") => (opts.wvc, false),
        Some("f32") => {
            if opts.wvc {
                return Err(CliError::new(
                    CliErrorKind::InvalidArgs,
                    "WavPack f32 可逆モードでは --wvc を併用できません",
                ));
            }
            (false, true)
        }
        Some("hybrid") => (true, false),
        Some(other) => {
            return Err(CliError::new(
                CliErrorKind::UnsupportedFormat,
                format!("未対応の WavPack 符号化形式です: {other}"),
            ));
        }
    };
    if is_float {
        wv_opts = wv_opts.with_float32();
    }
    if is_hybrid {
        let mode = if let Some(kbps) = opts.bitrate_kbps {
            WavPackEncodeMode::hybrid_kbps(kbps, sample_rate, channels, true)
        } else {
            WavPackEncodeMode::hybrid_bps(4.0, true)
        };
        wv_opts = wv_opts.with_mode(mode);
    }
    Ok(wv_opts)
}

/// インターリーブ `f32` PCM を拡張子と `CodecCliOptions` に従ってファイルへ書き出します。
pub fn write_pcm_to_path(
    path: Path<'_>,
    samples: &[f32],
    sample_rate: u32,
    channels: u16,
    opts: &CodecCliOptions,
    quota: &AudioQuota,
) -> CliResult<EncodedFileSummary> {
    if channels == 0 {
        return Err(CliError::new(
            CliErrorKind::InvalidArgs,
            "チャンネル数は 1 以上を指定してください",
        ));
    }
    if samples.len() % (channels as usize) != 0 {
        return Err(CliError::new(
            CliErrorKind::InvalidArgs,
            "サンプル配列長がチャンネル数の倍数になっていません",
        ));
    }

    let path_str = path.as_str();
    let ext = extract_extension_lower(path_str);
    let cq = quota_to_codec_quota(quota);
    let frames = (samples.len() / (channels as usize)) as u64;
    let enc_opt = opts.enc.as_deref();
    let mut correction_path: Option<String> = None;

    let container = match ext.as_str() {
        "wav" | "rf64" | "w64" => {
            let mode = parse_wav_mode(&ext, enc_opt);
            let sample_enc = parse_wav_encoding(enc_opt)?;
            let wav_opts = WavEncodeOptions::new(sample_rate, channels, sample_enc)
                .with_container_mode(mode)
                .with_quota(cq);
            write_wav_file_with_options(path, samples, &wav_opts)?;
            match mode {
                WavContainerMode::Rf64 => ContainerFormat::Rf64,
                WavContainerMode::Wave64 => ContainerFormat::Wave64,
                WavContainerMode::Wav | WavContainerMode::AutoRf64 => ContainerFormat::Wav,
            }
        }
        "aiff" | "aif" | "aifc" => {
            let sample_enc = parse_aiff_encoding(enc_opt)?;
            let aiff_opts =
                AiffEncodeOptions::new(sample_rate, channels, sample_enc).with_quota(cq);
            write_aiff_file_with_options(path, samples, &aiff_opts)?;
            if ext == "aifc" {
                ContainerFormat::Aifc
            } else {
                ContainerFormat::Aiff
            }
        }
        "au" | "snd" => {
            let sample_enc = parse_au_encoding(enc_opt)?;
            let au_opts = AuEncodeOptions::new(sample_rate, channels, sample_enc).with_quota(cq);
            write_au_file_with_options(path, samples, &au_opts)?;
            ContainerFormat::Au
        }
        "qoa" => {
            ensure_matching_enc(enc_opt, &["qoa"], "QOA")?;
            let qoa_opts = QoaEncodeOptions::new(sample_rate, channels).with_quota(cq);
            write_qoa_file_with_options(path, samples, &qoa_opts)?;
            ContainerFormat::Qoa
        }
        "flac" => {
            let bits = resolve_flac_bits(enc_opt)?;
            let flac_opts = FlacEncodeOptions::new()
                .with_sample_rate(sample_rate)
                .with_channels(channels)
                .with_bits_per_sample(bits)
                .with_compression_level(FlacCompressionLevel::Level5)
                .with_quota(cq);
            write_flac_file_with_options(path, samples, &flac_opts)?;
            ContainerFormat::Flac
        }
        "ogg" => {
            ensure_matching_enc(enc_opt, &["vorbis", "ogg"], "Ogg Vorbis")?;
            let quality = resolve_vorbis_quality(opts);
            let mut vorbis_opts = VorbisEncodeOptions::new().with_quality(quality);
            if let Some(kbps) = opts.bitrate_kbps {
                vorbis_opts = vorbis_opts.with_nominal_bitrate_hint(kbps.saturating_mul(1_000));
            }
            write_vorbis_file_with_options(
                path,
                samples,
                sample_rate,
                channels,
                &vorbis_opts,
                quota,
            )?;
            ContainerFormat::Ogg
        }
        "opus" => {
            ensure_matching_enc(enc_opt, &["opus"], "Ogg Opus")?;
            let bps = resolve_opus_bitrate_bps(opts)?;
            let pkt_opts = OpusEncodeOptions::new()
                .with_application(OpusApplication::Audio)
                .with_bitrate_bps(bps);
            let opus_opts = OggOpusEncodeOptions::new().with_packet_options(pkt_opts);
            write_opus_file_with_options(path, samples, sample_rate, channels, &opus_opts, quota)?;
            ContainerFormat::Ogg
        }
        "caf" => {
            let caf_opts = resolve_caf_options(enc_opt, sample_rate, channels, cq)?;
            write_caf_file_with_options(path, samples, &caf_opts)?;
            ContainerFormat::Caf
        }
        "m4a" => {
            let bits = resolve_alac_bits(enc_opt)?;
            let m4a_opts = M4aEncodeOptions::new(sample_rate, channels)
                .with_bit_depth(bits)
                .with_quota(cq);
            write_m4a_file_with_options(path, samples, &m4a_opts)?;
            ContainerFormat::IsoBmff
        }
        "wv" => {
            let wv_opts = resolve_wavpack_options(sample_rate, channels, opts, cq)?;
            if opts.wvc {
                let wvc_str = replace_extension(path_str, "wvc");
                write_wavpack_hybrid_files_with_options(
                    path,
                    Path::new(&wvc_str),
                    samples,
                    &wv_opts,
                )?;
                correction_path = Some(wvc_str);
            } else {
                write_wavpack_file_with_options(path, samples, &wv_opts)?;
            }
            ContainerFormat::WavPack
        }
        _ => {
            return Err(CliError::new(
                CliErrorKind::UnsupportedFormat,
                format!("サポートされていない出力拡張子です: {path_str}"),
            ));
        }
    };

    Ok(EncodedFileSummary {
        path: String::from(path_str),
        container,
        sample_rate,
        channels,
        frames,
        correction_path,
    })
}
