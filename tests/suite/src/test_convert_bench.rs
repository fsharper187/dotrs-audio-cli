use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use dotrs::System::IO::Hashing::XxHash64;
use dotrs::System::IO::{File, TempDirectory};
use dotrs::System::MathF;
use dotrs_audio::AudioQuota;
use dotrs_audio::codec::{
    MidiChannelEvent, SmfFile, SmfFormat, SmfMetaEvent, SmfTimeDivision, SmfTrack, SmfTrackEvent,
    WavEncodeOptions, WaveSampleEncoding, decode_audio_file_to_f32, decode_wavpack_file_to_f32,
    quota_to_codec_quota, write_smf_file_with_quota, write_wav_file_with_options,
};
use dotrs_audio_cli_core::CliErrorKind;
use dotrs_audio_cli_core::shell::{BufferOutput, CliSession, CodecCliOptions, MidiProfileArg};
use dotrs_audio_cli_core::tools::{convert_audio_file, run_bench, run_doctor};

fn check_true(cond: bool, msg: &str) -> Result<(), String> {
    if cond { Ok(()) } else { Err(String::from(msg)) }
}

fn make_complex_stereo(frames: usize, sample_rate: u32) -> Vec<f32> {
    let mut out = Vec::with_capacity(frames.saturating_mul(2));
    let sr = sample_rate as f32;
    let tau = MathF::TAU;
    let mut i = 0usize;
    while i < frames {
        let t = (i as f32) / sr;
        let frac = (i as f32) / (frames as f32);
        let a = MathF::sin(tau * 440.0f32 * t) * 0.45f32;
        let b = MathF::sin(tau * 880.0f32 * t) * 0.25f32;
        let c = MathF::sin(tau * (220.0f32 * t + 330.0f32 * t * frac)) * 0.25f32;
        out.push((a + b + c) * 0.6f32);
        out.push((a * 0.85f32 - b * 0.7f32 + c) * 0.6f32);
        i = i.saturating_add(1);
    }
    out
}

fn make_minimal_mp3_2frames() -> Vec<u8> {
    let header = [0xFFu8, 0xFB, 0x94, 0x00];
    let mut out = Vec::with_capacity(768);
    let mut f = 0usize;
    while f < 2 {
        out.extend_from_slice(&header);
        out.resize(out.len().saturating_add(380), 0x00u8);
        f = f.saturating_add(1);
    }
    out
}

fn make_test_smf() -> SmfFile {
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
        180,
        MidiChannelEvent::NoteOn {
            channel: 0,
            note: 64,
            velocity: 96,
        },
    ));
    track.push(SmfTrackEvent::channel(
        180,
        MidiChannelEvent::NoteOff {
            channel: 0,
            note: 60,
            velocity: 0,
        },
    ));
    track.push(SmfTrackEvent::channel(
        120,
        MidiChannelEvent::NoteOff {
            channel: 0,
            note: 64,
            velocity: 0,
        },
    ));
    track.push(SmfTrackEvent::meta(0, SmfMetaEvent::EndOfTrack));
    smf.tracks.push(track);
    smf
}

fn hash_f32_bits(samples: &[f32]) -> u64 {
    let mut h = XxHash64::new();
    for &s in samples {
        h.update(&s.to_bits().to_le_bytes());
    }
    h.finalize()
}

fn has_audible_signal(samples: &[f32]) -> bool {
    samples.iter().any(|&s| s.abs() > 1.0e-4f32)
}

