use alloc::format;
use alloc::string::String;
use dotrs_audio::{MixMode, NoiseMode, PitchSweep, PulseDuty, SfxArchetype, TrackTarget};

use crate::error::CliResult;
use crate::synth_edit::ast::{
    ControlCmd, MmlVoiceSpec, MnemonicStmt, NesVoiceSpec, OscKind, OscVoiceSpec, ParsedLine,
    SfxVoiceSpec, SynthConfig, SynthProject, VoiceSourceSpec,
};
use crate::synth_edit::parser_mods::{
    parse_control_cmd, parse_duration_secs, parse_env, parse_flt, parse_freq_or_note_hz, parse_lfo,
    parse_mix, parse_range_f32, parse_u8_range, parse_u32_range, split_ascii_ws, split_kv,
    syntax_err,
};

fn parse_cfg(body: &str, line_no: u32) -> CliResult<MnemonicStmt> {
    let tokens = split_ascii_ws(body);
    if tokens.is_empty() {
        return Err(syntax_err(
            line_no,
            "CFG: には 1 つ以上の設定項目が必要です",
        ));
    }
    let mut cfg = SynthConfig::new();
    for tok in tokens {
        let (k, v) = split_kv(tok, line_no)?;
        if k.eq_ignore_ascii_case("rate") {
            cfg.sample_rate = parse_u32_range(v, 8_000, 192_000, line_no, "rate")?;
        } else if k.eq_ignore_ascii_case("ch") {
            cfg.channels = parse_u32_range(v, 1, 2, line_no, "ch")? as u16;
        } else if k.eq_ignore_ascii_case("master") {
            cfg.master = parse_range_f32(v, 0.0, 2.0, line_no, "master")?;
        } else if k.eq_ignore_ascii_case("dac") {
            if v.eq_ignore_ascii_case("nonlinear") {
                cfg.mix_mode = MixMode::AuthenticNonlinear;
            } else if v.eq_ignore_ascii_case("linear") {
                cfg.mix_mode = MixMode::LinearClean;
            } else {
                return Err(syntax_err(
                    line_no,
                    format!("dac は nonlinear または linear を指定してください: {v}"),
                ));
            }
        } else {
            return Err(syntax_err(
                line_no,
                format!("CFG: の未知オプションです: {k}"),
            ));
        }
    }
    Ok(MnemonicStmt::Cfg(cfg))
}

fn parse_osc(body: &str, line_no: u32) -> CliResult<MnemonicStmt> {
    let tokens = split_ascii_ws(body);
    let Some(&wf_tok) = tokens.first() else {
        return Err(syntax_err(
            line_no,
            "OSC: には <波形> <周波数または音名> <長さ> が必要です",
        ));
    };
    let kind = if wf_tok.eq_ignore_ascii_case("sine") {
        OscKind::Sine
    } else if wf_tok.eq_ignore_ascii_case("saw") {
        OscKind::Saw
    } else if wf_tok.eq_ignore_ascii_case("pulse") {
        OscKind::Pulse
    } else if wf_tok.eq_ignore_ascii_case("tri") || wf_tok.eq_ignore_ascii_case("triangle") {
        OscKind::Tri
    } else if wf_tok.eq_ignore_ascii_case("white") {
        OscKind::White
    } else if wf_tok.eq_ignore_ascii_case("pink") {
        OscKind::Pink
    } else {
        return Err(syntax_err(
            line_no,
            format!("未知の OSC 波形です: {wf_tok}"),
        ));
    };

    let Some(&freq_tok) = tokens.get(1) else {
        return Err(syntax_err(
            line_no,
            "OSC: の周波数または音名が不足しています",
        ));
    };
    let Some(&dur_tok) = tokens.get(2) else {
        return Err(syntax_err(line_no, "OSC: の長さ指定が不足しています"));
    };
    let freq_hz = parse_freq_or_note_hz(freq_tok, line_no)?;
    let duration_secs = parse_duration_secs(dur_tok, line_no, false)?;
    let mut duty = 0.5;
    let mut amp = 0.7;

    for &tok in tokens.get(3..).unwrap_or(&[]) {
        let (k, v) = split_kv(tok, line_no)?;
        if k.eq_ignore_ascii_case("duty") {
            duty = parse_range_f32(v, 0.1, 0.9, line_no, "duty")?;
        } else if k.eq_ignore_ascii_case("amp") {
            amp = parse_range_f32(v, 0.0, 1.0, line_no, "amp")?;
        } else {
            return Err(syntax_err(
                line_no,
                format!("OSC: の未知オプションです: {k}"),
            ));
        }
    }

    Ok(MnemonicStmt::Voice(VoiceSourceSpec::Osc(OscVoiceSpec {
        kind,
        freq_hz,
        duration_secs,
        duty,
        amp,
    })))
}

