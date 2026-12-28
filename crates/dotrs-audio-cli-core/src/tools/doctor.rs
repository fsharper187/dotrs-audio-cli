use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};
use dotrs::System::Diagnostics::Stopwatch;
use dotrs::System::Environment;
use dotrs::System::IO::{Directory, Path, PathBuf};
use dotrs::System::MathF;
use dotrs_audio::codec::{
    AiffEncodeOptions, AiffSampleEncoding, AuEncodeOptions, AuSampleEncoding, CafEncodeOptions,
    FlacCompressionLevel, FlacEncodeOptions, M4aEncodeOptions, MidiChannelEvent,
    OggOpusEncodeOptions, OpusApplication, OpusEncodeOptions, QoaEncodeOptions, SmfDecodeOptions,
    SmfFile, SmfFormat, SmfMetaEvent, SmfTimbreProfile, SmfTimeDivision, SmfTrack, SmfTrackEvent,
    VorbisEncodeOptions, WavContainerMode, WavEncodeOptions, WavPackCompressionLevel,
    WavPackEncodeMode, WavPackEncodeOptions, WaveSampleEncoding, decode_audio_bytes_to_f32,
    decode_audio_file_to_f32, decode_wavpack_bytes_with_correction_to_f32,
    decode_wavpack_files_with_correction_to_f32, encode_aiff_bytes_with_options,
    encode_au_bytes_with_options, encode_caf_bytes_with_options, encode_flac_bytes_with_options,
    encode_m4a_bytes_with_options, encode_opus_bytes_with_options, encode_qoa_bytes_with_options,
    encode_smf_bytes_with_quota, encode_vorbis_bytes_with_options, encode_wav_bytes_with_options,
    encode_wavpack_bytes_with_options, encode_wavpack_hybrid_pair_bytes_with_options,
    quota_to_codec_quota, render_smf_bytes_with_options, write_wav_file_with_options,
};
use dotrs_audio::{
    ActiveBackend, AudioCaptureOptions, AudioCaptureStream, AudioOutputOptions, AudioOutputStream,
    AudioQuota, CaptureTarget, DeclickAttenuator, DeviceFallbackPolicy, DeviceSelector,
    OutputTarget, StreamingResampler, map_frame_channels, sanitize_sample_f32,
};

use crate::engine::{BgmSpec, PatchbayEngine, RecordingSpec};
use crate::error::{CliError, CliErrorKind, CliResult};
use crate::shell::command::{CodecCliOptions, FireTarget, InputRouteSpec, MidiProfileArg};
use crate::synth_edit::{SynthProject, parse_mnemonic_script, render_project_mixed};

/// ヘッドレス自己診断の 1 チェック項目結果です。
#[derive(Clone, Debug, PartialEq)]
pub struct DoctorCheckItem {
    /// カテゴリ名です。
    pub category: &'static str,
    /// チェック項目名です。
    pub name: &'static str,
    /// 合格したかどうかです。
    pub passed: bool,
    /// 詳細または失敗理由です。
    pub detail: String,
    /// 経過時間（ミリ秒）です。
    pub elapsed_ms: f64,
}

/// ヘッドレス自己診断の全体レポートです。
#[derive(Clone, Debug, PartialEq)]
pub struct DoctorReport {
    /// 全診断項目の結果一覧です。
    pub items: Vec<DoctorCheckItem>,
    /// 合格件数です。
    pub passed_count: usize,
    /// 不合格件数です。
    pub failed_count: usize,
    /// 総経過時間（ミリ秒）です。
    pub total_ms: f64,
}

fn push_check(
    items: &mut Vec<DoctorCheckItem>,
    category: &'static str,
    name: &'static str,
    f: &mut dyn FnMut() -> Result<String, String>,
) {
    let sw = Stopwatch::start_new();
    let res = f();
    let elapsed_ms = (sw.elapsed_micros().max(0) as f64) / 1_000.0f64;
    let (passed, detail) = match res {
        Ok(msg) => (true, msg),
        Err(msg) => (false, msg),
    };
    items.push(DoctorCheckItem {
        category,
        name,
        passed,
        detail,
        elapsed_ms,
    });
}

