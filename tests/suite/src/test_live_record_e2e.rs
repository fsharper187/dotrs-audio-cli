use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use dotrs::System::IO::TempDirectory;
use dotrs::System::MathF;
use dotrs_audio::AudioQuota;
use dotrs_audio::codec::{
    VorbisEncodeOptions, decode_audio_file_to_f32, decode_wavpack_files_with_correction_to_f32,
    probe_file, quota_to_codec_quota, write_vorbis_file_with_options,
};
use dotrs_audio_cli_core::engine::{METER_DB_FLOOR, format_ascii_bar, linear_to_dbfs};
use dotrs_audio_cli_core::shell::{BufferOutput, CliSession};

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
        let s = MathF::sin(frac * tau) * 0.45f32;
        let mut ch = 0usize;
        while ch < channels {
            out.push(s);
            ch = ch.saturating_add(1);
        }
        i = i.saturating_add(1);
    }
    out
}

fn peak_and_check_finite(samples: &[f32], label: &str) -> Result<f32, String> {
    let mut peak = 0.0f32;
    for &s in samples {
        if !s.is_finite() {
            return Err(format!("{label}: 非有限値（NaN/Inf）を検出しました"));
        }
        let a = s.abs();
        if a > peak {
            peak = a;
        }
    }
    Ok(peak)
}

pub fn test_e2e_out_both_three_bus_flac_opus_wavpack_wvc() -> Result<(), String> {
    let tmp = TempDirectory::create().map_err(|e| format!("TempDirectory 作成失敗: {e}"))?;
    let quota = AudioQuota::new();
    let bgm_path = tmp.path().join("loop_bgm.ogg");
    let pcm = make_sine_pcm(12_000, 2, 48_000, 330.0);
    let vorbis_opts = VorbisEncodeOptions::new().with_loop_region(240, 9_600);
    write_vorbis_file_with_options(&bgm_path, &pcm, 48_000, 2, &vorbis_opts, &quota)
        .map_err(|e| format!("ループ付き Vorbis BGM 生成失敗: {e}"))?;

    let targets = [
        ("mix.flac", "", false),
        ("mix.opus", "--bitrate 64", false),
        ("mix.wv", "--enc hybrid --bitrate 192 --wvc", true),
    ];

    for &(file_name, extra_opts, has_wvc) in &targets {
        let out_path = tmp.path().join(file_name);
        let mut session = CliSession::new(true);
        let mut out = BufferOutput::new();

        let synth_script = format!(
            "\
synth
OSC:  sine 523.25Hz 0.15s amp=0.5
END:
slot 1
done
in memory 880
bgm load \"{}\" --loop
out both \"{}\" {extra_opts}
start
mic on
fire 1
fire chime
wait 250
stop
",
            bgm_path.as_str(),
            out_path.as_str()
        );
        let code = session.run_script_text(&synth_script, &mut out);
        check_true(
            code == 0 && out.errors.is_empty(),
            &format!("{file_name} out both 実行エラー: {:?}", out.errors),
        )?;

        let mem_samples = session.take_memory_output_samples();
        check_true(
            !mem_samples.is_empty(),
            &format!("{file_name}: memory 出力サンプルが空です"),
        )?;
        let mem_peak = peak_and_check_finite(&mem_samples, "memory 出力")?;
        check_true(
            mem_peak > 1.0e-3f32,
            &format!("{file_name}: memory 出力が無音です (peak={mem_peak})"),
        )?;

        let (info, decoded) = if has_wvc {
            let wvc_path = tmp.path().join("mix.wvc");
            decode_wavpack_files_with_correction_to_f32(&out_path, &wvc_path, &quota)
                .map_err(|e| format!("{file_name} + .wvc 再デコード失敗: {e}"))?
        } else {
            decode_audio_file_to_f32(&out_path, &quota)
                .map_err(|e| format!("{file_name} 再デコード失敗: {e}"))?
        };
        check_true(
            info.sample_rate == 48_000 && info.channels == 2 && !decoded.is_empty(),
            &format!(
                "{file_name}: 復号メタデータ不正 sr={} ch={} len={}",
                info.sample_rate,
                info.channels,
                decoded.len()
            ),
        )?;
        let file_peak = peak_and_check_finite(&decoded, file_name)?;
        check_true(
            file_peak > 1.0e-3f32,
            &format!("{file_name}: 録音ファイルが無音です (peak={file_peak})"),
        )?;
    }

    Ok(())
}