fn parse_nes_sweep(val: &str, line_no: u32) -> CliResult<PitchSweep> {
    let Some((dir_str, rate_str)) = val.split_once(':') else {
        return Err(syntax_err(
            line_no,
            format!("sweep は up:<速度> または down:<速度> 形式で指定してください: {val}"),
        ));
    };
    let rate = parse_range_f32(rate_str, 0.01, 20.0, line_no, "sweep 速度")?;
    if dir_str.eq_ignore_ascii_case("up") {
        Ok(PitchSweep::up(rate))
    } else if dir_str.eq_ignore_ascii_case("down") {
        Ok(PitchSweep::down(rate))
    } else {
        Err(syntax_err(
            line_no,
            format!("sweep 方向は up または down を指定してください: {dir_str}"),
        ))
    }
}

fn parse_nes(body: &str, line_no: u32) -> CliResult<MnemonicStmt> {
    let tokens = split_ascii_ws(body);
    let Some(&ch_tok) = tokens.first() else {
        return Err(syntax_err(
            line_no,
            "NES: には <pulse|tri|noise|dpcm> が必要です",
        ));
    };
    if ch_tok.eq_ignore_ascii_case("pulse") {
        let Some(&freq_tok) = tokens.get(1) else {
            return Err(syntax_err(
                line_no,
                "NES: pulse の周波数または音名が不足しています",
            ));
        };
        let Some(&dur_tok) = tokens.get(2) else {
            return Err(syntax_err(line_no, "NES: pulse の長さ指定が不足しています"));
        };
        let freq_hz = parse_freq_or_note_hz(freq_tok, line_no)?;
        let duration_secs = parse_duration_secs(dur_tok, line_no, false)?;
        let mut duty = PulseDuty::Duty50;
        let mut sweep = None;
        for &tok in tokens.get(3..).unwrap_or(&[]) {
            let (k, v) = split_kv(tok, line_no)?;
            if k.eq_ignore_ascii_case("duty") {
                duty = match v {
                    "12" | "12.5" => PulseDuty::Duty12_5,
                    "25" => PulseDuty::Duty25,
                    "50" => PulseDuty::Duty50,
                    "75" => PulseDuty::Duty75,
                    _ => {
                        return Err(syntax_err(
                            line_no,
                            format!("NES pulse の duty は 12/25/50/75 を指定してください: {v}"),
                        ));
                    }
                };
            } else if k.eq_ignore_ascii_case("sweep") {
                sweep = Some(parse_nes_sweep(v, line_no)?);
            } else {
                return Err(syntax_err(
                    line_no,
                    format!("NES: pulse の未知オプションです: {k}"),
                ));
            }
        }
        return Ok(MnemonicStmt::Voice(VoiceSourceSpec::Nes(
            NesVoiceSpec::Pulse {
                freq_hz,
                duration_secs,
                duty,
                sweep,
            },
        )));
    }
    if ch_tok.eq_ignore_ascii_case("tri") || ch_tok.eq_ignore_ascii_case("triangle") {
        if tokens.len() != 3 {
            return Err(syntax_err(
                line_no,
                "NES: tri は <周波数または音名> <長さ> の 2 引数を指定してください",
            ));
        }
        let freq_hz = parse_freq_or_note_hz(tokens.get(1).copied().unwrap_or(""), line_no)?;
        let duration_secs =
            parse_duration_secs(tokens.get(2).copied().unwrap_or(""), line_no, false)?;
        return Ok(MnemonicStmt::Voice(VoiceSourceSpec::Nes(
            NesVoiceSpec::Tri {
                freq_hz,
                duration_secs,
            },
        )));
    }
    if ch_tok.eq_ignore_ascii_case("noise") {
        let Some(&period_tok) = tokens.get(1) else {
            return Err(syntax_err(
                line_no,
                "NES: noise の周期番号 (0..=15) が不足しています",
            ));
        };
        let Some(&dur_tok) = tokens.get(2) else {
            return Err(syntax_err(line_no, "NES: noise の長さ指定が不足しています"));
        };
        let period_index = parse_u8_range(period_tok, 0, 15, line_no, "noise 周期")?;
        let duration_secs = parse_duration_secs(dur_tok, line_no, false)?;
        let mut mode = NoiseMode::Long;
        for &tok in tokens.get(3..).unwrap_or(&[]) {
            let (k, v) = split_kv(tok, line_no)?;
            if k.eq_ignore_ascii_case("mode") {
                if v.eq_ignore_ascii_case("long") {
                    mode = NoiseMode::Long;
                } else if v.eq_ignore_ascii_case("short") {
                    mode = NoiseMode::Short;
                } else {
                    return Err(syntax_err(
                        line_no,
                        format!("noise mode は long または short を指定してください: {v}"),
                    ));
                }
            } else {
                return Err(syntax_err(
                    line_no,
                    format!("NES: noise の未知オプションです: {k}"),
                ));
            }
        }
        return Ok(MnemonicStmt::Voice(VoiceSourceSpec::Nes(
            NesVoiceSpec::Noise {
                period_index,
                duration_secs,
                mode,
            },
        )));
    }
    if ch_tok.eq_ignore_ascii_case("dpcm") {
        let Some(&rate_tok) = tokens.get(1) else {
            return Err(syntax_err(
                line_no,
                "NES: dpcm のレート番号 (0..=15) が不足しています",
            ));
        };
        let Some(&dur_tok) = tokens.get(2) else {
            return Err(syntax_err(line_no, "NES: dpcm の長さ指定が不足しています"));
        };
        let rate_index = parse_u8_range(rate_tok, 0, 15, line_no, "dpcm レート")?;
        let duration_secs = parse_duration_secs(dur_tok, line_no, false)?;
        let mut initial_level = 64u8;
        let mut loop_enabled = false;
        for &tok in tokens.get(3..).unwrap_or(&[]) {
            let (k, v) = split_kv(tok, line_no)?;
            if k.eq_ignore_ascii_case("level") {
                initial_level = parse_u8_range(v, 0, 127, line_no, "dpcm level")?;
            } else if k.eq_ignore_ascii_case("loop") {
                if v.eq_ignore_ascii_case("on") {
                    loop_enabled = true;
                } else if v.eq_ignore_ascii_case("off") {
                    loop_enabled = false;
                } else {
                    return Err(syntax_err(
                        line_no,
                        format!("dpcm loop は on または off を指定してください: {v}"),
                    ));
                }
            } else {
                return Err(syntax_err(
                    line_no,
                    format!("NES: dpcm の未知オプションです: {k}"),
                ));
            }
        }
        return Ok(MnemonicStmt::Voice(VoiceSourceSpec::Nes(
            NesVoiceSpec::Dpcm {
                rate_index,
                duration_secs,
                initial_level,
                loop_enabled,
            },
        )));
    }
    Err(syntax_err(
        line_no,
        format!("未知の NES チャンネル種別です: {ch_tok}"),
    ))
}