fn make_diag_pcm(frames: usize, channels: u16, sample_rate: u32) -> Vec<f32> {
    let ch = channels as usize;
    let mut out = Vec::with_capacity(frames.saturating_mul(ch));
    let sr = sample_rate as f32;
    let tau = MathF::TAU;
    let mut i = 0usize;
    while i < frames {
        let t = (i as f32) / sr;
        let s = MathF::sin(tau * 440.0f32 * t) * 0.4f32;
        let mut c = 0usize;
        while c < ch {
            out.push(if c % 2 == 0 { s } else { s * 0.8f32 });
            c = c.saturating_add(1);
        }
        i = i.saturating_add(1);
    }
    out
}

fn build_minimal_mp3_bytes() -> Vec<u8> {
    let header = [0xFFu8, 0xFB, 0x94, 0x00];
    let mut out = Vec::with_capacity(768);
    let mut i = 0usize;
    while i < 2 {
        out.extend_from_slice(&header);
        out.resize(out.len().saturating_add(380), 0x00u8);
        i = i.saturating_add(1);
    }
    out
}

fn build_minimal_smf_bytes(quota: &AudioQuota) -> Result<Vec<u8>, String> {
    let mut smf = SmfFile::new(SmfFormat::Format0, SmfTimeDivision::TicksPerQuarter(480));
    let mut track = SmfTrack::new();
    track.push(SmfTrackEvent::meta(0, SmfMetaEvent::SetTempo(500_000)));
    track.push(SmfTrackEvent::channel(
        0,
        MidiChannelEvent::NoteOn {
            channel: 0,
            note: 60,
            velocity: 100,
        },
    ));
    track.push(SmfTrackEvent::channel(
        120,
        MidiChannelEvent::NoteOff {
            channel: 0,
            note: 60,
            velocity: 0,
        },
    ));
    track.push(SmfTrackEvent::meta(0, SmfMetaEvent::EndOfTrack));
    smf.tracks.push(track);
    encode_smf_bytes_with_quota(&smf, quota).map_err(|e| format!("SMF 生成失敗: {e}"))
}

fn hash_f32_bits(samples: &[f32]) -> u64 {
    let mut h = dotrs::System::IO::Hashing::XxHash64::new();
    for &s in samples {
        h.update(&s.to_bits().to_le_bytes());
    }
    h.finalize()
}

