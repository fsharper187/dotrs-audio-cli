use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use dotrs::System::IO::{File, Path, Read};
use dotrs_audio::AudioQuota;
use dotrs_audio::codec::{
    AudioDecoder, AudioStreamInfo, ContainerFormat, FileReader, FlacDecodeOptions, FlacDecoder,
    M4aTrackInfo, Mp3ChannelMode, Mp3DecodeOptions, Mp3Decoder, Mp3GaplessInfo, Mp3VbrHeaderKind,
    MpegVersion, OggStreamCodec, OpusDecoder, OpusGaplessInfo, OpusLoopInfo, SmfDecodeOptions,
    SmfDecoder, SmfFormat, SmfLoopInfo, SmfTimeDivision, VorbisDecoder, VorbisLoopInfo,
    WavPackDecoder, WaveSampleEncoding, parse_smf_file_with_quota, probe_container, probe_file,
    probe_m4a_file_with_quota, probe_ogg_file_with_quota, quota_to_codec_quota,
};

use crate::error::{CliError, CliErrorKind, CliResult};

/// FLAC 固有のメタデータ詳細情報です。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FlacDetails {
    pub min_block_size: u16,
    pub max_block_size: u16,
    pub total_samples: u64,
    pub has_md5: bool,
    pub md5_hex: String,
    pub seek_point_count: usize,
    pub vendor: Option<String>,
    pub comments: Vec<String>,
    pub has_loop_tag: bool,
}

/// Ogg Vorbis 固有のメタデータ詳細情報です。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VorbisDetails {
    pub vendor: String,
    pub nominal_bitrate_bps: i32,
    pub blocksize_0: u16,
    pub blocksize_1: u16,
    pub loop_info: Option<VorbisLoopInfo>,
    pub resolved_loop: Option<(u64, u64)>,
}

/// Ogg Opus 固有のメタデータ詳細情報です。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OpusDetails {
    pub vendor: String,
    pub pre_skip: u16,
    pub input_sample_rate: u32,
    pub output_gain_q8: i16,
    pub mapping_family: u8,
    pub gapless: OpusGaplessInfo,
    pub loop_info: Option<OpusLoopInfo>,
    pub resolved_loop: Option<(u64, u64)>,
}

/// MP3 固有のフレーム・ギャップレス詳細情報です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Mp3Details {
    pub version: MpegVersion,
    pub channel_mode: Mp3ChannelMode,
    pub bitrate_kbps: u32,
    pub sample_rate: u32,
    pub gapless: Mp3GaplessInfo,
}

/// ISO BMFF / M4A 内の 1 トラック要約です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct M4aTrackSummary {
    pub track_id: u32,
    pub codec_fourcc: [u8; 4],
    pub sample_rate: u32,
    pub channels: u16,
    pub bit_depth: u16,
    pub total_frames: u64,
    pub packet_count: usize,
    pub is_supported: bool,
}

/// WavPack 固有の詳細情報です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WavPackDetails {
    pub is_hybrid: bool,
    pub is_float: bool,
    pub has_correction_file: bool,
}

/// SMF（`.mid`）固有の詳細情報です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SmfDetails {
    pub format: SmfFormat,
    pub division: SmfTimeDivision,
    pub track_count: usize,
    pub event_count: usize,
    pub total_frames_48k: u64,
    pub loop_info: SmfLoopInfo,
}

/// コンテナ形式別の詳細情報です。
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum FormatDetails {
    Basic,
    Flac(FlacDetails),
    Vorbis(VorbisDetails),
    Opus(OpusDetails),
    Mp3(Mp3Details),
    M4a(Vec<M4aTrackSummary>),
    WavPack(WavPackDetails),
    Smf(SmfDetails),
}

/// オーディオファイル解析結果レポートです。
#[derive(Clone, Debug, PartialEq)]
pub struct AudioFileReport {
    pub path: String,
    pub file_size_bytes: u64,
    pub container: ContainerFormat,
    pub stream_info: AudioStreamInfo,
    pub duration_seconds: Option<f64>,
    pub details: FormatDetails,
}

/// `Mp3VbrHeaderKind` の表示名を返します。
pub const fn mp3_vbr_kind_name(kind: Mp3VbrHeaderKind) -> &'static str {
    match kind {
        Mp3VbrHeaderKind::None => "なし",
        Mp3VbrHeaderKind::Xing => "Xing",
        Mp3VbrHeaderKind::Info => "Info",
        Mp3VbrHeaderKind::Vbri => "VBRI",
    }
}

