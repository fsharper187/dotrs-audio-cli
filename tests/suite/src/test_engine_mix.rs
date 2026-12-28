use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use dotrs::System::IO::TempDirectory;
use dotrs::System::MathF;
use dotrs_audio::codec::{WavEncodeOptions, WaveSampleEncoding, write_wav_file_with_options};
use dotrs_audio::{
    AudioQuota, CaptureMode, CaptureTarget, DeviceFallbackPolicy, DriveMode, LinuxBackendPolicy,
    ShareMode,
};
use dotrs_audio_cli_core::engine::{BackendSettings, MasterFormat};
use dotrs_audio_cli_core::shell::{BufferOutput, CliSession, InputRouteSpec};

fn check_true(cond: bool, msg: &str) -> Result<(), String> {
    if cond { Ok(()) } else { Err(String::from(msg)) }
}

fn make_sine_pcm(
    frames: usize,
    channels: usize,
    sample_rate: u32,
    freq_hz: f32,
    amp: f32,
) -> Vec<f32> {
    let mut out = Vec::with_capacity(frames.saturating_mul(channels));
    let sr = sample_rate as f32;
    let tau = core::f32::consts::TAU;
    let mut i = 0usize;
    while i < frames {
        let phase = (i as f32) * freq_hz / sr;
        let frac = phase - (phase as i32 as f32);
        let s = MathF::sin(frac * tau) * amp;
        let mut ch = 0usize;
        while ch < channels {
            out.push(s);
            ch = ch.saturating_add(1);
        }
        i = i.saturating_add(1);
    }
    out
}

fn peak_abs(samples: &[f32]) -> f32 {
    let mut peak = f32::from_bits(0);
    for &s in samples {
        let a = s.abs();
        if a > peak {
            peak = a;
        }
    }
    peak
}

fn rms_energy(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return f32::from_bits(0);
    }
    let mut sum = 0.0f64;
    for &s in samples {
        let v = s as f64;
        sum += v * v;
    }
    MathF::sqrt((sum / (samples.len() as f64)) as f32)
}

fn verify_finite_unit_range(samples: &[f32]) -> Result<(), String> {
    for (idx, &s) in samples.iter().enumerate() {
        if !s.is_finite() {
            return Err(format!("サンプル idx={idx} が非有限値です: {s}"));
        }
        if !(-1.0f32..=1.0f32).contains(&s) {
            return Err(format!("サンプル idx={idx} が [-1.0, 1.0] 範囲外です: {s}"));
        }
    }
    Ok(())
}

pub fn test_engine_mic_live_toggle_mix() -> Result<(), String> {
    let mut session = CliSession::new(true);
    let mut out = BufferOutput::new();

    // 開始前に mic off を明示した場合は起動後も false を維持する
    let pre_off = session.execute_line(
        "out memory; mic off; in memory 1000; start; wait 60",
        &mut out,
    );
    check_true(
        pre_off == 0 && out.errors.is_empty(),
        &format!("mic off 起動エラー: {:?}", out.errors),
    )?;
    let snap_off = session.engine().telemetry_snapshot();
    check_true(
        !snap_off.mic_enabled,
        "開始前の mic off 指定が起動後に維持されていません",
    )?;
    let off_samples = session.take_memory_output_samples();
    check_true(!off_samples.is_empty(), "mic off 区間の出力が空です")?;
    verify_finite_unit_range(&off_samples)?;
    let off_rms = rms_energy(&off_samples);
    check_true(
        off_rms < 0.001f32,
        &format!("mic off 区間のエネルギーが大きすぎます: rms={off_rms}"),
    )?;
    let frames_after_off = snap_off.output_frames;
    check_true(
        frames_after_off > 0,
        "mic off 区間で出力フレームが進んでいません",
    )?;

    // 稼働中に in コマンドを実行すると InvalidState で安全に拒否されること
    let err_in_running = session.execute_line("in none", &mut out);
    check_true(
        err_in_running == 1,
        "エンジン稼働中の in ルート変更が拒否されませんでした",
    )?;

    // ライブ mic on へ切り替えて 1000 Hz 信号が明確に混入することを確認
    out.errors.clear();
    let e_on = session.execute_line("mic on; wait 80", &mut out);
    check_true(
        e_on == 0 && out.errors.is_empty(),
        &format!("ライブ mic on エラー: {:?}", out.errors),
    )?;
    let snap_on = session.engine().telemetry_snapshot();
    check_true(
        snap_on.mic_enabled,
        "mic on 後にテレメトリが有効になっていません",
    )?;
    check_true(
        snap_on.output_frames > frames_after_off,
        "mic on 切替後に出力フレームが進行していません",
    )?;

    let on_samples = session.take_memory_output_samples();
    check_true(!on_samples.is_empty(), "mic on 区間の出力が空です")?;
    verify_finite_unit_range(&on_samples)?;
    let on_peak = peak_abs(&on_samples);
    let on_rms = rms_energy(&on_samples);
    check_true(
        on_peak > 0.1f32 && on_rms > 0.05f32,
        &format!("mic on 区間で十分な信号が出力されません: peak={on_peak} rms={on_rms}"),
    )?;

    // 再度 mic off へ切り替えてもフレームが途切れず進行し、終端側が無音化することを確認
    let e_off2 = session.execute_line("mic off; wait 80; status; stop", &mut out);
    check_true(
        e_off2 == 0 && out.errors.is_empty(),
        &format!("再 mic off エラー: {:?}", out.errors),
    )?;
    let off2_samples = session.take_memory_output_samples();
    verify_finite_unit_range(&off2_samples)?;
    check_true(
        off2_samples.len() >= 1_024,
        "再 mic off 区間の出力サンプルが不足しています",
    )?;
    let tail_start = off2_samples.len().saturating_sub(512);
    let tail = off2_samples.get(tail_start..).unwrap_or(&[]);
    let tail_rms = rms_energy(tail);
    check_true(
        tail_rms < 0.001f32,
        &format!("再 mic off 後の末尾が無音へ減衰していません: tail_rms={tail_rms}"),
    )?;

    // 未指定時は in memory 設定直後に既定で mic_enabled = true になることも確認
    let mut session2 = CliSession::new(true);
    let mut out2 = BufferOutput::new();
    let e2 = session2.execute_line("out memory; in memory 880; start; wait 60; stop", &mut out2);
    check_true(
        e2 == 0 && out2.errors.is_empty(),
        &format!("既定 mic on 起動エラー: {:?}", out2.errors),
    )?;
    let default_on_samples = session2.take_memory_output_samples();
    check_true(
        peak_abs(&default_on_samples) > 0.1f32,
        "in memory 既定起動でマイク信号が混入していません",
    )?;
    Ok(())
}