fn check_safety_valves(items: &mut Vec<DoctorCheckItem>, quota: &AudioQuota) {
    let cat = "安全弁";

    push_check(
        items,
        cat,
        "安全弁1: リサンプル+ch変換",
        &mut || {
            let src = make_diag_pcm(441, 1, 44_100);
            let mut resampler = StreamingResampler::create_with_quota(44_100, 48_000, 1, quota)
                .map_err(|e| format!("リサンプラ作成失敗: {e}"))?;
            let mut cursor = 0usize;
            let mut mono_frame = [0.0f32; 1];
            let mut stereo_frame = [0.0f32; 2];
            let mut out_frames = 0usize;
            while out_frames < 1_000 {
                let ok = resampler.next_frame(&mut mono_frame, |dst| {
                    let Some(&v) = src.get(cursor) else {
                        return false;
                    };
                    if let Some(slot) = dst.first_mut() {
                        *slot = v;
                    }
                    cursor = cursor.saturating_add(1);
                    true
                });
                if !ok {
                    break;
                }
                map_frame_channels(&mono_frame, &mut stereo_frame);
                if stereo_frame.iter().any(|&v| !v.is_finite()) {
                    return Err(String::from("変換後に非有限サンプルが発生しました"));
                }
                out_frames = out_frames.saturating_add(1);
            }
            if out_frames < 470 || out_frames > 490 {
                return Err(format!("出力フレーム数が想定範囲外です: {out_frames}"));
            }
            Ok(format!("44.1k/1ch -> 48k/2ch: {out_frames} frames"))
        },
    );

    push_check(
        items,
        cat,
        "安全弁2: DeclickAttenuator 減衰",
        &mut || {
            let mut dec = DeclickAttenuator::new(2, 8);
            dec.observe_active_frame(&[0.8f32, -0.8f32]);
            let mut frame = [0.0f32; 2];
            let mut prev_abs = 1.0f32;
            let mut i = 0usize;
            while i < 10 {
                dec.fill_underrun_frame(&mut frame);
                let cur_abs = frame.first().copied().unwrap_or(0.0f32).abs();
                if cur_abs > prev_abs + 1.0e-6f32 {
                    return Err(format!(
                        "単調減衰違反: step={i} prev={prev_abs} cur={cur_abs}"
                    ));
                }
                prev_abs = cur_abs;
                i = i.saturating_add(1);
            }
            if prev_abs != 0.0f32 {
                return Err(format!("減衰終了後に無音到達していません: {prev_abs}"));
            }
            Ok(String::from("枯渇後 8 frame で単調減衰→0.0 到達"))
        },
    );

    push_check(items, cat, "安全弁3: sanitize_sample_f32", &mut || {
        let z_nan = sanitize_sample_f32(f32::NAN);
        let z_pinf = sanitize_sample_f32(f32::INFINITY);
        let z_ninf = sanitize_sample_f32(f32::NEG_INFINITY);
        let z_neg0 = sanitize_sample_f32(-0.0f32);
        let hi = sanitize_sample_f32(1.5f32);
        let lo = sanitize_sample_f32(-1.5f32);
        if z_nan.to_bits() != 0
            || z_pinf.to_bits() != 0
            || z_ninf.to_bits() != 0
            || z_neg0.to_bits() != 0
        {
            return Err(String::from("NaN/Inf/-0.0 の +0.0 正規化に失敗しました"));
        }
        if hi != 1.0f32 || lo != -1.0f32 {
            return Err(format!("クランプ結果が不正です: hi={hi} lo={lo}"));
        }
        Ok(String::from("NaN/±Inf/-0.0 -> +0.0, ±1.5 -> ±1.0"))
    });

    push_check(
        items,
        cat,
        "安全弁4: FallbackToNull 安全退避",
        &mut || {
            let selector =
                DeviceSelector::ByNameSubstring(String::from("dotrs-doctor-nonexistent-device"));
            let opts = AudioOutputOptions::new()
                .with_sample_rate(48_000)
                .with_channels(2)
                .with_target(OutputTarget::Hardware)
                .with_device(selector)
                .with_fallback_policy(DeviceFallbackPolicy::FallbackToNull);
            let mut stream = AudioOutputStream::create(&opts)
                .map_err(|e| format!("FallbackToNull 起動失敗: {e}"))?;
            let backend = stream.active_backend();
            stream.close();
            if backend != ActiveBackend::Null {
                return Err(format!(
                    "退避先バックエンドが Null ではありません: {backend:?}"
                ));
            }
            Ok(String::from("不存在 ID -> ActiveBackend::Null 退避確認"))
        },
    );
}

fn verify_roundtrip_bytes(name: &str, bytes: &[u8], quota: &AudioQuota) -> Result<String, String> {
    let (info, pcm) =
        decode_audio_bytes_to_f32(bytes, quota).map_err(|e| format!("{name} 復号失敗: {e}"))?;
    if pcm.is_empty() || info.sample_rate == 0 || info.channels == 0 {
        return Err(format!("{name} 復号結果が空です"));
    }
    if pcm.iter().any(|&s| !s.is_finite()) {
        return Err(format!("{name} 復号波形に非有限値があります"));
    }
    Ok(format!("{} bytes -> {} samples", bytes.len(), pcm.len()))
}