pub fn test_convert_roundtrip_all_encoders() -> Result<(), String> {
    let tmp = TempDirectory::create().map_err(|e| format!("TempDirectory 作成失敗: {e}"))?;
    let dir = tmp.path();
    let quota = AudioQuota::new();
    let cq = quota_to_codec_quota(&quota);

    let sr = 48_000u32;
    let ch = 2u16;
    let pcm = make_complex_stereo(4_800, sr);
    let src_path = dir.join("src.wav");
    let wav_opts = WavEncodeOptions::new(sr, ch, WaveSampleEncoding::LpcmI16Le).with_quota(cq);
    write_wav_file_with_options(src_path.as_path(), &pcm, &wav_opts)
        .map_err(|e| format!("入力 WAV 作成失敗: {e}"))?;

    let targets: &[(&str, Option<&str>)] = &[
        ("out_pcm16.wav", Some("pcm16")),
        ("out_f32.wav", Some("f32")),
        ("out_ima.wav", Some("ima-adpcm")),
        ("out_ms.wav", Some("ms-adpcm")),
        ("out_rf64.rf64", Some("rf64")),
        ("out_w64.w64", Some("w64")),
        ("out_pcm16.aiff", Some("pcm16")),
        ("out_ima4.aifc", Some("ima4")),
        ("out_pcm16.au", Some("pcm16")),
        ("out.qoa", None),
        ("out_16.flac", Some("flac16")),
        ("out_24.flac", Some("flac24")),
        ("out.ogg", None),
        ("out.opus", None),
        ("out_alac16.caf", Some("alac16")),
        ("out_lpcm16.caf", Some("lpcm16")),
        ("out_f32.caf", Some("f32")),
        ("out_alac16.m4a", Some("alac16")),
        ("out_lossless.wv", Some("lossless")),
        ("out_f32.wv", Some("f32")),
    ];

    for &(file_name, enc_opt) in targets {
        let out_path = dir.join(file_name);
        let codec = CodecCliOptions {
            enc: enc_opt.map(String::from),
            ..CodecCliOptions::default()
        };
        let report = convert_audio_file(
            src_path.as_path(),
            out_path.as_path(),
            None,
            None,
            &codec,
            &quota,
        )
        .map_err(|e| format!("{file_name} 変換失敗: {e}"))?;
        check_true(
            report.output_bytes > 0 && report.frames > 0,
            &format!("{file_name} の出力サイズまたはフレーム数が 0 です"),
        )?;

        let (info, decoded) = decode_audio_file_to_f32(out_path.as_path(), &quota)
            .map_err(|e| format!("{file_name} 再デコード失敗: {e}"))?;
        check_true(
            info.sample_rate == sr && info.channels == ch,
            &format!(
                "{file_name} のレート/ch 不一致: {}Hz/{}ch",
                info.sample_rate, info.channels
            ),
        )?;
        check_true(
            has_audible_signal(&decoded),
            &format!("{file_name} の再デコード波形が無音です"),
        )?;
    }

    // 未知の --enc 指定は UnsupportedFormat で明確に拒否
    let bad_path = dir.join("bad.flac");
    let bad_codec = CodecCliOptions {
        enc: Some(String::from("unknown_enc")),
        ..CodecCliOptions::default()
    };
    let bad_res = convert_audio_file(
        src_path.as_path(),
        bad_path.as_path(),
        None,
        None,
        &bad_codec,
        &quota,
    );
    match bad_res {
        Ok(_) => return Err(String::from("未知 --enc がエラーになりませんでした")),
        Err(err) => check_true(
            err.kind() == CliErrorKind::UnsupportedFormat,
            &format!("未知 --enc のエラー種別が不正です: {:?}", err.kind()),
        )?,
    }

    Ok(())
}

pub fn test_convert_resample_and_channel_map() -> Result<(), String> {
    let tmp = TempDirectory::create().map_err(|e| format!("TempDirectory 作成失敗: {e}"))?;
    let dir = tmp.path();
    let quota = AudioQuota::new();
    let cq = quota_to_codec_quota(&quota);

    let src_sr = 44_100u32;
    let src_frames = 4_410usize;
    let pcm = make_complex_stereo(src_frames, src_sr);
    let src_path = dir.join("src_44k_st.wav");
    let wav_opts = WavEncodeOptions::new(src_sr, 2, WaveSampleEncoding::LpcmI16Le).with_quota(cq);
    write_wav_file_with_options(src_path.as_path(), &pcm, &wav_opts)
        .map_err(|e| format!("44.1kHz WAV 作成失敗: {e}"))?;

    let flac_path = dir.join("dst_48k_mono.flac");
    let report = convert_audio_file(
        src_path.as_path(),
        flac_path.as_path(),
        Some(48_000),
        Some(1),
        &CodecCliOptions::default(),
        &quota,
    )
    .map_err(|e| format!("リサンプル+ch 変換失敗: {e}"))?;

    check_true(
        report.src_sample_rate == 44_100
            && report.src_channels == 2
            && report.dst_sample_rate == 48_000
            && report.dst_channels == 1,
        "変換レポートの入出力レート/ch が不正です",
    )?;
    check_true(
        report.frames >= 4_780 && report.frames <= 4_810,
        &format!("推定フレーム数が想定範囲外です: {}", report.frames),
    )?;

    let (info, decoded) = decode_audio_file_to_f32(flac_path.as_path(), &quota)
        .map_err(|e| format!("FLAC 再デコード失敗: {e}"))?;
    check_true(
        info.sample_rate == 48_000 && info.channels == 1,
        "FLAC 出力ヘッダのレート/ch が一致しません",
    )?;
    check_true(has_audible_signal(&decoded), "FLAC 出力波形が無音です")?;

    // Opus 特則: 44.1kHz 入力を明示 --rate なしで .opus 変換すると 48kHz へ自動リサンプル
    let opus_path = dir.join("auto_48k.opus");
    let opus_report = convert_audio_file(
        src_path.as_path(),
        opus_path.as_path(),
        None,
        None,
        &CodecCliOptions::default(),
        &quota,
    )
    .map_err(|e| format!("Opus 自動リサンプル変換失敗: {e}"))?;
    check_true(
        opus_report.dst_sample_rate == 48_000 && opus_report.note.is_some(),
        "Opus 自動リサンプルのレポート記録が不正です",
    )?;

    Ok(())
}