pub fn test_e2e_out_file_headless_no_speaker() -> Result<(), String> {
    let tmp = TempDirectory::create().map_err(|e| format!("TempDirectory 作成失敗: {e}"))?;
    let quota = AudioQuota::new();
    let wav_path = tmp.path().join("offline_mix.wav");

    let mut session = CliSession::new(true);
    let mut out = BufferOutput::new();
    let script = format!(
        "in memory 660; out file \"{}\"; start; mic on; fire laser; wait 160; status; stop",
        wav_path.as_str()
    );
    let errs = session.execute_line(&script, &mut out);
    check_true(
        errs == 0 && out.errors.is_empty(),
        &format!("out file 実行エラー: {:?}", out.errors),
    )?;

    // out file ではメモリシンクにもハードウェア出力にも書かれない
    let mem_samples = session.take_memory_output_samples();
    check_true(
        mem_samples.is_empty(),
        "out file モードで余剰な memory 出力が発生しました",
    )?;

    let (info, decoded) = decode_audio_file_to_f32(&wav_path, &quota)
        .map_err(|e| format!("out file WAV 再デコード失敗: {e}"))?;
    check_true(
        info.sample_rate == 48_000 && info.channels == 2 && !decoded.is_empty(),
        &format!(
            "WAV 復号メタデータ不正 sr={} ch={} len={}",
            info.sample_rate,
            info.channels,
            decoded.len()
        ),
    )?;
    let peak = peak_and_check_finite(&decoded, "offline_mix.wav")?;
    check_true(peak > 1.0e-3f32, "out file WAV が無音です")?;
    Ok(())
}

pub fn test_e2e_live_rec_start_stop_keeps_playback() -> Result<(), String> {
    let tmp = TempDirectory::create().map_err(|e| format!("TempDirectory 作成失敗: {e}"))?;
    let quota = AudioQuota::new();
    let m4a_path = tmp.path().join("live_take.m4a");

    let mut session = CliSession::new(true);
    let mut out = BufferOutput::new();
    let start_script = format!(
        "out memory; in memory 550; start; mic on; wait 60; rec start \"{}\"; wait 150; rec stop",
        m4a_path.as_str()
    );
    let errs = session.execute_line(&start_script, &mut out);
    check_true(
        errs == 0 && out.errors.is_empty(),
        &format!("live rec start/stop エラー: {:?}", out.errors),
    )?;

    // rec stop 後も再生は一切停止しないこと
    check_true(
        session.engine().is_running(),
        "rec stop 後にエンジンが停止してしまいました",
    )?;
    let frames_after_rec_stop = session.engine().telemetry_snapshot().output_frames;
    let _ = session.execute_line("wait 80", &mut out);
    let frames_later = session.engine().telemetry_snapshot().output_frames;
    check_true(
        frames_later > frames_after_rec_stop,
        &format!(
            "rec stop 後に出力フレーム数が増加しません: {frames_after_rec_stop} -> {frames_later}"
        ),
    )?;
    let _ = session.execute_line("stop", &mut out);

    let cq = quota_to_codec_quota(&quota);
    let probed = probe_file(&m4a_path, &cq).map_err(|e| format!("m4a probe_file 失敗: {e}"))?;
    check_true(
        probed.sample_rate == 48_000 && probed.channels == 2,
        &format!(
            "m4a probe 結果が不正です: sr={} ch={}",
            probed.sample_rate, probed.channels
        ),
    )?;
    let (dec_info, decoded) = decode_audio_file_to_f32(&m4a_path, &quota)
        .map_err(|e| format!("m4a 再デコード失敗: {e}"))?;
    check_true(
        dec_info.total_frames.unwrap_or(0) > 0 && !decoded.is_empty(),
        "途中録音 m4a が空です",
    )?;
    let peak = peak_and_check_finite(&decoded, "live_take.m4a")?;
    check_true(peak > 1.0e-3f32, "途中録音 m4a が無音です")?;
    Ok(())
}