fn check_codecs(items: &mut Vec<DoctorCheckItem>, quota: &AudioQuota) {
    let cat = "コーデック";
    let cq = quota_to_codec_quota(quota);
    let sr = 48_000u32;
    let ch = 2u16;
    let pcm = make_diag_pcm(2_400, ch, sr);

    push_check(items, cat, "WAV PCM16 往復", &mut || {
        let opts = WavEncodeOptions::new(sr, ch, WaveSampleEncoding::LpcmI16Le).with_quota(cq);
        let bytes = encode_wav_bytes_with_options(&pcm, &opts).map_err(|e| format!("{e}"))?;
        verify_roundtrip_bytes("WAV", &bytes, quota)
    });
    push_check(items, cat, "RF64 往復", &mut || {
        let opts = WavEncodeOptions::new(sr, ch, WaveSampleEncoding::LpcmI16Le)
            .with_container_mode(WavContainerMode::Rf64)
            .with_quota(cq);
        let bytes = encode_wav_bytes_with_options(&pcm, &opts).map_err(|e| format!("{e}"))?;
        verify_roundtrip_bytes("RF64", &bytes, quota)
    });
    push_check(items, cat, "Wave64 往復", &mut || {
        let opts = WavEncodeOptions::new(sr, ch, WaveSampleEncoding::LpcmI16Le)
            .with_container_mode(WavContainerMode::Wave64)
            .with_quota(cq);
        let bytes = encode_wav_bytes_with_options(&pcm, &opts).map_err(|e| format!("{e}"))?;
        verify_roundtrip_bytes("Wave64", &bytes, quota)
    });
    push_check(items, cat, "AIFF PCM16 往復", &mut || {
        let opts = AiffEncodeOptions::new(sr, ch, AiffSampleEncoding::LpcmI16Be).with_quota(cq);
        let bytes = encode_aiff_bytes_with_options(&pcm, &opts).map_err(|e| format!("{e}"))?;
        verify_roundtrip_bytes("AIFF", &bytes, quota)
    });
    push_check(items, cat, "AIFC IMA4 往復", &mut || {
        let opts = AiffEncodeOptions::new(sr, ch, AiffSampleEncoding::Ima4Adpcm).with_quota(cq);
        let bytes = encode_aiff_bytes_with_options(&pcm, &opts).map_err(|e| format!("{e}"))?;
        verify_roundtrip_bytes("AIFC", &bytes, quota)
    });
    push_check(items, cat, "AU PCM16 往復", &mut || {
        let opts = AuEncodeOptions::new(sr, ch, AuSampleEncoding::LpcmI16Be).with_quota(cq);
        let bytes = encode_au_bytes_with_options(&pcm, &opts).map_err(|e| format!("{e}"))?;
        verify_roundtrip_bytes("AU", &bytes, quota)
    });
    push_check(items, cat, "QOA 往復", &mut || {
        let opts = QoaEncodeOptions::new(sr, ch).with_quota(cq);
        let bytes = encode_qoa_bytes_with_options(&pcm, &opts).map_err(|e| format!("{e}"))?;
        verify_roundtrip_bytes("QOA", &bytes, quota)
    });
    push_check(items, cat, "FLAC 往復", &mut || {
        let opts = FlacEncodeOptions::new()
            .with_sample_rate(sr)
            .with_channels(ch)
            .with_bits_per_sample(16)
            .with_compression_level(FlacCompressionLevel::Level5)
            .with_quota(cq);
        let bytes = encode_flac_bytes_with_options(&pcm, &opts).map_err(|e| format!("{e}"))?;
        verify_roundtrip_bytes("FLAC", &bytes, quota)
    });
    push_check(items, cat, "Ogg Vorbis 往復", &mut || {
        let opts = VorbisEncodeOptions::new().with_quality(0.5);
        let bytes = encode_vorbis_bytes_with_options(&pcm, sr, ch, &opts, quota)
            .map_err(|e| format!("{e}"))?;
        verify_roundtrip_bytes("Vorbis", &bytes, quota)
    });
    push_check(items, cat, "MP3 2フレーム復号", &mut || {
        let bytes = build_minimal_mp3_bytes();
        verify_roundtrip_bytes("MP3", &bytes, quota)
    });
    push_check(items, cat, "Ogg Opus 往復", &mut || {
        let pkt = OpusEncodeOptions::new()
            .with_application(OpusApplication::Audio)
            .with_bitrate_bps(64_000);
        let opts = OggOpusEncodeOptions::new().with_packet_options(pkt);
        let bytes = encode_opus_bytes_with_options(&pcm, sr, ch, &opts, quota)
            .map_err(|e| format!("{e}"))?;
        verify_roundtrip_bytes("Opus", &bytes, quota)
    });
    push_check(items, cat, "ALAC CAF 往復", &mut || {
        let opts = CafEncodeOptions::new(sr, ch)
            .with_alac_bit_depth(16)
            .with_quota(cq);
        let bytes = encode_caf_bytes_with_options(&pcm, &opts).map_err(|e| format!("{e}"))?;
        verify_roundtrip_bytes("CAF", &bytes, quota)
    });
    push_check(items, cat, "ALAC M4A 往復", &mut || {
        let opts = M4aEncodeOptions::new(sr, ch)
            .with_bit_depth(16)
            .with_quota(cq);
        let bytes = encode_m4a_bytes_with_options(&pcm, &opts).map_err(|e| format!("{e}"))?;
        verify_roundtrip_bytes("M4A", &bytes, quota)
    });
    push_check(items, cat, "WavPack Lossless 往復", &mut || {
        let opts = WavPackEncodeOptions::new(sr, ch)
            .with_compression_level(WavPackCompressionLevel::Normal)
            .with_quota(cq);
        let bytes = encode_wavpack_bytes_with_options(&pcm, &opts).map_err(|e| format!("{e}"))?;
        verify_roundtrip_bytes("WavPack", &bytes, quota)
    });
    push_check(items, cat, "WavPack Hybrid+.wvc 完全可逆", &mut || {
        let opts = WavPackEncodeOptions::new(sr, ch)
            .with_compression_level(WavPackCompressionLevel::Normal)
            .with_mode(WavPackEncodeMode::hybrid_kbps(192, sr, ch, true))
            .with_quota(cq);
        let lossless_bytes = encode_wavpack_bytes_with_options(
            &pcm,
            &WavPackEncodeOptions::new(sr, ch).with_quota(cq),
        )
        .map_err(|e| format!("{e}"))?;
        let (_li, ref_pcm) =
            decode_audio_bytes_to_f32(&lossless_bytes, quota).map_err(|e| format!("{e}"))?;
        let (wv, wvc) = encode_wavpack_hybrid_pair_bytes_with_options(&pcm, &opts)
            .map_err(|e| format!("{e}"))?;
        let (_ci, corr_pcm) = decode_wavpack_bytes_with_correction_to_f32(&wv, &wvc, quota)
            .map_err(|e| format!("{e}"))?;
        if ref_pcm.len() != corr_pcm.len() {
            return Err(format!(
                "長さが不一致です: lossless={} hybrid+wvc={}",
                ref_pcm.len(),
                corr_pcm.len()
            ));
        }
        let max_diff = ref_pcm
            .iter()
            .zip(corr_pcm.iter())
            .map(|(&a, &b)| (a - b).abs())
            .fold(0.0f32, f32::max);
        if max_diff != 0.0f32 {
            return Err(format!("可逆復元誤差が 0 ではありません: {max_diff}"));
        }
        Ok(format!(
            "wv={}B + wvc={}B (max_diff=0.0)",
            wv.len(),
            wvc.len()
        ))
    });
    push_check(items, cat, "SMF gm/nes 2モード描画", &mut || {
        let smf_bytes = build_minimal_smf_bytes(quota)?;
        let gm_opts = SmfDecodeOptions::new()
            .with_sample_rate(48_000)
            .with_timbre_profile(SmfTimbreProfile::GeneralSynth)
            .with_quota(cq);
        let nes_opts = SmfDecodeOptions::new()
            .with_sample_rate(48_000)
            .with_timbre_profile(SmfTimbreProfile::ChiptuneNes)
            .with_quota(cq);
        let (_gi, gm_pcm) =
            render_smf_bytes_with_options(&smf_bytes, &gm_opts).map_err(|e| format!("{e}"))?;
        let (_ni, nes_pcm) =
            render_smf_bytes_with_options(&smf_bytes, &nes_opts).map_err(|e| format!("{e}"))?;
        if gm_pcm.is_empty() || nes_pcm.is_empty() {
            return Err(String::from("SMF レンダリング結果が空です"));
        }
        let h_gm = hash_f32_bits(&gm_pcm);
        let h_nes = hash_f32_bits(&nes_pcm);
        if h_gm == h_nes {
            return Err(String::from("gm と nes の出力ハッシュが同一です"));
        }
        Ok(format!("gm={h_gm:016x} / nes={h_nes:016x}"))
    });
}