/// `MpegVersion` の表示名を返します。
pub const fn mpeg_version_name(version: MpegVersion) -> &'static str {
    match version {
        MpegVersion::Mpeg1 => "MPEG-1",
        MpegVersion::Mpeg2 => "MPEG-2",
        MpegVersion::Mpeg2_5 => "MPEG-2.5",
    }
}

/// `Mp3ChannelMode` の表示名を返します。
pub const fn mp3_channel_mode_name(mode: Mp3ChannelMode) -> &'static str {
    match mode {
        Mp3ChannelMode::Stereo => "Stereo",
        Mp3ChannelMode::JointStereo => "JointStereo",
        Mp3ChannelMode::DualChannel => "DualChannel",
        Mp3ChannelMode::Mono => "Mono",
    }
}

/// `WaveSampleEncoding` の表示名を返します。
pub const fn encoding_name(enc: WaveSampleEncoding) -> &'static str {
    match enc {
        WaveSampleEncoding::Alac => "ALAC",
        WaveSampleEncoding::Flac => "FLAC",
        WaveSampleEncoding::G711ALaw => "G.711 A-law",
        WaveSampleEncoding::G711MuLaw => "G.711 mu-law",
        WaveSampleEncoding::IeeeFloat32Be => "IEEE Float32 BE",
        WaveSampleEncoding::IeeeFloat32Le => "IEEE Float32 LE",
        WaveSampleEncoding::IeeeFloat64Be => "IEEE Float64 BE",
        WaveSampleEncoding::IeeeFloat64Le => "IEEE Float64 LE",
        WaveSampleEncoding::Ima4Adpcm => "IMA4 ADPCM",
        WaveSampleEncoding::ImaAdpcm => "IMA ADPCM",
        WaveSampleEncoding::LpcmI8 => "LPCM i8",
        WaveSampleEncoding::LpcmI16Be => "LPCM i16 BE",
        WaveSampleEncoding::LpcmI16Le => "LPCM i16 LE",
        WaveSampleEncoding::LpcmI24Be => "LPCM i24 BE",
        WaveSampleEncoding::LpcmI24Le => "LPCM i24 LE",
        WaveSampleEncoding::LpcmI32Be => "LPCM i32 BE",
        WaveSampleEncoding::LpcmI32Le => "LPCM i32 LE",
        WaveSampleEncoding::LpcmU8 => "LPCM u8",
        WaveSampleEncoding::Mp3 => "MP3",
        WaveSampleEncoding::MsAdpcm => "MS ADPCM",
        WaveSampleEncoding::Opus => "Opus",
        WaveSampleEncoding::Qoa => "QOA",
        WaveSampleEncoding::Smf => "SMF",
        WaveSampleEncoding::Vorbis => "Vorbis",
        WaveSampleEncoding::WavPack => "WavPack",
    }
}

fn format_md5_hex(bytes: &[u8; 16]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(32);
    for &b in bytes {
        if let Some(&hi) = HEX.get((b >> 4) as usize) {
            out.push(hi as char);
        }
        if let Some(&lo) = HEX.get((b & 0x0F) as usize) {
            out.push(lo as char);
        }
    }
    out
}

fn calc_duration_seconds(info: &AudioStreamInfo) -> Option<f64> {
    if info.sample_rate == 0 {
        return None;
    }
    let frames = info.total_frames?;
    Some((frames as f64) / (info.sample_rate as f64))
}

fn read_prefix_header(path: Path<'_>) -> CliResult<(u64, [u8; 64], usize)> {
    let mut file = File::open(path).map_err(|err| {
        CliError::new(
            CliErrorKind::Io,
            format!("ファイルを開けません: {} ({err})", path.as_str()),
        )
    })?;
    let file_size = file.len()?;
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
    Ok((file_size, buf, filled))
}

fn has_loop_comment(comments: &[String]) -> bool {
    for entry in comments {
        if let Some(eq_pos) = entry.find('=')
            && let Some(key) = entry.get(..eq_pos)
            && (key.eq_ignore_ascii_case("LOOPSTART")
                || key.eq_ignore_ascii_case("LOOP_START")
                || key.eq_ignore_ascii_case("LOOPPOINT")
                || key.eq_ignore_ascii_case("LOOPEND")
                || key.eq_ignore_ascii_case("LOOP_END")
                || key.eq_ignore_ascii_case("LOOPLENGTH")
                || key.eq_ignore_ascii_case("LOOP_LENGTH"))
        {
            return true;
        }
    }
    false
}