fn parse_sfx(body: &str, line_no: u32) -> CliResult<MnemonicStmt> {
    let tokens = split_ascii_ws(body);
    let Some(&arch_tok) = tokens.first() else {
        return Err(syntax_err(line_no, "SFX: にはプリセット名が必要です"));
    };
    let archetype = if arch_tok.eq_ignore_ascii_case("blip") {
        SfxArchetype::Blip
    } else if arch_tok.eq_ignore_ascii_case("chime") {
        SfxArchetype::Chime
    } else if arch_tok.eq_ignore_ascii_case("sweep_up") {
        SfxArchetype::SweepUp
    } else if arch_tok.eq_ignore_ascii_case("sweep_down") {
        SfxArchetype::SweepDown
    } else if arch_tok.eq_ignore_ascii_case("laser") {
        SfxArchetype::Laser
    } else if arch_tok.eq_ignore_ascii_case("impact") {
        SfxArchetype::Impact
    } else if arch_tok.eq_ignore_ascii_case("noise_burst") {
        SfxArchetype::NoiseBurst
    } else if arch_tok.eq_ignore_ascii_case("alert") {
        SfxArchetype::Alert
    } else {
        return Err(syntax_err(
            line_no,
            format!("未知の SFX アルケタイプです: {arch_tok}"),
        ));
    };

    let mut seed = 1u64;
    let mut duration_secs = None;
    let mut pitch_hz = None;
    for &tok in tokens.get(1..).unwrap_or(&[]) {
        let (k, v) = split_kv(tok, line_no)?;
        if k.eq_ignore_ascii_case("seed") {
            seed = v
                .parse::<u64>()
                .map_err(|_| syntax_err(line_no, format!("seed の整数が不正です: {v}")))?;
        } else if k.eq_ignore_ascii_case("dur") {
            duration_secs = Some(parse_duration_secs(v, line_no, false)?);
        } else if k.eq_ignore_ascii_case("pitch") {
            pitch_hz = Some(parse_freq_or_note_hz(v, line_no)?);
        } else {
            return Err(syntax_err(
                line_no,
                format!("SFX: の未知オプションです: {k}"),
            ));
        }
    }

    Ok(MnemonicStmt::Voice(VoiceSourceSpec::Sfx(SfxVoiceSpec {
        archetype,
        seed,
        duration_secs,
        pitch_hz,
    })))
}