fn check_synth_determinism(items: &mut Vec<DoctorCheckItem>, quota: &AudioQuota) {
    push_check(
        items,
        "シンセ",
        "ニーモニック決定論 (XxHash64)",
        &mut || {
            let script = "\
OSC:  sine 440Hz 0.05s
NES:  pulse C5 0.05s duty=25
SFX:  chime seed=7 dur=0.05s pitch=660Hz
MML:  p1 t150 o4 l16 cde
END:
";
            let mut p1 = SynthProject::new();
            let mut p2 = SynthProject::new();
            parse_mnemonic_script(script, &mut p1).map_err(|e| format!("{e}"))?;
            parse_mnemonic_script(script, &mut p2).map_err(|e| format!("{e}"))?;
            let c1 = render_project_mixed(&p1, quota).map_err(|e| format!("{e}"))?;
            let c2 = render_project_mixed(&p2, quota).map_err(|e| format!("{e}"))?;
            let h1 = c1.digest_xxhash64();
            let h2 = c2.digest_xxhash64();
            if h1 != h2 {
                return Err(format!("決定論不一致: {h1:016x} != {h2:016x}"));
            }
            Ok(format!("{} frames / xxhash64={h1:016x}", c1.frames))
        },
    );
}

fn check_memory_io(items: &mut Vec<DoctorCheckItem>) {
    push_check(
        items,
        "Memory I/O",
        "出力・録音ストリーム往復",
        &mut || {
            let out_opts = AudioOutputOptions::new()
                .with_sample_rate(48_000)
                .with_channels(2)
                .with_target(OutputTarget::Memory)
                .with_simulated_device_format(48_000, 2);
            let mut out_stream =
                AudioOutputStream::create(&out_opts).map_err(|e| format!("出力作成失敗: {e}"))?;
            let tone = make_diag_pcm(64, 2, 48_000);
            let written = out_stream
                .write_frames_f32(&tone)
                .map_err(|e| format!("出力書込失敗: {e}"))?;
            let pumped_out = out_stream
                .pump_device_frames(64)
                .map_err(|e| format!("出力ポンプ失敗: {e}"))?;
            let cap_len = out_stream.captured_device_samples().len();
            out_stream.close();
            if written == 0 || pumped_out == 0 || cap_len == 0 {
                return Err(format!(
                    "出力ストリーム疎通不良: written={written} pumped={pumped_out} cap={cap_len}"
                ));
            }

            let cap_opts = AudioCaptureOptions::new()
                .with_sample_rate(48_000)
                .with_channels(2)
                .with_target(CaptureTarget::Memory)
                .with_simulated_device_format(48_000, 2);
            let mut cap_stream =
                AudioCaptureStream::create(&cap_opts).map_err(|e| format!("録音作成失敗: {e}"))?;
            let injected = cap_stream
                .inject_memory_device_frames_f32(&tone)
                .map_err(|e| format!("録音注入失敗: {e}"))?;
            let pumped_in = cap_stream
                .pump_device_frames(64)
                .map_err(|e| format!("録音ポンプ失敗: {e}"))?;
            let mut recv = vec![0.0f32; tone.len()];
            let read_frames = cap_stream
                .read_frames_f32(&mut recv)
                .map_err(|e| format!("録音読取失敗: {e}"))?;
            cap_stream.close();
            if injected == 0 || pumped_in == 0 || read_frames == 0 {
                return Err(format!(
                    "録音ストリーム疎通不良: injected={injected} pumped={pumped_in} read={read_frames}"
                ));
            }
            Ok(format!(
                "out={pumped_out}fr({cap_len}s) / cap={read_frames}fr"
            ))
        },
    );
}