pub fn test_convert_wavpack_hybrid_wvc_lossless() -> Result<(), String> {
    let tmp = TempDirectory::create().map_err(|e| format!("TempDirectory 作成失敗: {e}"))?;
    let dir = tmp.path();
    let quota = AudioQuota::new();
    let cq = quota_to_codec_quota(&quota);

    let sr = 48_000u32;
    let ch = 2u16;
    let pcm = make_complex_stereo(4_800, sr);
    let src_wav = dir.join("src_wv.wav");
    let wav_opts = WavEncodeOptions::new(sr, ch, WaveSampleEncoding::LpcmI16Le).with_quota(cq);
    write_wav_file_with_options(src_wav.as_path(), &pcm, &wav_opts)
        .map_err(|e| format!("入力 WAV 作成失敗: {e}"))?;

    let wv_path = dir.join("hybrid.wv");
    let wvc_path = dir.join("hybrid.wvc");
    let hybrid_codec = CodecCliOptions {
        enc: Some(String::from("hybrid")),
        bitrate_kbps: Some(192),
        wvc: true,
        ..CodecCliOptions::default()
    };
    let enc_report = convert_audio_file(
        src_wav.as_path(),
        wv_path.as_path(),
        None,
        None,
        &hybrid_codec,
        &quota,
    )
    .map_err(|e| format!("WavPack hybrid+wvc 変換失敗: {e}"))?;

    check_true(
        enc_report.correction_path.is_some()
            && enc_report.correction_bytes > 0
            && wvc_path.is_file(),
        ".wvc 補正ファイルが生成されませんでした",
    )?;

    // 1. .wv 単体復号は正常終了すること（非可逆コア）
    let (_li, lossy_pcm) = decode_wavpack_file_to_f32(wv_path.as_path(), &quota)
        .map_err(|e| format!(".wv 単体復号失敗: {e}"))?;
    check_true(has_audible_signal(&lossy_pcm), ".wv 単体復号波形が無音です")?;

    // 2. .wv + .wvc 自動検出 convert で .wav(f32) へ復元し、元 PCM16 復号波形と完全一致を確認
    let restored_wav = dir.join("restored.wav");
    let f32_codec = CodecCliOptions {
        enc: Some(String::from("f32")),
        ..CodecCliOptions::default()
    };
    let dec_report = convert_audio_file(
        wv_path.as_path(),
        restored_wav.as_path(),
        None,
        None,
        &f32_codec,
        &quota,
    )
    .map_err(|e| format!(".wv+.wvc 自動検出変換失敗: {e}"))?;
    check_true(
        dec_report.used_wvc_correction,
        ".wvc 補正ファイルが自動適用されませんでした",
    )?;

    let (_ri, ref_pcm) = decode_audio_file_to_f32(src_wav.as_path(), &quota)
        .map_err(|e| format!("基準 WAV 再復号失敗: {e}"))?;
    let (_di, restored_pcm) = decode_audio_file_to_f32(restored_wav.as_path(), &quota)
        .map_err(|e| format!("復元 WAV 再復号失敗: {e}"))?;

    check_true(
        ref_pcm.len() == restored_pcm.len(),
        &format!(
            "復元サンプル長が一致しません: {} != {}",
            ref_pcm.len(),
            restored_pcm.len()
        ),
    )?;
    let max_diff = ref_pcm
        .iter()
        .zip(restored_pcm.iter())
        .map(|(&a, &b)| (a - b).abs())
        .fold(0.0f32, f32::max);
    check_true(
        max_diff <= 1.0e-6f32,
        &format!(".wv+.wvc 可逆復元誤差が許容超過です: {max_diff}"),
    )?;

    Ok(())
}

