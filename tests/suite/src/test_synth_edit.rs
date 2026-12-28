use alloc::format;
use alloc::string::String;
use dotrs::System::IO::{File, TempDirectory};
use dotrs_audio::AudioQuota;
use dotrs_audio::codec::{decode_audio_file_to_f32, parse_smf_file_with_quota};
use dotrs_audio_cli_core::CliErrorKind;
use dotrs_audio_cli_core::shell::{BufferOutput, CliSession, ShellMode};
use dotrs_audio_cli_core::synth_edit::{
    ControlCmd, ParsedLine, SynthProject, parse_mnemonic_line, parse_mnemonic_script,
    render_project_mixed,
};

fn check_true(cond: bool, msg: &str) -> Result<(), String> {
    if cond { Ok(()) } else { Err(String::from(msg)) }
}

fn check_err_kind(
    res: dotrs_audio_cli_core::CliResult<ParsedLine>,
    expected: CliErrorKind,
    label: &str,
) -> Result<(), String> {
    match res {
        Ok(_) => Err(format!("{label}: エラーになりませんでした")),
        Err(err) => {
            if err.kind() == expected {
                Ok(())
            } else {
                Err(format!(
                    "{label}: 期待エラー種別 {expected:?} != 実際 {:?} ({err})",
                    err.kind()
                ))
            }
        }
    }
}

pub fn test_mnemonic_strict_colon_whitespace() -> Result<(), String> {
    let ok1 = parse_mnemonic_line("OSC:  saw 440Hz 0.1s", 1).map_err(|e| format!("{e}"))?;
    check_true(
        matches!(ok1, ParsedLine::Stmt(_)),
        "OSC:  saw 440Hz 0.1s が受理されませんでした",
    )?;
    let ok2 = parse_mnemonic_line("OSC:\tsine A4 100ms", 2).map_err(|e| format!("{e}"))?;
    check_true(
        matches!(ok2, ParsedLine::Stmt(_)),
        "OSC:\\tsine A4 100ms が受理されませんでした",
    )?;
    let ok_lower = parse_mnemonic_line("osc:  tri C#5 80ms", 3).map_err(|e| format!("{e}"))?;
    check_true(
        matches!(ok_lower, ParsedLine::Stmt(_)),
        "小文字 osc: が受理されませんでした",
    )?;

    // コロン直後の空白欠落は拒否
    check_err_kind(
        parse_mnemonic_line("OSC:saw 440Hz 0.1s", 4),
        CliErrorKind::MnemonicSyntax,
        "OSC 空白欠落",
    )?;
    check_err_kind(
        parse_mnemonic_line("CFG:rate=48000", 5),
        CliErrorKind::MnemonicSyntax,
        "CFG 空白欠落",
    )?;
    check_err_kind(
        parse_mnemonic_line("NOOP: 123", 6),
        CliErrorKind::MnemonicSyntax,
        "未知オペコード",
    )?;
    check_err_kind(
        parse_mnemonic_line("OSC saw 440Hz 0.1s", 7),
        CliErrorKind::MnemonicSyntax,
        "コロン欠落",
    )?;
    check_err_kind(
        parse_mnemonic_line("OSC:  sine NaN 0.1s", 8),
        CliErrorKind::MnemonicSyntax,
        "NaN 周波数",
    )?;

    // 制御命令は空白有無双方を受理
    let end_a = parse_mnemonic_line("END:", 9).map_err(|e| format!("{e}"))?;
    let end_b = parse_mnemonic_line("END:   ", 10).map_err(|e| format!("{e}"))?;
    let undo_a = parse_mnemonic_line("UNDO:", 11).map_err(|e| format!("{e}"))?;
    let list_a = parse_mnemonic_line("LIST: ", 12).map_err(|e| format!("{e}"))?;
    check_true(
        end_a == ParsedLine::Control(ControlCmd::End)
            && end_b == ParsedLine::Control(ControlCmd::End)
            && undo_a == ParsedLine::Control(ControlCmd::Undo)
            && list_a == ParsedLine::Control(ControlCmd::List),
        "制御命令の空白有無受理に失敗しました",
    )?;
    check_err_kind(
        parse_mnemonic_line("END: extra", 13),
        CliErrorKind::MnemonicSyntax,
        "制御命令余分引数",
    )?;

    // 先行ボイスなしの修飾命令拒否
    let mut proj = SynthProject::new();
    let env_stmt =
        match parse_mnemonic_line("ENV:  attack=5ms decay=20ms sustain=0.5 release=30ms", 14)
            .map_err(|e| format!("{e}"))?
        {
            ParsedLine::Stmt(s) => s,
            _ => return Err(String::from("ENV 文として解析できませんでした")),
        };
    let env_res = proj.push_statement("ENV:  attack=5ms", env_stmt);
    match env_res {
        Ok(()) => return Err(String::from("先行ボイスなしの ENV: が通過しました")),
        Err(err) => check_true(
            err.kind() == CliErrorKind::MnemonicSyntax,
            "ENV: エラー種別が MnemonicSyntax ではありません",
        )?,
    }

    Ok(())
}