fn inspect_flac(path: Path<'_>, quota: &AudioQuota) -> CliResult<(AudioStreamInfo, FormatDetails)> {
    let cq = quota_to_codec_quota(quota);
    let opts = FlacDecodeOptions::new().with_quota(cq);
    let reader = FileReader::open(path)?;
    let dec = FlacDecoder::open_seekable(reader, &opts)?;
    let info = *dec.stream_info();
    let fi = dec.flac_stream_info();
    let (vendor, comments, has_loop_tag) = match dec.vorbis_comments() {
        Some(vc) => (
            Some(vc.vendor.clone()),
            vc.comments.clone(),
            has_loop_comment(&vc.comments),
        ),
        None => (None, Vec::new(), false),
    };
    let details = FormatDetails::Flac(FlacDetails {
        min_block_size: fi.min_block_size,
        max_block_size: fi.max_block_size,
        total_samples: fi.total_samples,
        has_md5: fi.has_md5(),
        md5_hex: format_md5_hex(&fi.md5_signature),
        seek_point_count: dec.seek_points().len(),
        vendor,
        comments,
        has_loop_tag,
    });
    Ok((info, details))
}

fn inspect_ogg(path: Path<'_>, quota: &AudioQuota) -> CliResult<(AudioStreamInfo, FormatDetails)> {
    let bos = probe_ogg_file_with_quota(path, quota)?;
    let cq = quota_to_codec_quota(quota);
    match bos.codec {
        OggStreamCodec::Vorbis => {
            let reader = FileReader::open(path)?;
            let dec = VorbisDecoder::open_with_quota(reader, cq)?;
            let info = *dec.stream_info();
            let loop_info = dec.loop_info();
            let resolved_loop = match (loop_info, dec.total_frames()) {
                (Some(li), Some(total)) => li.resolve_for_total_frames(total),
                _ => None,
            };
            let details = FormatDetails::Vorbis(VorbisDetails {
                vendor: String::from(dec.vendor()),
                nominal_bitrate_bps: dec.nominal_bitrate(),
                blocksize_0: dec.blocksize_0(),
                blocksize_1: dec.blocksize_1(),
                loop_info,
                resolved_loop,
            });
            Ok((info, details))
        }
        OggStreamCodec::Opus => {
            let reader = FileReader::open(path)?;
            let dec = OpusDecoder::open_with_quota(reader, cq)?;
            let info = *dec.stream_info();
            let head = dec.opus_head();
            let loop_info = dec.loop_info();
            let resolved_loop = match (loop_info, dec.total_frames()) {
                (Some(li), Some(total)) => li.resolve_for_total_frames(total),
                _ => None,
            };
            let details = FormatDetails::Opus(OpusDetails {
                vendor: String::from(dec.vendor()),
                pre_skip: head.pre_skip,
                input_sample_rate: head.input_sample_rate,
                output_gain_q8: head.output_gain_q8,
                mapping_family: head.mapping_family,
                gapless: *dec.gapless_info(),
                loop_info,
                resolved_loop,
            });
            Ok((info, details))
        }
        other => Err(CliError::new(
            CliErrorKind::UnsupportedFormat,
            format!("未対応の Ogg 論理ストリームコーデックです: {other:?}"),
        )),
    }
}

fn inspect_mp3(path: Path<'_>, quota: &AudioQuota) -> CliResult<(AudioStreamInfo, FormatDetails)> {
    let cq = quota_to_codec_quota(quota);
    let opts = Mp3DecodeOptions::new()
        .with_gapless_trim(true)
        .with_quota(cq);
    let reader = FileReader::open(path)?;
    let dec = Mp3Decoder::open_with_options(reader, &opts)?;
    let info = *dec.stream_info();
    let hdr = dec.header();
    let details = FormatDetails::Mp3(Mp3Details {
        version: hdr.version,
        channel_mode: hdr.channel_mode,
        bitrate_kbps: hdr.bitrate_kbps,
        sample_rate: hdr.sample_rate,
        gapless: *dec.gapless_info(),
    });
    Ok((info, details))
}

fn m4a_summary_from_track(t: &M4aTrackInfo) -> M4aTrackSummary {
    M4aTrackSummary {
        track_id: t.track_id,
        codec_fourcc: t.codec_fourcc,
        sample_rate: t.sample_rate,
        channels: t.channels,
        bit_depth: t.bit_depth,
        total_frames: t.total_frames,
        packet_count: t.packet_count,
        is_supported: t.is_supported,
    }
}