pub fn test_convert_mp3_and_smf_profiles() -> Result<(), String> {
    let tmp = TempDirectory::create().map_err(|e| format!("TempDirectory 作成失敗: {e}"))?;
    let dir = tmp.path();
    let quota = AudioQuota::new();

    // 最小有効 MP3 2 フレーム -> FLAC 変換
    let mp3_path = dir.join("min.mp3");
    let mp3_bytes = make_minimal_mp3_2frames();
    File::write_all_bytes(mp3_path.as_path(), &mp3_bytes)
        .map_err(|e| format!("MP3 書き出し失敗: {e}"))?;

    let mp3_flac = dir.join("min_from_mp3.flac");
    let mp3_rep = convert_audio_file(
        mp3_path.as_path(),
        mp3_flac.as_path(),
        None,
        None,
        &CodecCliOptions::default(),
        &quota,
    )
    .map_err(|e| format!("MP3 -> FLAC 変換失敗: {e}"))?;
    check_true(
        mp3_rep.frames > 0 && mp3_rep.output_bytes > 0,
        "MP3 -> FLAC 変換結果が空です",
    )?;

    // SMF -> --midi gm / --midi nes
    let smf_path = dir.join("song.mid");
    let smf = make_test_smf();
    write_smf_file_with_quota(smf_path.as_path(), &smf, &quota)
        .map_err(|e| format!("SMF 書き出し失敗: {e}"))?;

    let gm_wav = dir.join("song_gm.wav");
    let nes_wav = dir.join("song_nes.wav");
    let gm_codec = CodecCliOptions {
        midi_profile: MidiProfileArg::Gm,
        ..CodecCliOptions::default()
    };
    let nes_codec = CodecCliOptions {
        midi_profile: MidiProfileArg::Nes,
        ..CodecCliOptions::default()
    };

    convert_audio_file(
        smf_path.as_path(),
        gm_wav.as_path(),
        None,
        None,
        &gm_codec,
        &quota,
    )
    .map_err(|e| format!("SMF gm -> WAV 変換失敗: {e}"))?;
    convert_audio_file(
        smf_path.as_path(),
        nes_wav.as_path(),
        None,
        None,
        &nes_codec,
        &quota,
    )
    .map_err(|e| format!("SMF nes -> WAV 変換失敗: {e}"))?;

    let (_gi, gm_pcm) = decode_audio_file_to_f32(gm_wav.as_path(), &quota)
        .map_err(|e| format!("gm WAV 復号失敗: {e}"))?;
    let (_ni, nes_pcm) = decode_audio_file_to_f32(nes_wav.as_path(), &quota)
        .map_err(|e| format!("nes WAV 復号失敗: {e}"))?;

    check_true(
        has_audible_signal(&gm_pcm) && has_audible_signal(&nes_pcm),
        "SMF 変換結果が無音です",
    )?;
    check_true(
        hash_f32_bits(&gm_pcm) != hash_f32_bits(&nes_pcm),
        "SMF gm と nes の出力ハッシュが同一です",
    )?;

    Ok(())
}

pub fn test_bench_all_15_targets() -> Result<(), String> {
    let quota = AudioQuota::new();
    let r1 = run_bench(None, &quota).map_err(|e| format!("bench 1 回目失敗: {e}"))?;
    let r2 = run_bench(None, &quota).map_err(|e| format!("bench 2 回目失敗: {e}"))?;

    check_true(
        r1.rows.len() == 15 && r2.rows.len() == 15,
        &format!("bench 行数が 15 ではありません: {}", r1.rows.len()),
    )?;

    for (row1, row2) in r1.rows.iter().zip(r2.rows.iter()) {
        check_true(
            row1.output_bytes > 0 && row1.ratio_pct > 0.0f64,
            &format!("{} のサイズ/圧縮率が不正です", row1.name),
        )?;
        check_true(
            row1.crc32 == row2.crc32 && row1.xxhash64 == row2.xxhash64,
            &format!(
                "{} の決定論ハッシュが一致しません: {:08x}/{:016x} vs {:08x}/{:016x}",
                row1.name, row1.crc32, row1.xxhash64, row2.crc32, row2.xxhash64
            ),
        )?;
    }

    let mut session = CliSession::new(true);
    let mut out = BufferOutput::new();
    let errs = session.execute_line("bench", &mut out);
    check_true(
        errs == 0 && out.lines.len() >= 17,
        "REPL 経由 bench コマンド出力が不十分です",
    )?;

    Ok(())
}

pub fn test_doctor_headless_all_pass() -> Result<(), String> {
    let quota = AudioQuota::new();
    let report = run_doctor(&quota).map_err(|e| format!("doctor 失敗: {e}"))?;

    check_true(
        report.failed_count == 0 && report.passed_count == report.items.len(),
        &format!(
            "doctor に失敗項目があります: pass={} fail={}",
            report.passed_count, report.failed_count
        ),
    )?;
    check_true(
        report.items.len() >= 22,
        &format!("doctor 項目数が想定より少ないです: {}", report.items.len()),
    )?;

    let mut session = CliSession::new(true);
    let mut out = BufferOutput::new();
    let errs = session.execute_line("doctor", &mut out);
    check_true(
        errs == 0 && !out.lines.is_empty(),
        "REPL 経由 doctor コマンドが失敗しました",
    )?;

    Ok(())
}