pub fn test_mnemonic_undo_clr_and_rebuild() -> Result<(), String> {
    let mut proj = SynthProject::new();
    let lines = [
        "OSC:  saw 220Hz 0.12s duty=0.5 amp=0.6",
        "ENV:  a=5ms d=20ms s=0.6 r=30ms",
        "FLT:  lpf 1200 q=1.5",
    ];
    for (i, line) in lines.iter().enumerate() {
        let ln = (i.saturating_add(1)) as u32;
        if let ParsedLine::Stmt(stmt) = parse_mnemonic_line(line, ln).map_err(|e| format!("{e}"))? {
            proj.push_statement(line, stmt)
                .map_err(|e| format!("{e}"))?;
        }
    }
    check_true(proj.voices.len() == 1, "ボイス数が 1 ではありません")?;
    let has_env_and_flt = proj
        .voices
        .first()
        .is_some_and(|v| v.env.is_some() && v.filter.is_some());
    check_true(has_env_and_flt, "ENV / FLT が両方設定されていません")?;

    let undone = proj.undo_last().map_err(|e| format!("{e}"))?;
    check_true(undone.is_some(), "UNDO: で直前行が取り消されませんでした")?;
    let after_undo_ok = proj
        .voices
        .first()
        .is_some_and(|v| v.env.is_some() && v.filter.is_none());
    check_true(
        after_undo_ok && proj.entries.len() == 2,
        "UNDO: 後の再構築結果が不正です（FLT のみ消えるべき）",
    )?;

    proj.clear();
    check_true(
        proj.is_empty() && proj.voices.is_empty() && proj.entries.is_empty(),
        "CLR: 後にプロジェクトが空になっていません",
    )?;

    Ok(())
}

pub fn test_mnemonic_multivoice_digest_determinism() -> Result<(), String> {
    let script = "\
; マルチボイス合成テスト
CFG:  rate=48000 ch=2 master=0.85 dac=nonlinear
OSC:  saw A4 0.10s amp=0.5
ENV:  attack=5ms decay=25ms sustain=0.6 release=25ms
FLT:  lpf 1800 q=1.2
LFO:  vibrato 6.0 0.25
MIX:  at=0ms vol=0.7 pan=-0.3 pitch=1.0
NES:  pulse C5 0.08s duty=25 sweep=up:1.5
MIX:  at=after vol=0.5 pan=0.4
NES:  tri C3 0.08s
NES:  noise 4 0.06s mode=short
NES:  dpcm 10 0.06s level=64 loop=on
SFX:  chime seed=42 dur=0.10s pitch=660Hz
MML:  p1 t160 o4 l16 cdefg
MML:  s1 t160 o5 l16 gfedc
END:
";

    let quota = AudioQuota::new();
    let mut p1 = SynthProject::new();
    let end1 = parse_mnemonic_script(script, &mut p1).map_err(|e| format!("{e}"))?;
    check_true(end1, "END: が検出されませんでした")?;
    check_true(
        p1.voices.len() == 8,
        "解析されたボイス数が 8 ではありません",
    )?;

    let mut p2 = SynthProject::new();
    let end2 = parse_mnemonic_script(script, &mut p2).map_err(|e| format!("{e}"))?;
    check_true(end2, "2 回目の END: が検出されませんでした")?;

    let clip1 = render_project_mixed(&p1, &quota).map_err(|e| format!("render1: {e}"))?;
    let clip2 = render_project_mixed(&p2, &quota).map_err(|e| format!("render2: {e}"))?;

    check_true(
        clip1.frames > 0 && !clip1.samples.is_empty(),
        "出力波形が空です",
    )?;
    let mut any_nonzero = false;
    for &s in &clip1.samples {
        if !s.is_finite() {
            return Err(String::from("出力波形に NaN/Inf が含まれています"));
        }
        if !(-1.0..=1.0).contains(&s) {
            return Err(format!("出力サンプルが [-1.0, 1.0] 範囲外です: {s}"));
        }
        if s.abs() > 1.0e-5 {
            any_nonzero = true;
        }
    }
    check_true(any_nonzero, "出力波形が完全無音です")?;
    check_true(
        clip1.digest_xxhash64() == clip2.digest_xxhash64(),
        "同一スクリプトの 2 回レンダリングで XxHash64 が一致しませんでした",
    )?;

    Ok(())
}