fn inspect_m4a(path: Path<'_>, quota: &AudioQuota) -> CliResult<(AudioStreamInfo, FormatDetails)> {
    let tracks = probe_m4a_file_with_quota(path, quota)?;
    let cq = quota_to_codec_quota(quota);
    let info = probe_file(path, &cq)?;
    let summaries = tracks.iter().map(m4a_summary_from_track).collect();
    Ok((info, FormatDetails::M4a(summaries)))
}

fn inspect_wavpack(
    path: Path<'_>,
    quota: &AudioQuota,
) -> CliResult<(AudioStreamInfo, FormatDetails)> {
    let cq = quota_to_codec_quota(quota);
    let reader = FileReader::open(path)?;
    let dec = WavPackDecoder::open(reader, &cq)?;
    let info = *dec.stream_info();
    let wvc_path = path.with_extension("wvc");
    let has_correction_file = wvc_path.is_file();
    let details = FormatDetails::WavPack(WavPackDetails {
        is_hybrid: dec.is_hybrid(),
        is_float: dec.is_float(),
        has_correction_file,
    });
    Ok((info, details))
}

fn inspect_smf(path: Path<'_>, quota: &AudioQuota) -> CliResult<(AudioStreamInfo, FormatDetails)> {
    let smf = parse_smf_file_with_quota(path, quota)?;
    let track_count = smf.tracks.len();
    let mut event_count = 0usize;
    for tr in &smf.tracks {
        event_count = event_count.saturating_add(tr.events.len());
    }
    let format = smf.format;
    let division = smf.division;
    let cq = quota_to_codec_quota(quota);
    let opts = SmfDecodeOptions::new().with_quota(cq);
    let dec = SmfDecoder::create_from_smf(smf, &opts)?;
    let info = *dec.stream_info();
    let details = FormatDetails::Smf(SmfDetails {
        format,
        division,
        track_count,
        event_count,
        total_frames_48k: dec.total_frames(),
        loop_info: *dec.loop_info(),
    });
    Ok((info, details))
}

/// 指定ファイルのマジックバイトを判別し、全 11 系統の詳細メタデータレポートを生成します。
pub fn inspect_audio_file(path: Path<'_>, quota: &AudioQuota) -> CliResult<AudioFileReport> {
    let (file_size_bytes, prefix, filled) = read_prefix_header(path)?;
    if file_size_bytes == 0 || filled == 0 {
        return Err(CliError::new(
            CliErrorKind::UnsupportedFormat,
            format!("ファイルが空です: {}", path.as_str()),
        ));
    }
    let header_slice = prefix.get(..filled).unwrap_or(&[]);
    let container = probe_container(header_slice);
    if container == ContainerFormat::Unknown {
        return Err(CliError::new(
            CliErrorKind::UnsupportedFormat,
            format!("未知のオーディオコンテナ形式です: {}", path.as_str()),
        ));
    }

    let (stream_info, details) = match container {
        ContainerFormat::Flac => inspect_flac(path, quota)?,
        ContainerFormat::Ogg => inspect_ogg(path, quota)?,
        ContainerFormat::Mp3 => inspect_mp3(path, quota)?,
        ContainerFormat::IsoBmff => inspect_m4a(path, quota)?,
        ContainerFormat::WavPack => inspect_wavpack(path, quota)?,
        ContainerFormat::Smf => inspect_smf(path, quota)?,
        ContainerFormat::Wav
        | ContainerFormat::Rf64
        | ContainerFormat::Wave64
        | ContainerFormat::Aiff
        | ContainerFormat::Aifc
        | ContainerFormat::Au
        | ContainerFormat::Qoa
        | ContainerFormat::Caf => {
            let cq = quota_to_codec_quota(quota);
            let info = probe_file(path, &cq)?;
            (info, FormatDetails::Basic)
        }
        ContainerFormat::Unknown => {
            return Err(CliError::new(
                CliErrorKind::UnsupportedFormat,
                format!("未知のオーディオコンテナ形式です: {}", path.as_str()),
            ));
        }
    };

    let duration_seconds = calc_duration_seconds(&stream_info);
    Ok(AudioFileReport {
        path: String::from(path.as_str()),
        file_size_bytes,
        container,
        stream_info,
        duration_seconds,
        details,
    })
}