struct DoctorTempDir {
    path: PathBuf,
}

static DOCTOR_TEMP_SEQ: AtomicU64 = AtomicU64::new(1);

impl DoctorTempDir {
    // bcrypt.dll 非リンク維持のため、OS 乱数 API を使わず PID・稼働時刻・連番で一意化する
    fn create() -> Result<Self, String> {
        let base = Environment::get_var("TMPDIR")
            .filter(|s| !s.is_empty())
            .or_else(|| Environment::get_var("TEMP").filter(|s| !s.is_empty()))
            .or_else(|| Environment::get_var("TMP").filter(|s| !s.is_empty()))
            .map(|s| PathBuf::from(s.as_str()))
            .or_else(|| Environment::current_dir().ok())
            .ok_or_else(|| String::from("一時ディレクトリ基準パスを取得できません"))?;
        let pid = Environment::process_id();
        let tick = Environment::tick_count64();
        let mut attempt = 0u32;
        while attempt < 32 {
            let seq = DOCTOR_TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
            let name = format!("dotrs-audio-cli-doctor-{pid}-{tick}-{seq}");
            let candidate = base.as_path().join(&name);
            match Directory::create(&candidate) {
                Ok(()) => return Ok(Self { path: candidate }),
                Err(_) => attempt = attempt.saturating_add(1),
            }
        }
        Err(String::from(
            "自己診断用一時ディレクトリの作成に失敗しました",
        ))
    }

