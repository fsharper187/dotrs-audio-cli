use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use dotrs::System::IO::Path;
use dotrs_audio::AudioQuota;
use dotrs_audio::codec::{
    AiffEncodeOptions, AiffEncoder, AuEncodeOptions, AuEncoder, AudioEncoder, AudioStreamInfo,
    CafEncoder, CodecWriteSeek, FileWriter, FlacCompressionLevel, FlacEncodeOptions, FlacEncoder,
    M4aEncodeOptions, M4aEncoder, OggOpusEncodeOptions, OggOpusEncoder, OggVorbisEncoder,
    OpusApplication, OpusEncodeOptions, QoaEncodeOptions, QoaEncoder, VorbisEncodeOptions,
    WavEncodeOptions, WavEncoder, WavPackEncoder, WavPackHybridPairEncoder, quota_to_codec_quota,
};

use crate::error::{CliError, CliErrorKind, CliResult};
use crate::shell::command::CodecCliOptions;
use crate::tools::encode_out::{
    ensure_matching_enc, extract_extension_lower, parse_aiff_encoding, parse_au_encoding,
    parse_wav_encoding, parse_wav_mode, replace_extension, resolve_alac_bits, resolve_caf_options,
    resolve_flac_bits, resolve_opus_bitrate_bps, resolve_vorbis_quality, resolve_wavpack_options,
};

enum ActiveStreamEncoder {
    Boxed(Box<dyn AudioEncoder>),
    WavPackHybrid(WavPackHybridPairEncoder<FileWriter, FileWriter>),
}

/// リアルタイム録音仕様（`Send` 安全）です。
#[derive(Clone, Debug, PartialEq)]
pub struct RecordingSpec {
    /// 録音出力ファイルパスです。
    pub path: String,
    /// コーデック設定です。
    pub codec: CodecCliOptions,
}

impl RecordingSpec {
    /// 新しい録音仕様を構築します。
    pub fn new(path: impl Into<String>, codec: CodecCliOptions) -> Self {
        Self {
            path: path.into(),
            codec,
        }
    }
}

/// 全 11 系統ストリーミングエンコーダを統一管理するマスター録音器です。
///
/// 未確定のままドロップされた場合でも `Drop` で自動的に `finalize` を実行し、
/// ヘッダサイズ・MD5・EOS ページ・インデックス・CRC の欠損を防ぎます。
pub struct MasterStreamRecorder {
    encoder: ActiveStreamEncoder,
    path: String,
    correction_path: Option<String>,
    sample_rate: u32,
    channels: u16,
    written_frames: u64,
    finalized: bool,
}

