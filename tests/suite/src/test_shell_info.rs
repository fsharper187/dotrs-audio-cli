use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use dotrs::System::IO::{File, TempDirectory};
use dotrs_audio::AudioQuota;
use dotrs_audio::codec::{
    AiffEncodeOptions, AiffSampleEncoding, AuEncodeOptions, AuSampleEncoding, CafEncodeOptions,
    ContainerFormat, FlacEncodeOptions, M4aEncodeOptions, MidiChannelEvent, OggOpusEncodeOptions,
    QoaEncodeOptions, SmfFile, SmfFormat, SmfMetaEvent, SmfTimeDivision, SmfTrack, SmfTrackEvent,
    VorbisEncodeOptions, WavEncodeOptions, WavPackEncodeMode, WavPackEncodeOptions,
    WaveSampleEncoding, write_aiff_file_with_options, write_au_file_with_options,
    write_caf_file_with_options, write_flac_file_with_options, write_m4a_file_with_options,
    write_opus_file_with_options, write_qoa_file_with_options, write_smf_file_with_quota,
    write_vorbis_file_with_options, write_wav_file_with_options,
    write_wavpack_hybrid_files_with_options,
};
use dotrs_audio_cli_core::shell::{
    BufferOutput, CliSession, LaunchMode, SessionCommand, is_comment_or_blank,
    parse_command_tokens, parse_launch_args, split_semicolon_commands, tokenize_line,
};
use dotrs_audio_cli_core::tools::{FormatDetails, inspect_audio_file};

fn args_vec(items: &[&str]) -> Vec<String> {
    items.iter().map(|&s| String::from(s)).collect()
}

fn check_true(cond: bool, msg: &str) -> Result<(), String> {
    if cond { Ok(()) } else { Err(String::from(msg)) }
}

fn parse_cmd_str(line: &str) -> Result<SessionCommand, String> {
    let tokens = tokenize_line(line).map_err(|e| format!("tokenize 失敗 ({line}): {e}"))?;
    parse_command_tokens(&tokens).map_err(|e| format!("parse 失敗 ({line}): {e}"))
}

fn make_sine_pcm(frames: usize, channels: usize, sample_rate: u32, freq_hz: f32) -> Vec<f32> {
    let mut out = Vec::with_capacity(frames.saturating_mul(channels));
    let sr = sample_rate as f32;
    let tau = core::f32::consts::TAU;
    let mut i = 0usize;
    while i < frames {
        let phase = (i as f32) * freq_hz / sr;
        let frac = phase - (phase as i32 as f32);
        let s = dotrs::System::MathF::sin(frac * tau) * 0.25f32;
        let mut ch = 0usize;
        while ch < channels {
            out.push(s);
            ch = ch.saturating_add(1);
        }
        i = i.saturating_add(1);
    }
    out
}

fn encode_synchsafe_u32(val: u32) -> [u8; 4] {
    [
        ((val >> 21) & 0x7F) as u8,
        ((val >> 14) & 0x7F) as u8,
        ((val >> 7) & 0x7F) as u8,
        (val & 0x7F) as u8,
    ]
}

fn build_minimal_mp3_with_itunsmpb() -> Vec<u8> {
    let mut comm_payload = Vec::new();
    comm_payload.push(0x00u8);
    comm_payload.extend_from_slice(b"eng");
    comm_payload.extend_from_slice(b"iTunSMPB\0");
    comm_payload.extend_from_slice(b" 00000000 00000240 00000540 0000000000000180\0");

    let mut frame = Vec::new();
    frame.extend_from_slice(b"COMM");
    frame.extend_from_slice(&(comm_payload.len() as u32).to_be_bytes());
    frame.extend_from_slice(&[0x00, 0x00]);
    frame.extend_from_slice(&comm_payload);

    let mut out = Vec::new();
    out.extend_from_slice(b"ID3");
    out.extend_from_slice(&[0x03, 0x00, 0x00]);
    out.extend_from_slice(&encode_synchsafe_u32(frame.len() as u32));
    out.extend_from_slice(&frame);

    let mp3_header = [0xFFu8, 0xFB, 0x94, 0x00];
    let mut f = 0usize;
    while f < 2 {
        out.extend_from_slice(&mp3_header);
        out.resize(out.len().saturating_add(380), 0x00u8);
        f = f.saturating_add(1);
    }
    out
}