    fn path(&self) -> Path<'_> {
        self.path.as_path()
    }
}

impl Drop for DoctorTempDir {
    fn drop(&mut self) {
        let _ = Directory::delete_all(&self.path);
    }
}

fn check_three_bus_live_record(items: &mut Vec<DoctorCheckItem>, quota: &AudioQuota) {
    push_check(
        items,
        "3 バス録音合成",
        "BGM+MIC+SYNTH -> FLAC & WavPack+.wvc",
        &mut || {
            let tmp = DoctorTempDir::create()?;
            let bgm_path = tmp.path().join("bgm.wav");
            let flac_path = tmp.path().join("mix.flac");
            let wv_path = tmp.path().join("mix.wv");
            let wvc_path = tmp.path().join("mix.wvc");

            let pcm = make_diag_pcm(9_600, 2, 48_000);
            let wav_opts = WavEncodeOptions::new(48_000, 2, WaveSampleEncoding::LpcmI16Le)
                .with_quota(quota_to_codec_quota(quota));
            write_wav_file_with_options(&bgm_path, &pcm, &wav_opts)
                .map_err(|e| format!("BGM WAV 作成失敗: {e}"))?;

            let mut engine = PatchbayEngine::new(*quota);
            engine.load_bgm(BgmSpec::new(bgm_path.as_str(), true, MidiProfileArg::Gm));
            engine
                .set_input_route(InputRouteSpec::Memory(880.0))
                .map_err(|e| format!("入力ルート設定失敗: {e}"))?;
            engine
                .set_output_file_route(RecordingSpec::new(
                    flac_path.as_str(),
                    CodecCliOptions::default(),
                ))
                .map_err(|e| format!("FLAC 録音ルート設定失敗: {e}"))?;
            engine
                .start()
                .map_err(|e| format!("FLAC 録音エンジン起動失敗: {e}"))?;
            let _ = engine.fire(FireTarget::Preset(String::from("laser")), 0.8, 0.0, 1.0);
            engine.wait_ms(80);
            engine.stop();

            let (flac_info, flac_pcm) = decode_audio_file_to_f32(&flac_path, quota)
                .map_err(|e| format!("FLAC 再デコード失敗: {e}"))?;
            if flac_pcm.is_empty() || flac_pcm.iter().any(|&s| !s.is_finite()) {
                return Err(String::from("FLAC 録音結果が空または非有限値を含みます"));
            }
            let flac_peak = flac_pcm.iter().map(|&s| s.abs()).fold(0.0f32, f32::max);
            if flac_peak <= 1.0e-4f32 {
                return Err(String::from("FLAC 録音結果が無音です"));
            }

            let wv_codec = CodecCliOptions {
                enc: Some(String::from("hybrid")),
                bitrate_kbps: Some(192),
                wvc: true,
                midi_profile: MidiProfileArg::Gm,
                quality: None,
            };
            engine
                .set_output_file_route(RecordingSpec::new(wv_path.as_str(), wv_codec))
                .map_err(|e| format!("WavPack 録音ルート設定失敗: {e}"))?;
            engine
                .start()
                .map_err(|e| format!("WavPack 録音エンジン起動失敗: {e}"))?;
            let _ = engine.fire(FireTarget::Preset(String::from("laser")), 0.8, 0.0, 1.0);
            engine.wait_ms(80);
            engine.stop();

            let (wv_info, wv_pcm) =
                decode_wavpack_files_with_correction_to_f32(&wv_path, &wvc_path, quota)
                    .map_err(|e| format!("WavPack+.wvc 再デコード失敗: {e}"))?;
            if wv_pcm.is_empty() || wv_pcm.iter().any(|&s| !s.is_finite()) {
                return Err(String::from("WavPack 録音結果が空または非有限値を含みます"));
            }
            let wv_peak = wv_pcm.iter().map(|&s| s.abs()).fold(0.0f32, f32::max);
            if wv_peak <= 1.0e-4f32 {
                return Err(String::from("WavPack 録音結果が無音です"));
            }

            Ok(format!(
                "flac={}fr(peak={flac_peak:.2}) / wv+wvc={}fr(peak={wv_peak:.2})",
                flac_info.total_frames.unwrap_or(0),
                wv_info.total_frames.unwrap_or(0)
            ))
        },
    );
}