pub fn test_synth_menu_save_split_script_and_smf() -> Result<(), String> {
    let tmp = TempDirectory::create().map_err(|e| format!("TempDirectory 作成失敗: {e}"))?;
    let dir = tmp.path();
    let quota = AudioQuota::new();

    let mut session = CliSession::new(true);
    let mut out = BufferOutput::new();
    check_true(
        session.execute_line("synth", &mut out) == 0 && session.mode() == ShellMode::SynthEdit,
        "synth で SynthEdit モードへ遷移しませんでした",
    )?;

    let lines = [
        "CFG:  rate=48000 ch=1 master=0.80 dac=linear",
        "OSC:  sine A4 0.12s amp=0.6",
        "MML:  p1 t160 o4 l16 cegc",
        "MML:  s1 t160 o5 l16 gecd",
        "END:",
    ];
    for line in lines {
        let errs = session.execute_line(line, &mut out);
        check_true(errs == 0, &format!("エディット行失敗: {line}"))?;
    }
    check_true(
        session.mode() == ShellMode::SynthMenu,
        "END: 後に SynthMenu モードへ遷移しませんでした",
    )?;

    let orig_hash = session
        .synth_rendered()
        .map(|c| c.digest_xxhash64())
        .ok_or_else(|| String::from("合成クリップが保持されていません"))?;

    // slot / track / preview
    check_true(
        session.execute_line("slot 1", &mut out) == 0 && session.synth_slot(1).is_some(),
        "slot 1 登録に失敗しました",
    )?;
    check_true(
        session.execute_line("track --loop", &mut out) == 0
            && session.pending_synth_track().is_some_and(|(_, lp)| *lp),
        "track --loop 予約に失敗しました",
    )?;
    check_true(
        session.execute_line("preview", &mut out) == 0,
        "headless preview に失敗しました",
    )?;

    // save 各拡張子（wav / flac / ogg / opus / wv / mid）→ 再デコード確認
    let pcm_exts = ["wav", "flac", "ogg", "opus", "wv"];
    for ext in pcm_exts {
        let out_path = dir.join(&format!("mix.{ext}"));
        let cmd = format!("save \"{}\"", out_path.as_str());
        check_true(
            session.execute_line(&cmd, &mut out) == 0,
            &format!("save .{ext} に失敗しました"),
        )?;
        let (info, decoded) = decode_audio_file_to_f32(&out_path, &quota)
            .map_err(|e| format!("再デコード失敗 (.{ext}): {e}"))?;
        check_true(
            info.sample_rate == 48_000 && !decoded.is_empty(),
            &format!("再デコード結果が不正です (.{ext})"),
        )?;
    }

    let mid_path = dir.join("mix.mid");
    let mid_cmd = format!("save \"{}\"", mid_path.as_str());
    check_true(
        session.execute_line(&mid_cmd, &mut out) == 0,
        "save .mid に失敗しました",
    )?;
    let smf =
        parse_smf_file_with_quota(&mid_path, &quota).map_err(|e| format!("SMF 再読込失敗: {e}"))?;
    check_true(smf.tracks.len() == 2, "SMF トラック数が 2 ではありません")?;

    // split 書き出し
    let split_dir = dir.join("voices");
    let split_cmd = format!("split \"{}\" wav", split_dir.as_str());
    check_true(
        session.execute_line(&split_cmd, &mut out) == 0,
        "split 書き出しに失敗しました",
    )?;
    let v1 = split_dir.join("voice_01.wav");
    let v2 = split_dir.join("voice_02.wav");
    check_true(
        File::exists(&v1) && File::exists(&v2),
        "split 出力ファイル (voice_01.wav / voice_02.wav) が生成されていません",
    )?;

    // script 保存 → synth load 往復で同一 XxHash64
    let script_path = dir.join("patch.txt");
    let script_cmd = format!("script \"{}\"", script_path.as_str());
    check_true(
        session.execute_line(&script_cmd, &mut out) == 0,
        "script 保存に失敗しました",
    )?;
    check_true(
        session.execute_line("done", &mut out) == 0 && session.mode() == ShellMode::Normal,
        "done で通常プロンプトへ戻れませんでした",
    )?;

    let mut session2 = CliSession::new(true);
    let mut out2 = BufferOutput::new();
    let load_cmd = format!("synth load \"{}\"", script_path.as_str());
    check_true(
        session2.execute_line(&load_cmd, &mut out2) == 0 && session2.mode() == ShellMode::SynthEdit,
        "synth load に失敗しました",
    )?;
    check_true(
        session2.execute_line("END:", &mut out2) == 0 && session2.mode() == ShellMode::SynthMenu,
        "synth load 後の END: 合成に失敗しました",
    )?;
    let reloaded_hash = session2
        .synth_rendered()
        .map(|c| c.digest_xxhash64())
        .ok_or_else(|| String::from("再読込後の合成クリップがありません"))?;
    check_true(
        orig_hash == reloaded_hash,
        "script 保存 -> synth load 往復で XxHash64 が一致しませんでした",
    )?;

    Ok(())
}