pub fn test_engine_synth_slot_fire_and_sfx_polyphony() -> Result<(), String> {
    let tmp = TempDirectory::create().map_err(|e| format!("TempDirectory 作成失敗: {e}"))?;
    let bgm_path = tmp.path().join("quiet_bgm.wav");
    let bgm_pcm = make_sine_pcm(48_000, 2, 48_000, 220.0, 0.12);
    write_wav_file_with_options(
        &bgm_path,
        &bgm_pcm,
        &WavEncodeOptions::new(48_000, 2, WaveSampleEncoding::LpcmI16Le),
    )
    .map_err(|e| format!("BGM WAV 生成失敗: {e}"))?;

    let mut session = CliSession::new(true);
    let mut out = BufferOutput::new();

    // synth ニーモニックエディタで波形を作成し slot 1 へ登録
    let synth_lines = [
        "synth",
        "CFG:  rate=48000 ch=2 master=0.8",
        "OSC:  sine 880Hz 0.20s amp=0.9",
        "END:",
        "slot 1",
        "done",
    ];
    for line in synth_lines {
        let errs = session.execute_line(line, &mut out);
        check_true(
            errs == 0 && out.errors.is_empty(),
            &format!("synth 登録エラー ({line}): {:?}", out.errors),
        )?;
    }

    // 3 バス同時加算（BGM + in memory 660 + fire slot 1 + fire laser）
    let start_script = format!(
        "out memory; in memory 660; bgm load \"{}\" --loop; vol bgm 0.4; vol mic 0.3; vol synth 0.9; start; wait 40",
        bgm_path.as_str()
    );
    let e_start = session.execute_line(&start_script, &mut out);
    check_true(
        e_start == 0 && out.errors.is_empty(),
        &format!("3 バス起動エラー: {:?}", out.errors),
    )?;
    let _ = session.take_memory_output_samples();

    // 連続重ね撃ちして active_synth_voices の一時増加を確認
    let fire_script = "fire 1 --vol 0.9 --pan -0.8; fire laser --vol 0.8 --pan 0.8 --pitch 1.25; fire blip; fire chime; fire impact";
    let e_fire = session.execute_line(fire_script, &mut out);
    check_true(
        e_fire == 0 && out.errors.is_empty(),
        &format!("fire 発音エラー: {:?}", out.errors),
    )?;

    let mut max_voices = 0u32;
    let mut step = 0usize;
    while step < 25 {
        session.engine().wait_ms(10);
        let snap = session.engine().telemetry_snapshot();
        if snap.active_synth_voices > max_voices {
            max_voices = snap.active_synth_voices;
        }
        step = step.saturating_add(1);
    }
    check_true(
        max_voices >= 1,
        &format!("fire 後に active_synth_voices が増加しませんでした: max={max_voices}"),
    )?;

    let active_samples = session.take_memory_output_samples();
    check_true(!active_samples.is_empty(), "3 バス合成出力が空です")?;
    verify_finite_unit_range(&active_samples)?;
    let mix_peak = peak_abs(&active_samples);
    check_true(
        mix_peak > 0.15f32,
        &format!("3 バス合成ピークが低すぎます: peak={mix_peak}"),
    )?;

    // 発音終了後に active_synth_voices が 0 へ戻ることを確認
    let mut settled = false;
    let mut wait_idx = 0usize;
    while wait_idx < 100 {
        session.engine().wait_ms(20);
        let snap = session.engine().telemetry_snapshot();
        if snap.active_synth_voices == 0 {
            settled = true;
            break;
        }
        wait_idx = wait_idx.saturating_add(1);
    }
    check_true(
        settled,
        "発音終了後に active_synth_voices が 0 へ戻りませんでした",
    )?;

    // 16 ボイス超え（ボイススチール）でも非パニックかつ範囲内出力を確認
    let mut steel_idx = 0usize;
    while steel_idx < 20 {
        let _ = session.execute_line("fire blip --vol 0.5", &mut out);
        steel_idx = steel_idx.saturating_add(1);
    }
    session.engine().wait_ms(40);
    let steal_samples = session.take_memory_output_samples();
    verify_finite_unit_range(&steal_samples)?;

    let e_stop = session.execute_line("stop", &mut out);
    check_true(e_stop == 0, "stop エラー")?;
    Ok(())
}