fn parse_mml_target(tok: &str, line_no: u32) -> CliResult<TrackTarget> {
    if tok.eq_ignore_ascii_case("p1") || tok.eq_ignore_ascii_case("pulse1") {
        Ok(TrackTarget::ChiptunePulse1)
    } else if tok.eq_ignore_ascii_case("p2") || tok.eq_ignore_ascii_case("pulse2") {
        Ok(TrackTarget::ChiptunePulse2)
    } else if tok.eq_ignore_ascii_case("tri") || tok.eq_ignore_ascii_case("triangle") {
        Ok(TrackTarget::ChiptuneTriangle)
    } else if tok.eq_ignore_ascii_case("noise") {
        Ok(TrackTarget::ChiptuneNoise)
    } else if tok.eq_ignore_ascii_case("dpcm") {
        Ok(TrackTarget::ChiptuneDpcm)
    } else if tok.len() == 2
        && (tok.starts_with('s') || tok.starts_with('S'))
        && let Some(slot_ch) = tok.chars().nth(1)
        && ('1'..='8').contains(&slot_ch)
    {
        Ok(TrackTarget::SynthSlot((slot_ch as u8).saturating_sub(b'1')))
    } else {
        Err(syntax_err(
            line_no,
            format!("未知の MML トラック識別子です: {tok}"),
        ))
    }
}

fn parse_mml(body: &str, line_no: u32) -> CliResult<MnemonicStmt> {
    let trimmed = body.trim_start_matches(|c: char| c == ' ' || c == '\t');
    let Some(split_pos) = trimmed.find(|c: char| c == ' ' || c == '\t') else {
        return Err(syntax_err(
            line_no,
            "MML: には <トラック名> <MML 本文> が必要です",
        ));
    };
    let target_tok = trimmed.get(..split_pos).unwrap_or("");
    let rest = trimmed
        .get(split_pos..)
        .unwrap_or("")
        .trim_start_matches(|c: char| c == ' ' || c == '\t')
        .trim_end();
    if rest.is_empty() {
        return Err(syntax_err(line_no, "MML: の本文が空です"));
    }
    let target = parse_mml_target(target_tok, line_no)?;
    Ok(MnemonicStmt::Voice(VoiceSourceSpec::Mml(MmlVoiceSpec {
        target,
        body: String::from(rest),
    })))
}