pub fn test_e2e_meter_dbfs_and_clip_counter() -> Result<(), String> {
    let floor_db = linear_to_dbfs(0.0f32);
    check_true(
        (floor_db - METER_DB_FLOOR).abs() < 1.0e-4f32,
        &format!("無音 dBFS が -96.0 ではありません: {floor_db}"),
    )?;
    let bar_quiet = format_ascii_bar(-96.0f32);
    let bar_loud = format_ascii_bar(0.0f32);
    check_true(
        bar_quiet.starts_with('[') && bar_quiet.ends_with(']') && !bar_quiet.contains('#'),
        &format!("無音 ASCII バーが不正です: {bar_quiet}"),
    )?;
    check_true(
        bar_loud.contains("####################"),
        &format!("フルスケール ASCII バーが不正です: {bar_loud}"),
    )?;

    let mut session = CliSession::new(true);
    let mut out = BufferOutput::new();
    let silent_meter = session.engine().meter_snapshot();
    check_true(
        silent_meter.master.peak_db() <= METER_DB_FLOOR + 1.0e-3f32,
        "停止中マスターメータが -96.0 dBFS ではありません",
    )?;

    // 複数バス高出力＋vol master 2.0 でリミッタ・クリッパを作動させる
    let script = "\
synth
OSC:  sine 440Hz 0.5s amp=0.95
END:
track --loop
done
out memory
in memory 880
vol master 2.0
vol mic 2.0
vol synth 2.0
start
mic on
wait 150
meter 2
stop
";
    let code = session.run_script_text(script, &mut out);
    check_true(
        code == 0 && out.errors.is_empty(),
        &format!("meter/clip テスト実行エラー: {:?}", out.errors),
    )?;

    let meter = session.engine().meter_snapshot();
    check_true(
        meter.mic.peak_linear() >= meter.mic.rms_linear() && meter.mic.peak_linear() > 0.05f32,
        &format!(
            "MIC Peak/RMS 不正: peak={} rms={}",
            meter.mic.peak_linear(),
            meter.mic.rms_linear()
        ),
    )?;
    check_true(
        meter.synth.peak_linear() >= meter.synth.rms_linear()
            && meter.synth.peak_linear() > 0.05f32,
        &format!(
            "SYNTH Peak/RMS 不正: peak={} rms={}",
            meter.synth.peak_linear(),
            meter.synth.rms_linear()
        ),
    )?;
    check_true(
        meter.master.peak_linear() >= meter.master.rms_linear()
            && meter.master.peak_linear() > 0.05f32,
        &format!(
            "MASTER Peak/RMS 不正: peak={} rms={}",
            meter.master.peak_linear(),
            meter.master.rms_linear()
        ),
    )?;
    check_true(
        meter.clip_samples > 0,
        "過大ゲイン時にクリッパ作動カウンタが増加していません",
    )?;
    check_true(
        meter.limiter_min_gr_db < 0.0f32,
        &format!(
            "過大ゲイン時にリミッタ GR が減衰していません: {}",
            meter.limiter_min_gr_db
        ),
    )?;

    let mem = session.take_memory_output_samples();
    let max_out = peak_and_check_finite(&mem, "clip protected memory")?;
    check_true(
        max_out <= 1.0f32,
        &format!("出力サンプルが [-1.0, 1.0] 保護上限を超過しました: {max_out}"),
    )?;

    let has_meter_line = out
        .lines
        .iter()
        .any(|l| l.contains("MASTER") && l.contains("dBFS"));
    check_true(
        has_meter_line,
        "meter コマンド出力に MASTER dBFS 行がありません",
    )?;
    Ok(())
}

pub fn test_e2e_full_script_workflow() -> Result<(), String> {
    let tmp = TempDirectory::create().map_err(|e| format!("TempDirectory 作成失敗: {e}"))?;
    let script_path = tmp.path().join("workflow.txt");
    let rec_flac = tmp.path().join("session.flac");
    let conv_wv = tmp.path().join("session.wv");

    let script = format!(
        "\
synth
OSC:  sine 440Hz 0.2s amp=0.5
NES:  pulse C5 0.15s duty=25
SFX:  blip seed=42 dur=0.1s
END:
slot 1
done
in memory 660
out file \"{}\"
start
mic on
fire 1
wait 150
meter 2
stop
convert \"{}\" \"{}\" --wvc
info \"{}\"
doctor
quit
",
        rec_flac.as_str(),
        rec_flac.as_str(),
        conv_wv.as_str(),
        conv_wv.as_str()
    );
    dotrs::System::IO::File::write_all_text(&script_path, &script)
        .map_err(|e| format!("スクリプト書き込み失敗: {e}"))?;

    let mut session = CliSession::new(true);
    let mut out = BufferOutput::new();
    let code = session.run_script_file(script_path.as_str(), &mut out);
    check_true(
        code == 0 && out.errors.is_empty(),
        &format!("フルスクリプト完走エラー (code={code}): {:?}", out.errors),
    )?;
    check_true(session.should_quit(), "quit 後に should_quit が false です")?;
    check_true(
        out.lines.iter().any(|l| l.contains("変換完了")),
        "convert 完了行がありません",
    )?;
    check_true(
        out.lines.iter().any(|l| l.contains("WavPack:")),
        "info WavPack 行がありません",
    )?;
    check_true(
        out.lines.iter().any(|l| l.contains("0 件 FAIL")),
        "doctor 集計に 0 件 FAIL がありません",
    )?;
    Ok(())
}