impl MasterStreamRecorder {
    /// 出力拡張子と `CodecCliOptions` に応じてストリーミングエンコーダを開きます。
    pub fn open(
        path: Path<'_>,
        sample_rate: u32,
        channels: u16,
        codec: &CodecCliOptions,
        quota: &AudioQuota,
    ) -> CliResult<Self> {
        if channels == 0 {
            return Err(CliError::new(
                CliErrorKind::InvalidArgs,
                "録音チャンネル数は 1 以上を指定してください",
            ));
        }
        quota.validate_sample_rate(sample_rate)?;
        quota.validate_channels(channels)?;

        let path_str = path.as_str();
        let ext = extract_extension_lower(path_str);
        let cq = quota_to_codec_quota(quota);
        let enc_opt = codec.enc.as_deref();
        let mut correction_path: Option<String> = None;

        let encoder = match ext.as_str() {
            "wav" | "rf64" | "w64" => {
                let mode = parse_wav_mode(&ext, enc_opt);
                let sample_enc = parse_wav_encoding(enc_opt)?;
                let wav_opts = WavEncodeOptions::new(sample_rate, channels, sample_enc)
                    .with_container_mode(mode)
                    .with_quota(cq);
                let writer = FileWriter::create(path)?;
                let enc =
                    WavEncoder::create(Box::new(writer) as Box<dyn CodecWriteSeek>, &wav_opts)?;
                ActiveStreamEncoder::Boxed(Box::new(enc))
            }
            "aiff" | "aif" | "aifc" => {
                let sample_enc = parse_aiff_encoding(enc_opt)?;
                let aiff_opts =
                    AiffEncodeOptions::new(sample_rate, channels, sample_enc).with_quota(cq);
                let writer = FileWriter::create(path)?;
                let enc =
                    AiffEncoder::create(Box::new(writer) as Box<dyn CodecWriteSeek>, &aiff_opts)?;
                ActiveStreamEncoder::Boxed(Box::new(enc))
            }
            "au" | "snd" => {
                let sample_enc = parse_au_encoding(enc_opt)?;
                let au_opts =
                    AuEncodeOptions::new(sample_rate, channels, sample_enc).with_quota(cq);
                let writer = FileWriter::create(path)?;
                let enc = AuEncoder::create(Box::new(writer) as Box<dyn CodecWriteSeek>, &au_opts)?;
                ActiveStreamEncoder::Boxed(Box::new(enc))
            }
            "qoa" => {
                ensure_matching_enc(enc_opt, &["qoa"], "QOA")?;
                let qoa_opts = QoaEncodeOptions::new(sample_rate, channels).with_quota(cq);
                let writer = FileWriter::create(path)?;
                let enc = QoaEncoder::create(writer, &qoa_opts)?;
                ActiveStreamEncoder::Boxed(Box::new(enc))
            }
            "flac" => {
                let bits = resolve_flac_bits(enc_opt)?;
                let flac_opts = FlacEncodeOptions::new()
                    .with_sample_rate(sample_rate)
                    .with_channels(channels)
                    .with_bits_per_sample(bits)
                    .with_compression_level(FlacCompressionLevel::Level5)
                    .with_quota(cq);
                let writer = FileWriter::create(path)?;
                let enc = FlacEncoder::create(writer, &flac_opts)?;
                ActiveStreamEncoder::Boxed(Box::new(enc))
            }
            "ogg" => {
                ensure_matching_enc(enc_opt, &["vorbis", "ogg"], "Ogg Vorbis")?;
                let quality = resolve_vorbis_quality(codec);
                let mut vorbis_opts = VorbisEncodeOptions::new().with_quality(quality);
                if let Some(kbps) = codec.bitrate_kbps {
                    vorbis_opts = vorbis_opts.with_nominal_bitrate_hint(kbps.saturating_mul(1_000));
                }
                let writer = FileWriter::create(path)?;
                let enc = OggVorbisEncoder::create(writer, sample_rate, channels, &vorbis_opts)?;
                ActiveStreamEncoder::Boxed(Box::new(enc))
            }
            "opus" => {
                ensure_matching_enc(enc_opt, &["opus"], "Ogg Opus")?;
                let bps = resolve_opus_bitrate_bps(codec)?;
                let pkt_opts = OpusEncodeOptions::new()
                    .with_application(OpusApplication::Audio)
                    .with_bitrate_bps(bps);
                let opus_opts = OggOpusEncodeOptions::new().with_packet_options(pkt_opts);
                let writer = FileWriter::create(path)?;
                // OggOpusEncoder は内部で 48 kHz リサンプルを行う（48 kHz 時は直結）
                let enc = OggOpusEncoder::create(writer, sample_rate, channels, opus_opts, cq)?;
                ActiveStreamEncoder::Boxed(Box::new(enc))
            }
            "caf" => {
                let caf_opts = resolve_caf_options(enc_opt, sample_rate, channels, cq)?;
                let writer = FileWriter::create(path)?;
                let enc = CafEncoder::create(writer, &caf_opts)?;
                ActiveStreamEncoder::Boxed(Box::new(enc))
            }
            "m4a" => {
                let bits = resolve_alac_bits(enc_opt)?;
                let m4a_opts = M4aEncodeOptions::new(sample_rate, channels)
                    .with_bit_depth(bits)
                    .with_quota(cq);
                let writer = FileWriter::create(path)?;
                let enc = M4aEncoder::create(writer, &m4a_opts)?;
                ActiveStreamEncoder::Boxed(Box::new(enc))
            }
            "wv" => {
                let wv_opts = resolve_wavpack_options(sample_rate, channels, codec, cq)?;
                if codec.wvc {
                    let wvc_str = replace_extension(path_str, "wvc");
                    let wv_writer = FileWriter::create(path)?;
                    let wvc_writer = FileWriter::create(Path::new(&wvc_str))?;
                    let enc = WavPackHybridPairEncoder::create(wv_writer, wvc_writer, &wv_opts)?;
                    correction_path = Some(wvc_str);
                    ActiveStreamEncoder::WavPackHybrid(enc)
                } else {
                    let writer = FileWriter::create(path)?;
                    let enc = WavPackEncoder::create(writer, &wv_opts)?;
                    ActiveStreamEncoder::Boxed(Box::new(enc))
                }
            }
            _ => {
                return Err(CliError::new(
                    CliErrorKind::UnsupportedFormat,
                    format!("録音出力に未対応の拡張子です: {path_str}"),
                ));
            }
        };

        Ok(Self {
            encoder,
            path: String::from(path_str),
            correction_path,
            sample_rate,
            channels,
            written_frames: 0,
            finalized: false,
        })
    }