/// 1 行のニーモニックテキストを厳密文法（引数必須命令のコロン直後空白必須）で解析します。
pub fn parse_mnemonic_line(line: &str, line_no: u32) -> CliResult<ParsedLine> {
    let stripped = line.trim_start_matches(|c: char| c == ' ' || c == '\t');
    if stripped.is_empty() || stripped.starts_with(';') || stripped.starts_with('#') {
        return Ok(ParsedLine::Empty);
    }
    let Some(colon_pos) = stripped.find(':') else {
        return Err(syntax_err(
            line_no,
            "ニーモニック行にはオペコード末尾のコロン ':' が必要です",
        ));
    };
    let opcode = stripped.get(..colon_pos).unwrap_or("");
    if opcode.is_empty() {
        return Err(syntax_err(line_no, "オペコードが空です"));
    }
    let after_colon = stripped.get(colon_pos.saturating_add(1)..).unwrap_or("");

    if let Some(ctrl) = parse_control_cmd(opcode, after_colon, line_no)? {
        return Ok(ParsedLine::Control(ctrl));
    }

    let is_known_stmt = opcode.eq_ignore_ascii_case("CFG")
        || opcode.eq_ignore_ascii_case("OSC")
        || opcode.eq_ignore_ascii_case("NES")
        || opcode.eq_ignore_ascii_case("SFX")
        || opcode.eq_ignore_ascii_case("MML")
        || opcode.eq_ignore_ascii_case("ENV")
        || opcode.eq_ignore_ascii_case("FLT")
        || opcode.eq_ignore_ascii_case("LFO")
        || opcode.eq_ignore_ascii_case("MIX");
    if !is_known_stmt {
        return Err(syntax_err(
            line_no,
            format!("未知のニーモニックオペコードです: {opcode}:"),
        ));
    }

    if !matches!(after_colon.chars().next(), Some(' ') | Some('\t')) {
        return Err(syntax_err(
            line_no,
            format!("{opcode}: のコロン直後には半角スペースまたはタブが必要です"),
        ));
    }
    let body = after_colon
        .trim_start_matches(|c: char| c == ' ' || c == '\t')
        .trim_end();
    if body.is_empty() {
        return Err(syntax_err(
            line_no,
            format!("{opcode}: のオペランドが空です"),
        ));
    }

    let stmt = if opcode.eq_ignore_ascii_case("CFG") {
        parse_cfg(body, line_no)?
    } else if opcode.eq_ignore_ascii_case("OSC") {
        parse_osc(body, line_no)?
    } else if opcode.eq_ignore_ascii_case("NES") {
        parse_nes(body, line_no)?
    } else if opcode.eq_ignore_ascii_case("SFX") {
        parse_sfx(body, line_no)?
    } else if opcode.eq_ignore_ascii_case("MML") {
        parse_mml(body, line_no)?
    } else if opcode.eq_ignore_ascii_case("ENV") {
        parse_env(body, line_no)?
    } else if opcode.eq_ignore_ascii_case("FLT") {
        parse_flt(body, line_no)?
    } else if opcode.eq_ignore_ascii_case("LFO") {
        parse_lfo(body, line_no)?
    } else {
        parse_mix(body, line_no)?
    };
    Ok(ParsedLine::Stmt(stmt))
}

/// 複数行スクリプトテキストを `SynthProject` へ読み込みます（`END:` 検出時に `true` を返します）。
pub fn parse_mnemonic_script(text: &str, project: &mut SynthProject) -> CliResult<bool> {
    let mut saw_end = false;
    for (idx, line) in text.lines().enumerate() {
        let line_no = (idx.saturating_add(1)) as u32;
        match parse_mnemonic_line(line, line_no)? {
            ParsedLine::Empty => {}
            ParsedLine::Stmt(stmt) => {
                project
                    .push_statement(line, stmt)
                    .map_err(|e| e.with_line(line_no))?;
            }
            ParsedLine::Control(ControlCmd::End) => {
                saw_end = true;
                break;
            }
            ParsedLine::Control(ControlCmd::Undo) => {
                let _ = project.undo_last()?;
            }
            ParsedLine::Control(ControlCmd::Clr) => {
                project.clear();
            }
            ParsedLine::Control(ControlCmd::List | ControlCmd::Help | ControlCmd::Quit) => {}
        }
    }
    Ok(saw_end)
}
