use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use dotrs::System::IO::Hashing::XxHash64;
use dotrs::System::IO::TempDirectory;
use dotrs::System::MathF;
use dotrs_audio::codec::{
    MidiChannelEvent, SmfFile, SmfFormat, SmfMetaEvent, SmfTimeDivision, SmfTrack, SmfTrackEvent,
    VorbisEncodeOptions, WavEncodeOptions, WavPackEncodeMode, WavPackEncodeOptions,
    WaveSampleEncoding, write_smf_file_with_quota, write_vorbis_file_with_options,
    write_wav_file_with_options, write_wavpack_hybrid_files_with_options,
};
use dotrs_audio::{AudioQuota, DeviceFallbackPolicy, DriveMode, LinuxBackendPolicy, ShareMode};
use dotrs_audio_cli_core::engine::{BackendSettings, MasterFormat};
use dotrs_audio_cli_core::shell::{BufferOutput, CliSession};
use dotrs_audio_cli_core::synth_edit::{SynthProject, parse_mnemonic_script, render_project_mixed};

fn check_true(cond: bool, msg: &str) -> Result<(), String> {
    if cond { Ok(()) } else { Err(String::from(msg)) }
}

fn make_sine_pcm(frames: usize, channels: usize, sample_rate: u32, freq_hz: f32) -> Vec<f32> {
    let mut out = Vec::with_capacity(frames.saturating_mul(channels));
    let sr = sample_rate as f32;
    let tau = core::f32::consts::TAU;
    let mut i = 0usize;
    while i < frames {
        let phase = (i as f32) * freq_hz / sr;
        let frac = phase - (phase as i32 as f32);
        let s = MathF::sin(frac * tau) * 0.4f32;
        let mut ch = 0usize;
        while ch < channels {
            out.push(s);
            ch = ch.saturating_add(1);
        }
        i = i.saturating_add(1);
    }
    out
}