pub fn test_engine_synth_track_loop() -> Result<(), String> {
    let mut session = CliSession::new(true);
    let mut out = BufferOutput::new();

    // 短い 0.08s クリップを track --loop で登録して連続出力を検証
    let setup_lines = [
        "out memory",
        "in none",
        "synth",
        "CFG:  rate=48000 ch=2 master=0.8",
        "OSC:  sine 523.25Hz 0.08s amp=0.8",
        "END:",
        "track --loop",
        "done",
        "start",
        "wait 220",
        "stop",
    ];
    for line in setup_lines {
        let errs = session.execute_line(line, &mut out);
        check_true(
            errs == 0 && out.errors.is_empty(),
            &format!("track --loop 実行エラー ({line}): {:?}", out.errors),
        )?;
    }

    let captured = session.take_memory_output_samples();
    verify_finite_unit_range(&captured)?;
    // 0.08s (3840 frames) のクリップより十分長いサンプルが確保されていること
    check_true(
        captured.len() > 8_000,
        &format!("track --loop 出力が短すぎます: len={}", captured.len()),
    )?;
    let tail_start = captured.len().saturating_sub(2_048);
    let tail = captured.get(tail_start..).unwrap_or(&[]);
    let tail_peak = peak_abs(tail);
    check_true(
        tail_peak > 0.1f32,
        &format!("track --loop 終盤でループ出力が継続していません: tail_peak={tail_peak}"),
    )?;
    Ok(())
}

pub fn test_engine_capture_two_layer_options() -> Result<(), String> {
    let quota = AudioQuota::new();
    let master = MasterFormat::with_values(48_000, 2);
    let settings = BackendSettings {
        drive_mode: DriveMode::Polling,
        win_share_mode: ShareMode::Exclusive,
        win_exclusive_fallback: true,
        linux_policy: LinuxBackendPolicy::AlsaOnly,
        buffer_frames: 1_024,
        fallback_policy: DeviceFallbackPolicy::FallbackToNull,
    };

    let none_opts = settings
        .build_capture_options(&InputRouteSpec::None, master, &quota)
        .map_err(|e| format!("in none オプション構築失敗: {e}"))?;
    check_true(none_opts.is_none(), "in none で Some が返されました")?;

    let mic_opts = settings
        .build_capture_options(&InputRouteSpec::Mic(None), master, &quota)
        .map_err(|e| format!("in mic オプション構築失敗: {e}"))?
        .ok_or_else(|| String::from("in mic で None が返されました"))?;
    check_true(
        mic_opts.target() == CaptureTarget::Hardware
            && mic_opts.capture_mode() == CaptureMode::Microphone
            && mic_opts.drive_mode() == DriveMode::Polling
            && mic_opts.windows().share_mode() == ShareMode::Exclusive
            && mic_opts.windows().exclusive_fallback_to_shared()
            && mic_opts.linux().backend() == LinuxBackendPolicy::AlsaOnly
            && mic_opts.fallback_policy() == DeviceFallbackPolicy::FallbackToNull,
        "Mic 2 層キャプチャオプション不一致",
    )?;

    let lb_opts = settings
        .build_capture_options(&InputRouteSpec::Loopback(None), master, &quota)
        .map_err(|e| format!("in loopback オプション構築失敗: {e}"))?
        .ok_or_else(|| String::from("in loopback で None が返されました"))?;
    check_true(
        lb_opts.target() == CaptureTarget::Hardware
            && lb_opts.capture_mode() == CaptureMode::Loopback
            && lb_opts.windows().share_mode() == ShareMode::Exclusive
            && lb_opts.linux().backend() == LinuxBackendPolicy::AlsaOnly,
        "Loopback 2 層キャプチャオプション不一致",
    )?;

    let mem_opts = settings
        .build_capture_options(&InputRouteSpec::Memory(440.0), master, &quota)
        .map_err(|e| format!("in memory オプション構築失敗: {e}"))?
        .ok_or_else(|| String::from("in memory で None が返されました"))?;
    check_true(
        mem_opts.target() == CaptureTarget::Memory
            && mem_opts.capture_mode() == CaptureMode::Microphone
            && mem_opts.simulated_device_format() == Some((48_000, 2)),
        "Memory 2 層キャプチャオプション不一致",
    )?;

    Ok(())
}