fn build_minimal_smf() -> SmfFile {
    let mut smf = SmfFile::new(SmfFormat::Format0, SmfTimeDivision::TicksPerQuarter(480));
    let mut track = SmfTrack::new();
    track.push(SmfTrackEvent::meta(0, SmfMetaEvent::SetTempo(500_000)));
    track.push(SmfTrackEvent::meta(
        0,
        SmfMetaEvent::Marker(b"loopStart".to_vec()),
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
        480,
        MidiChannelEvent::NoteOff {
            channel: 0,
            note: 60,
            velocity: 0,
        },
    ));
    track.push(SmfTrackEvent::meta(
        0,
        SmfMetaEvent::Marker(b"loopEnd".to_vec()),
    ));
    track.push(SmfTrackEvent::meta(0, SmfMetaEvent::EndOfTrack));
    smf.tracks.push(track);
    smf
}

pub fn test_launch_args_and_lexer() -> Result<(), String> {
    let empty = parse_launch_args(&[]).map_err(|e| format!("{e}"))?;
    check_true(
        empty.mode == LaunchMode::Interactive && !empty.headless,
        "既定起動引数不一致",
    )?;

    let script = parse_launch_args(&args_vec(&["--headless", "--script", "demo.txt"]))
        .map_err(|e| format!("{e}"))?;
    check_true(
        script.headless && script.mode == LaunchMode::Script(String::from("demo.txt")),
        "--script / --headless 解析不一致",
    )?;

    let oneliner =
        parse_launch_args(&args_vec(&["-c", "help; status"])).map_err(|e| format!("{e}"))?;
    check_true(
        oneliner.mode == LaunchMode::OneLiner(String::from("help; status")),
        "-c 解析不一致",
    )?;

    let help = parse_launch_args(&args_vec(&["--help"])).map_err(|e| format!("{e}"))?;
    check_true(help.mode == LaunchMode::Help, "--help 解析不一致")?;
    let help_s = parse_launch_args(&args_vec(&["-h"])).map_err(|e| format!("{e}"))?;
    check_true(help_s.mode == LaunchMode::Help, "-h 解析不一致")?;

    let ver = parse_launch_args(&args_vec(&["--version"])).map_err(|e| format!("{e}"))?;
    check_true(ver.mode == LaunchMode::Version, "--version 解析不一致")?;
    let ver_s = parse_launch_args(&args_vec(&["-V"])).map_err(|e| format!("{e}"))?;
    check_true(ver_s.mode == LaunchMode::Version, "-V 解析不一致")?;

    check_true(
        parse_launch_args(&args_vec(&["--script"])).is_err(),
        "--script 引数欠落が拒否されませんでした",
    )?;
    check_true(
        parse_launch_args(&args_vec(&["-c"])).is_err(),
        "-c 引数欠落が拒否されませんでした",
    )?;
    check_true(
        parse_launch_args(&args_vec(&["--unknown"])).is_err(),
        "未知オプションが拒否されませんでした",
    )?;
    check_true(
        parse_launch_args(&args_vec(&["--help", "--version"])).is_err(),
        "重複モードが拒否されませんでした",
    )?;

    let toks = tokenize_line("info \"C:\\audio\\my track.wav\" 'a; b' \"q\\\"x\"")
        .map_err(|e| format!("{e}"))?;
    check_true(
        toks == args_vec(&["info", "C:\\audio\\my track.wav", "a; b", "q\"x"]),
        "Windows パス保持およびクォート展開不一致",
    )?;

    check_true(
        tokenize_line("info \"unclosed").is_err(),
        "閉じクォート欠落が拒否されませんでした",
    )?;

    let cmds = split_semicolon_commands("  help ; info \"a;b.wav\" ; ; status ")
        .map_err(|e| format!("{e}"))?;
    check_true(
        cmds == args_vec(&["help", "info \"a;b.wav\"", "status"]),
        "セミコロン分割不一致",
    )?;
    check_true(
        is_comment_or_blank("") && is_comment_or_blank("  # comment") && is_comment_or_blank("; c"),
        "コメント／空行判定失敗",
    )?;
    check_true(!is_comment_or_blank("status"), "通常行の誤判定")?;

    Ok(())
}