fn build_test_smf() -> SmfFile {
    let mut smf = SmfFile::new(SmfFormat::Format0, SmfTimeDivision::TicksPerQuarter(480));
    let mut track = SmfTrack::new();
    track.push(SmfTrackEvent::meta(0, SmfMetaEvent::SetTempo(500_000)));
    track.push(SmfTrackEvent::channel(
        0,
        MidiChannelEvent::ProgramChange {
            channel: 0,
            program: 0,
        },
    ));
    track.push(SmfTrackEvent::channel(
        0,
        MidiChannelEvent::NoteOn {
            channel: 0,
            note: 60,
            velocity: 100,
        },
    ));
    track.push(SmfTrackEvent::channel(
        240,
        MidiChannelEvent::NoteOff {
            channel: 0,
            note: 60,
            velocity: 0,
        },
    ));
    track.push(SmfTrackEvent::channel(
        0,
        MidiChannelEvent::NoteOn {
            channel: 0,
            note: 64,
            velocity: 100,
        },
    ));
    track.push(SmfTrackEvent::channel(
        240,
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

fn hash_f32_slice(samples: &[f32]) -> u64 {
    let mut hasher = XxHash64::new();
    for &s in samples {
        hasher.update(&s.to_bits().to_le_bytes());
    }
    hasher.finalize()
}

pub fn test_engine_output_memory_wav_and_vol_pan() -> Result<(), String> {
    let tmp = TempDirectory::create().map_err(|e| format!("TempDirectory 作成失敗: {e}"))?;
    let wav_path = tmp.path().join("tone.wav");
    let pcm = make_sine_pcm(24_000, 2, 48_000, 440.0);
    write_wav_file_with_options(
        &wav_path,
        &pcm,
        &WavEncodeOptions::new(48_000, 2, WaveSampleEncoding::LpcmI16Le),
    )
    .map_err(|e| format!("WAV 生成失敗: {e}"))?;

    let mut session = CliSession::new(true);
    let mut out = BufferOutput::new();
    let script = format!(
        "out memory; bgm load \"{}\"; vol bgm 0.5; pan bgm -1.0; start; wait 60; pause; wait 20; resume; wait 40; status; stop",
        wav_path.as_str()
    );
    let errs = session.execute_line(&script, &mut out);
    check_true(
        errs == 0 && out.errors.is_empty(),
        &format!("WAV memory 再生エラー: {:?}", out.errors),
    )?;

    let captured = session.take_memory_output_samples();
    check_true(
        captured.len() >= 1_024,
        &format!("捕捉サンプル数が不足しています: {}", captured.len()),
    )?;

    let mut peak_l = 0.0f32;
    let mut peak_r = 0.0f32;
    for pair in captured.chunks_exact(2) {
        let l = pair.first().copied().unwrap_or(0.0).abs();
        let r = pair.get(1).copied().unwrap_or(0.0).abs();
        if l > peak_l {
            peak_l = l;
        }
        if r > peak_r {
            peak_r = r;
        }
    }
    check_true(
        peak_l > 0.05f32 && peak_l > peak_r * 10.0f32,
        &format!("左パン振り切りが反映されていません: peak_l={peak_l}, peak_r={peak_r}"),
    )?;
    check_true(
        !session.engine().is_running(),
        "stop 後にエンジンが停止していません",
    )?;
    Ok(())
}

pub fn test_engine_bgm_seek_and_seamless_loop() -> Result<(), String> {
    let tmp = TempDirectory::create().map_err(|e| format!("TempDirectory 作成失敗: {e}"))?;
    let ogg_path = tmp.path().join("loop_bgm.ogg");
    let quota = AudioQuota::new();
    let pcm = make_sine_pcm(4_800, 1, 48_000, 523.25);
    let vorbis_opts = VorbisEncodeOptions::new().with_loop_region(240, 2_400);
    write_vorbis_file_with_options(&ogg_path, &pcm, 48_000, 1, &vorbis_opts, &quota)
        .map_err(|e| format!("Vorbis ループ音源生成失敗: {e}"))?;

    let mut session = CliSession::new(true);
    let mut out = BufferOutput::new();
    let script = format!(
        "out memory; bgm load \"{}\" --loop; start; wait 20; seek frame:600; wait bgm-end; wait 30; stop",
        ogg_path.as_str()
    );
    let errs = session.execute_line(&script, &mut out);
    check_true(
        errs == 0 && out.errors.is_empty(),
        &format!("Vorbis ループ再生エラー: {:?}", out.errors),
    )?;

    let snap = session.engine().telemetry_snapshot();
    check_true(
        snap.bgm_completed_loops >= 1,
        &format!(
            "ループ折り返し回数が不足しています: loops={}",
            snap.bgm_completed_loops
        ),
    )?;

    let captured = session.take_memory_output_samples();
    let mut nonzero_frames = 0usize;
    for pair in captured.chunks_exact(2) {
        let l = pair.first().copied().unwrap_or(0.0).abs();
        let r = pair.get(1).copied().unwrap_or(0.0).abs();
        if l > 1.0e-4f32 || r > 1.0e-4f32 {
            nonzero_frames = nonzero_frames.saturating_add(1);
        }
    }
    check_true(
        nonzero_frames >= 512,
        &format!("ループ出力の非無音フレームが不足しています: {nonzero_frames}"),
    )?;
    Ok(())
}

pub fn test_engine_bgm_wavpack_wvc_and_smf_profiles() -> Result<(), String> {
    let tmp = TempDirectory::create().map_err(|e| format!("TempDirectory 作成失敗: {e}"))?;
    let quota = AudioQuota::new();

    // WavPack .wv + .wvc 自動ペア再生
    let wv_path = tmp.path().join("hybrid_bgm.wv");
    let wvc_path = tmp.path().join("hybrid_bgm.wvc");
    let pcm = make_sine_pcm(4_800, 2, 48_000, 330.0);
    let wv_opts =
        WavPackEncodeOptions::new(48_000, 2).with_mode(WavPackEncodeMode::hybrid_bps(4.0, true));
    write_wavpack_hybrid_files_with_options(&wv_path, &wvc_path, &pcm, &wv_opts)
        .map_err(|e| format!("WavPack hybrid 生成失敗: {e}"))?;

    let mut s_wv = CliSession::new(true);
    let mut out_wv = BufferOutput::new();
    let cmd_wv = format!(
        "out memory; bgm load \"{}\"; start; wait bgm-end; stop",
        wv_path.as_str()
    );
    let e_wv = s_wv.execute_line(&cmd_wv, &mut out_wv);
    check_true(
        e_wv == 0 && out_wv.errors.is_empty(),
        &format!("WavPack .wvc 再生エラー: {:?}", out_wv.errors),
    )?;
    let wv_samples = s_wv.take_memory_output_samples();
    check_true(
        wv_samples.iter().any(|&v| v.abs() > 1.0e-3f32),
        "WavPack .wvc 再生出力が無音です",
    )?;

    // SMF gm vs nes 2 モード再生と出力ダイジェスト差異
    let smf_path = tmp.path().join("bgm_test.mid");
    let smf = build_test_smf();
    write_smf_file_with_quota(&smf_path, &smf, &quota).map_err(|e| format!("SMF 生成失敗: {e}"))?;

    let mut s_gm = CliSession::new(true);
    let mut out_gm = BufferOutput::new();
    let cmd_gm = format!(
        "out memory; bgm load \"{}\" --midi gm; start; wait bgm-end; stop",
        smf_path.as_str()
    );
    let e_gm = s_gm.execute_line(&cmd_gm, &mut out_gm);
    check_true(
        e_gm == 0 && out_gm.errors.is_empty(),
        &format!("SMF gm 再生エラー: {:?}", out_gm.errors),
    )?;
    let gm_samples = s_gm.take_memory_output_samples();
    check_true(
        gm_samples.iter().any(|&v| v.abs() > 1.0e-3f32),
        "SMF gm 出力が無音です",
    )?;

    let mut s_nes = CliSession::new(true);
    let mut out_nes = BufferOutput::new();
    let cmd_nes = format!(
        "out memory; bgm load \"{}\" --midi nes; start; wait bgm-end; stop",
        smf_path.as_str()
    );
    let e_nes = s_nes.execute_line(&cmd_nes, &mut out_nes);
    check_true(
        e_nes == 0 && out_nes.errors.is_empty(),
        &format!("SMF nes 再生エラー: {:?}", out_nes.errors),
    )?;
    let nes_samples = s_nes.take_memory_output_samples();
    check_true(
        nes_samples.iter().any(|&v| v.abs() > 1.0e-3f32),
        "SMF nes 出力が無音です",
    )?;

    let min_len = gm_samples.len().min(nes_samples.len()).min(16_384);
    let hash_gm = hash_f32_slice(gm_samples.get(..min_len).unwrap_or(&[]));
    let hash_nes = hash_f32_slice(nes_samples.get(..min_len).unwrap_or(&[]));
    check_true(
        hash_gm != hash_nes,
        "SMF gm と nes の出力ダイジェストが一致してしまいました",
    )?;
    Ok(())
}

pub fn test_engine_backend_two_layer_options() -> Result<(), String> {
    let mut session = CliSession::new(true);
    let mut out = BufferOutput::new();
    let errs = session.execute_line(
        "backend drive polling; backend winshare exclusive; backend linux alsa-then-pulse; backend frames 1024; backend fallback null",
        &mut out,
    );
    check_true(
        errs == 0 && out.errors.is_empty(),
        &format!("backend コマンド列エラー: {:?}", out.errors),
    )?;

    let b: &BackendSettings = session.engine().backend_settings();
    check_true(b.drive_mode == DriveMode::Polling, "drive_mode 不一致")?;
    check_true(
        b.win_share_mode == ShareMode::Exclusive,
        "win_share_mode 不一致",
    )?;
    check_true(
        b.linux_policy == LinuxBackendPolicy::AlsaThenPulse,
        "linux_policy 不一致",
    )?;
    check_true(b.buffer_frames == 1_024, "buffer_frames 不一致")?;
    check_true(
        b.fallback_policy == DeviceFallbackPolicy::FallbackToNull,
        "fallback_policy 不一致",
    )?;

    let quota = AudioQuota::new();
    let opts = b
        .build_output_options(
            dotrs_audio::OutputTarget::Memory,
            None,
            MasterFormat::new(),
            &quota,
        )
        .map_err(|e| format!("build_output_options 失敗: {e}"))?;
    check_true(
        opts.drive_mode() == DriveMode::Polling
            && opts.windows().share_mode() == ShareMode::Exclusive
            && opts.linux().backend() == LinuxBackendPolicy::AlsaThenPulse
            && opts.buffer_frames() == 1_024
            && opts.fallback_policy() == DeviceFallbackPolicy::FallbackToNull,
        "AudioOutputOptions への 2 層反映不一致",
    )?;
    Ok(())
}

pub fn test_default_hardware_buffer_and_multibar_4ch_script() -> Result<(), String> {
    let backend = BackendSettings::new();
    let session = CliSession::new(false);
    check_true(
        backend.buffer_frames == 4_096 && session.settings().buffer_frames == 4_096,
        &format!(
            "既定 buffer_frames が 4096 ではありません: backend={} session={}",
            backend.buffer_frames,
            session.settings().buffer_frames
        ),
    )?;

    // 完全オリジナルの 24 小節（96 拍）・4ch 同時演奏スクリプト（t150 ≒ 38.4 秒 / 48 kHz ≒ 1,843,200 フレーム）
    let script = "\
CFG:  rate=48000 ch=2 master=0.85 dac=nonlinear
MML:  p1 t150 o5 l4 c d e g f e d c e g a g f e d c g f e d c d e f g f e d c2. r4 c d e g f e d c e g a g f e d c g f e d c d e f g f e d c2. r4 c d e g f e d c e g a g f e d c g f e d c d e f g f e d c2. r4
MIX:  at=0ms vol=0.7 pan=-0.2
MML:  p2 t150 o4 l4 e f g b a g f e g b >c< b a g f e b a g f e f g a b a g f e2. r4 e f g b a g f e g b >c< b a g f e b a g f e f g a b a g f e2. r4 e f g b a g f e g b >c< b a g f e b a g f e f g a b a g f e2. r4
MIX:  at=0ms vol=0.55 pan=0.2
MML:  tri t150 o3 l2 c g a f c g f g c g a f c g f g c g a f c g f g c g a f c g f g c g a f c g f g c g a f c g c1
MIX:  at=0ms vol=0.8 pan=0.0
MML:  noise t150 o4 l4 c r c r c r c r c r c r c r c r c r c r c r c r c r c r c r c r c r c r c r c r c r c r c r c r c r c r c r c r c r c r c r c r c r c r c r c r c r c r c r c r c r c r c r c r c r c r c r c r
MIX:  at=0ms vol=0.3 pan=0.0
END:
";
    let mut project = SynthProject::new();
    let saw_end = parse_mnemonic_script(script, &mut project)
        .map_err(|e| format!("24 小節 4ch スクリプトパース失敗: {e}"))?;
    check_true(saw_end, "スクリプトに END: がありません")?;
    check_true(
        project.voices.len() == 4,
        &format!("ボイス数が 4 ではありません: {}", project.voices.len()),
    )?;

    let quota = AudioQuota::new();
    let clip = render_project_mixed(&project, &quota)
        .map_err(|e| format!("24 小節 4ch スクリプトレンダリング失敗: {e}"))?;
    check_true(
        (1_800_000..=1_900_000).contains(&clip.frames),
        &format!(
            "想定 24 小節フレーム範囲 (1800000..=1900000) 外です: frames={}",
            clip.frames
        ),
    )?;

    let mut peak = 0.0f32;
    for &s in &clip.samples {
        if !s.is_finite() || !(-1.0f32..=1.0f32).contains(&s) {
            return Err(format!("不正サンプル値を検出しました: {s}"));
        }
        let a = s.abs();
        if a > peak {
            peak = a;
        }
    }
    check_true(
        peak > 0.1f32,
        &format!("出力ピークが小さすぎます: peak={peak}"),
    )?;
    Ok(())
}