    /// 録音出力ファイルパスを返します。
    pub fn path(&self) -> &str {
        &self.path
    }

    /// WavPack ハイブリッド時の `.wvc` 補正ファイルパスを返します。
    pub fn correction_path(&self) -> Option<&str> {
        self.correction_path.as_deref()
    }

    /// 録音サンプルレートを返します。
    pub const fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// 録音チャンネル数を返します。
    pub const fn channels(&self) -> u16 {
        self.channels
    }

    /// 累計書き出しフレーム数を返します。
    pub const fn written_frames(&self) -> u64 {
        self.written_frames
    }

    /// 確定（`finalize`）済みかを返します。
    pub const fn is_finalized(&self) -> bool {
        self.finalized
    }

    /// インターリーブ `f32` フレームを逐次エンコード書き出しします。
    pub fn write_frames_f32(&mut self, interleaved: &[f32]) -> CliResult<usize> {
        if self.finalized {
            return Err(CliError::new(
                CliErrorKind::InvalidState,
                "既に確定済みのレコーダへは書き込めません",
            ));
        }
        if interleaved.is_empty() {
            return Ok(0);
        }
        let ch = self.channels as usize;
        if ch == 0 || interleaved.len() % ch != 0 {
            return Err(CliError::new(
                CliErrorKind::InvalidArgs,
                "録音フレーム長がチャンネル数の倍数になっていません",
            ));
        }
        let written = match &mut self.encoder {
            ActiveStreamEncoder::Boxed(enc) => enc.encode_frames_f32(interleaved)?,
            ActiveStreamEncoder::WavPackHybrid(enc) => enc.encode_frames_f32(interleaved)?,
        };
        self.written_frames = self.written_frames.saturating_add(written as u64);
        Ok(written)
    }

    /// ストリームを確定してヘッダ・チェックサムを書き戻します（二重呼び出し安全）。
    pub fn finalize_in_place(&mut self) -> CliResult<AudioStreamInfo> {
        if self.finalized {
            return Err(CliError::new(
                CliErrorKind::InvalidState,
                "このレコーダは既に finalize 済みです",
            ));
        }
        self.finalized = true;
        let info = match &mut self.encoder {
            ActiveStreamEncoder::Boxed(enc) => enc.finalize()?,
            ActiveStreamEncoder::WavPackHybrid(enc) => enc.finalize()?,
        };
        Ok(info)
    }

    /// 所有権を消費して安全に確定処理を行い、ストリーム情報を返します。
    pub fn finalize(mut self) -> CliResult<AudioStreamInfo> {
        self.finalize_in_place()
    }
}

impl Drop for MasterStreamRecorder {
    fn drop(&mut self) {
        if !self.finalized {
            let _ = self.finalize_in_place();
        }
    }
}