pub fn test_command_parser_all_27_commands() -> Result<(), String> {
    let valid_lines = [
        "help",
        "HELP synth",
        "devices",
        "in none",
        "in mic 0",
        "in loopback",
        "in memory 880",
        "out speaker 1",
        "out file out.wav --enc pcm16 --bitrate 128 --wvc --midi nes --quality 0.8",
        "out both out.wv --wvc",
        "out memory",
        "out null",
        "backend drive polling",
        "backend winshare exclusive",
        "backend linux alsa-only",
        "backend frames 2048",
        "backend fallback null",
        "format 44100 2",
        "bgm load bgm.mid --loop --midi nes",
        "bgm clear",
        "synth",
        "synth load song.mml",
        "start",
        "stop",
        "pause",
        "resume",
        "rec start take.flac --enc flac",
        "rec stop",
        "mic on",
        "mic off",
        "vol master 1.25",
        "pan bgm -0.5",
        "seek 12.5",
        "seek frame:4800",
        "tempo 1.5",
        "fire 1 --vol 0.8 --pan 0.2 --pitch -3",
        "fire beep",
        "wait 250",
        "wait bgm-end",
        "status",
        "meter 5",
        "INFO track.ogg",
        "convert in.wav out.opus --rate 48000 --channels 2 --bitrate 96 --quality 0.4 --midi gm",
        "bench codec",
        "doctor",
        "quit",
        "exit",
    ];
    for line in valid_lines {
        let _ = parse_cmd_str(line)?;
    }

    let invalid_lines = [
        "vol master 2.5",
        "vol master -0.1",
        "vol master NaN",
        "vol master inf",
        "pan bgm 1.5",
        "format 4000 2",
        "format 48000 9",
        "tempo 0.1",
        "tempo 5.0",
        "fire 0",
        "fire 9",
        "meter 0",
        "meter 101",
        "backend frames 16",
        "backend unknown foo",
        "in unknown",
        "out unknown",
        "bgm unknown",
        "rec unknown",
        "mic maybe",
        "devices extra",
        "nosuchcmd",
    ];
    for line in invalid_lines {
        if parse_cmd_str(line).is_ok() {
            return Err(format!("不正コマンドが通過しました: {line}"));
        }
    }
    Ok(())
}

pub fn test_session_headless_devices_and_help() -> Result<(), String> {
    let mut session = CliSession::new(true);
    let mut out = BufferOutput::new();

    let err_count = session.execute_line(
        "help; help synth; devices; backend frames 512; status; quit",
        &mut out,
    );
    check_true(err_count == 0, "正常コマンド列でエラーが発生しました")?;
    check_true(
        out.errors.is_empty(),
        "エラー出力バッファが空ではありません",
    )?;
    check_true(!out.lines.is_empty(), "出力行が空です")?;
    check_true(
        session.should_quit(),
        "quit 後に should_quit が true ではありません",
    )?;

    let mut session2 = CliSession::new(true);
    let mut out2 = BufferOutput::new();
    let e2 = session2.execute_line("rec stop; meter 1; status", &mut out2);
    check_true(
        e2 == 1,
        "停止中 rec stop の非致命エラー件数が 1 ではありません",
    )?;
    check_true(
        !session2.should_quit(),
        "非致命エラーでセッションが終了しました",
    )?;
    check_true(
        !out2.errors.is_empty(),
        "エラーメッセージが出力されていません",
    )?;
    check_true(
        out2.lines.iter().any(|l| l.contains("MASTER")),
        "meter 1 の出力に MASTER 行が含まれていません",
    )?;

    Ok(())
}