/// 実機デバイス非依存でヘッドレス自己診断を実行し、全項目レポートを返します。
pub fn run_doctor_report(quota: &AudioQuota) -> DoctorReport {
    let total_sw = Stopwatch::start_new();
    let mut items = Vec::with_capacity(24);
    check_safety_valves(&mut items, quota);
    check_codecs(&mut items, quota);
    check_synth_determinism(&mut items, quota);
    check_memory_io(&mut items);
    check_three_bus_live_record(&mut items, quota);

    let mut passed_count = 0usize;
    let mut failed_count = 0usize;
    for item in &items {
        if item.passed {
            passed_count = passed_count.saturating_add(1);
        } else {
            failed_count = failed_count.saturating_add(1);
        }
    }
    let total_ms = (total_sw.elapsed_micros().max(0) as f64) / 1_000.0f64;

    DoctorReport {
        items,
        passed_count,
        failed_count,
        total_ms,
    }
}

/// 実機デバイス非依存でヘッドレス自己診断を実行し、1 件でも FAIL があればエラーを返します。
pub fn run_doctor(quota: &AudioQuota) -> CliResult<DoctorReport> {
    let report = run_doctor_report(quota);
    if report.failed_count > 0 {
        let mut first_fail = String::new();
        for item in &report.items {
            if !item.passed {
                first_fail = format!("[{}] {}: {}", item.category, item.name, item.detail);
                break;
            }
        }
        return Err(CliError::new(
            CliErrorKind::Internal,
            format!(
                "自己診断で {} 件の FAIL が検出されました ({first_fail})",
                report.failed_count
            ),
        ));
    }
    Ok(report)
}