pub fn test_info_all_11_families() -> Result<(), String> {
    let tmp = TempDirectory::create().map_err(|e| format!("TempDirectory 作成失敗: {e}"))?;
    let dir = tmp.path();
    let quota = AudioQuota::new();
    let pcm_48k_2ch = make_sine_pcm(4_800, 2, 48_000, 440.0);
    let pcm_48k_1ch = make_sine_pcm(4_800, 1, 48_000, 440.0);

    // 1. WAV
    let wav_path = dir.join("sample.wav");
    write_wav_file_with_options(
        &wav_path,
        &pcm_48k_2ch,
        &WavEncodeOptions::new(48_000, 2, WaveSampleEncoding::LpcmI16Le),
    )
    .map_err(|e| format!("WAV 生成失敗: {e}"))?;
    let r_wav =
        inspect_audio_file(wav_path.as_path(), &quota).map_err(|e| format!("WAV info: {e}"))?;
    check_true(
        r_wav.container == ContainerFormat::Wav
            && r_wav.stream_info.sample_rate == 48_000
            && r_wav.stream_info.channels == 2,
        "WAV 解析結果不一致",
    )?;

    // 2. AIFF
    let aiff_path = dir.join("sample.aiff");
    write_aiff_file_with_options(
        &aiff_path,
        &pcm_48k_2ch,
        &AiffEncodeOptions::new(48_000, 2, AiffSampleEncoding::LpcmI16Be),
    )
    .map_err(|e| format!("AIFF 生成失敗: {e}"))?;
    let r_aiff =
        inspect_audio_file(aiff_path.as_path(), &quota).map_err(|e| format!("AIFF info: {e}"))?;
    check_true(
        r_aiff.container == ContainerFormat::Aiff
            && r_aiff.stream_info.sample_rate == 48_000
            && r_aiff.stream_info.channels == 2,
        "AIFF 解析結果不一致",
    )?;

    // 3. AU
    let au_path = dir.join("sample.au");
    write_au_file_with_options(
        &au_path,
        &pcm_48k_2ch,
        &AuEncodeOptions::new(48_000, 2, AuSampleEncoding::LpcmI16Be),
    )
    .map_err(|e| format!("AU 生成失敗: {e}"))?;
    let r_au =
        inspect_audio_file(au_path.as_path(), &quota).map_err(|e| format!("AU info: {e}"))?;
    check_true(
        r_au.container == ContainerFormat::Au
            && r_au.stream_info.sample_rate == 48_000
            && r_au.stream_info.channels == 2,
        "AU 解析結果不一致",
    )?;

    // 4. QOA
    let qoa_path = dir.join("sample.qoa");
    write_qoa_file_with_options(&qoa_path, &pcm_48k_2ch, &QoaEncodeOptions::new(48_000, 2))
        .map_err(|e| format!("QOA 生成失敗: {e}"))?;
    let r_qoa =
        inspect_audio_file(qoa_path.as_path(), &quota).map_err(|e| format!("QOA info: {e}"))?;
    check_true(
        r_qoa.container == ContainerFormat::Qoa
            && r_qoa.stream_info.sample_rate == 48_000
            && r_qoa.stream_info.channels == 2,
        "QOA 解析結果不一致",
    )?;

    // 5. FLAC（Vorbis コメント付き）
    let flac_path = dir.join("sample.flac");
    let flac_opts = FlacEncodeOptions::new()
        .with_sample_rate(48_000)
        .with_channels(2)
        .with_bits_per_sample(16)
        .with_vorbis_comment("TITLE", "DemoTrack")
        .with_vorbis_comment("LOOPSTART", "100");
    write_flac_file_with_options(&flac_path, &pcm_48k_2ch, &flac_opts)
        .map_err(|e| format!("FLAC 生成失敗: {e}"))?;
    let r_flac =
        inspect_audio_file(flac_path.as_path(), &quota).map_err(|e| format!("FLAC info: {e}"))?;
    match r_flac.details {
        FormatDetails::Flac(d) => {
            check_true(
                r_flac.container == ContainerFormat::Flac
                    && d.has_loop_tag
                    && d.md5_hex.len() == 32
                    && !d.comments.is_empty(),
                "FLAC 詳細メタデータ不一致",
            )?;
        }
        _ => return Err(String::from("FLAC FormatDetails 種別不一致")),
    }

    // 6. Ogg Vorbis（with_loop_region 付き）
    let vorbis_path = dir.join("sample_v.ogg");
    let vorbis_opts = VorbisEncodeOptions::new().with_loop_region(240, 2_000);
    write_vorbis_file_with_options(&vorbis_path, &pcm_48k_1ch, 48_000, 1, &vorbis_opts, &quota)
        .map_err(|e| format!("Vorbis 生成失敗: {e}"))?;
    let r_vorbis = inspect_audio_file(vorbis_path.as_path(), &quota)
        .map_err(|e| format!("Vorbis info: {e}"))?;
    match r_vorbis.details {
        FormatDetails::Vorbis(d) => {
            let has_loop = d.loop_info.is_some_and(|li| li.start_frame == 240);
            check_true(
                r_vorbis.container == ContainerFormat::Ogg
                    && r_vorbis.stream_info.sample_rate == 48_000
                    && has_loop,
                "Vorbis ループ情報不一致",
            )?;
        }
        _ => return Err(String::from("Vorbis FormatDetails 種別不一致")),
    }

    // 7. MP3（最小 2 フレーム + iTunSMPB）
    let mp3_path = dir.join("sample.mp3");
    let mp3_bytes = build_minimal_mp3_with_itunsmpb();
    File::write_all_bytes(&mp3_path, &mp3_bytes).map_err(|e| format!("MP3 書込失敗: {e}"))?;
    let r_mp3 =
        inspect_audio_file(mp3_path.as_path(), &quota).map_err(|e| format!("MP3 info: {e}"))?;
    match r_mp3.details {
        FormatDetails::Mp3(d) => {
            check_true(
                r_mp3.container == ContainerFormat::Mp3
                    && d.sample_rate == 48_000
                    && d.bitrate_kbps == 128
                    && d.gapless.has_gapless_tag
                    && d.gapless.encoder_delay == 0x240,
                "MP3 ギャップレス解析結果不一致",
            )?;
        }
        _ => return Err(String::from("MP3 FormatDetails 種別不一致")),
    }

    // 8. Ogg Opus（with_loop_start / with_loop_length 付き）
    let opus_path = dir.join("sample_o.ogg");
    let opus_opts = OggOpusEncodeOptions::new()
        .with_loop_start(480)
        .with_loop_length(1_920);
    write_opus_file_with_options(&opus_path, &pcm_48k_1ch, 48_000, 1, &opus_opts, &quota)
        .map_err(|e| format!("Opus 生成失敗: {e}"))?;
    let r_opus =
        inspect_audio_file(opus_path.as_path(), &quota).map_err(|e| format!("Opus info: {e}"))?;
    match r_opus.details {
        FormatDetails::Opus(d) => {
            let has_loop = d.loop_info.is_some_and(|li| li.start_frame == 480);
            check_true(
                r_opus.container == ContainerFormat::Ogg
                    && r_opus.stream_info.sample_rate == 48_000
                    && has_loop,
                "Opus ループ情報不一致",
            )?;
        }
        _ => return Err(String::from("Opus FormatDetails 種別不一致")),
    }

    // 9a. ALAC CAF
    let caf_path = dir.join("sample.caf");
    write_caf_file_with_options(&caf_path, &pcm_48k_2ch, &CafEncodeOptions::new(48_000, 2))
        .map_err(|e| format!("CAF 生成失敗: {e}"))?;
    let r_caf =
        inspect_audio_file(caf_path.as_path(), &quota).map_err(|e| format!("CAF info: {e}"))?;
    check_true(
        r_caf.container == ContainerFormat::Caf
            && r_caf.stream_info.sample_rate == 48_000
            && r_caf.stream_info.channels == 2,
        "CAF 解析結果不一致",
    )?;

    // 9b. ALAC M4A
    let m4a_path = dir.join("sample.m4a");
    write_m4a_file_with_options(&m4a_path, &pcm_48k_2ch, &M4aEncodeOptions::new(48_000, 2))
        .map_err(|e| format!("M4A 生成失敗: {e}"))?;
    let r_m4a =
        inspect_audio_file(m4a_path.as_path(), &quota).map_err(|e| format!("M4A info: {e}"))?;
    match r_m4a.details {
        FormatDetails::M4a(tracks) => {
            check_true(
                r_m4a.container == ContainerFormat::IsoBmff && !tracks.is_empty(),
                "M4A トラック情報不一致",
            )?;
        }
        _ => return Err(String::from("M4A FormatDetails 種別不一致")),
    }

    // 10. WavPack (.wv + .wvc)
    let wv_path = dir.join("sample.wv");
    let wvc_path = dir.join("sample.wvc");
    let wv_opts =
        WavPackEncodeOptions::new(48_000, 2).with_mode(WavPackEncodeMode::hybrid_bps(4.0, true));
    write_wavpack_hybrid_files_with_options(&wv_path, &wvc_path, &pcm_48k_2ch, &wv_opts)
        .map_err(|e| format!("WavPack 生成失敗: {e}"))?;
    let r_wv =
        inspect_audio_file(wv_path.as_path(), &quota).map_err(|e| format!("WavPack info: {e}"))?;
    match r_wv.details {
        FormatDetails::WavPack(d) => {
            check_true(
                r_wv.container == ContainerFormat::WavPack && d.is_hybrid && d.has_correction_file,
                "WavPack .wvc 検出またはハイブリッド判定不一致",
            )?;
        }
        _ => return Err(String::from("WavPack FormatDetails 種別不一致")),
    }

    // 11. SMF (.mid)
    let smf_path = dir.join("sample.mid");
    let smf = build_minimal_smf();
    write_smf_file_with_quota(&smf_path, &smf, &quota).map_err(|e| format!("SMF 生成失敗: {e}"))?;
    let r_smf =
        inspect_audio_file(smf_path.as_path(), &quota).map_err(|e| format!("SMF info: {e}"))?;
    match r_smf.details {
        FormatDetails::Smf(d) => {
            check_true(
                r_smf.container == ContainerFormat::Smf
                    && d.format == SmfFormat::Format0
                    && d.track_count == 1
                    && d.event_count > 0
                    && d.total_frames_48k > 0
                    && d.loop_info.has_loop(),
                "SMF 詳細メタデータ不一致",
            )?;
        }
        _ => return Err(String::from("SMF FormatDetails 種別不一致")),
    }

    Ok(())
}

pub fn test_info_invalid_and_missing_file() -> Result<(), String> {
    let tmp = TempDirectory::create().map_err(|e| format!("TempDirectory 作成失敗: {e}"))?;
    let dir = tmp.path();
    let quota = AudioQuota::new();

    let missing = dir.join("does_not_exist.wav");
    check_true(
        inspect_audio_file(missing.as_path(), &quota).is_err(),
        "存在しないファイルが Err になりませんでした",
    )?;

    let empty = dir.join("empty.wav");
    File::write_all_bytes(&empty, &[]).map_err(|e| format!("空ファイル書込失敗: {e}"))?;
    check_true(
        inspect_audio_file(empty.as_path(), &quota).is_err(),
        "空ファイルが Err になりませんでした",
    )?;

    let unknown = dir.join("unknown.bin");
    File::write_all_bytes(&unknown, b"NOT_AN_AUDIO_FILE_HEADER_DATA")
        .map_err(|e| format!("未知ファイル書込失敗: {e}"))?;
    check_true(
        inspect_audio_file(unknown.as_path(), &quota).is_err(),
        "未知マジックファイルが Err になりませんでした",
    )?;

    Ok(())
}
