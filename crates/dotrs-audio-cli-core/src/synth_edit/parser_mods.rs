use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use dotrs_audio::{BiquadMode, Note, NoteName};

use crate::error::{CliError, CliErrorKind, CliResult};
use crate::synth_edit::ast::{
    ControlCmd, MAX_SYNTH_DURATION_SECS, MnemonicStmt, VoiceEnvMod, VoiceFilterMod, VoiceLfoKind,
    VoiceLfoMod, VoiceMixMod, VoicePlacement,
};

pub(crate) fn syntax_err(line_no: u32, message: impl Into<String>) -> CliError {
    CliError::new(CliErrorKind::MnemonicSyntax, message).with_line(line_no)
}

pub(crate) fn split_ascii_ws(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    for part in text.split(|c: char| c == ' ' || c == '\t') {
        if !part.is_empty() {
            out.push(part);
        }
    }
    out
}

pub(crate) fn parse_finite_f32(tok: &str, line_no: u32, label: &str) -> CliResult<f32> {
    let val = tok
        .parse::<f32>()
        .map_err(|_| syntax_err(line_no, format!("{label} の数値が不正です: {tok}")))?;
    if !val.is_finite() {
        return Err(syntax_err(
            line_no,
            format!("{label} に非有限値（NaN/Inf）は指定できません: {tok}"),
        ));
    }
    Ok(val)
}

pub(crate) fn parse_range_f32(
    tok: &str,
    min: f32,
    max: f32,
    line_no: u32,
    label: &str,
) -> CliResult<f32> {
    let val = parse_finite_f32(tok, line_no, label)?;
    if val < min || val > max {
        return Err(syntax_err(
            line_no,
            format!("{label} は {min}〜{max} の範囲で指定してください: {tok}"),
        ));
    }
    Ok(val)
}

pub(crate) fn parse_u32_range(
    tok: &str,
    min: u32,
    max: u32,
    line_no: u32,
    label: &str,
) -> CliResult<u32> {
    let val = tok
        .parse::<u32>()
        .map_err(|_| syntax_err(line_no, format!("{label} の整数が不正です: {tok}")))?;
    if val < min || val > max {
        return Err(syntax_err(
            line_no,
            format!("{label} は {min}〜{max} の範囲で指定してください: {tok}"),
        ));
    }
    Ok(val)
}

pub(crate) fn parse_u8_range(
    tok: &str,
    min: u8,
    max: u8,
    line_no: u32,
    label: &str,
) -> CliResult<u8> {
    let v = parse_u32_range(tok, u32::from(min), u32::from(max), line_no, label)?;
    Ok(v as u8)
}

pub(crate) fn parse_duration_secs(tok: &str, line_no: u32, allow_zero: bool) -> CliResult<f32> {
    let secs = if let Some(ms_str) = tok
        .strip_suffix("ms")
        .or_else(|| tok.strip_suffix("MS"))
        .or_else(|| tok.strip_suffix("Ms"))
    {
        parse_finite_f32(ms_str, line_no, "時間（ms）")? * 0.001
    } else if let Some(s_str) = tok.strip_suffix('s').or_else(|| tok.strip_suffix('S')) {
        parse_finite_f32(s_str, line_no, "時間（s）")?
    } else {
        parse_finite_f32(tok, line_no, "時間（s）")?
    };

    let min_ok = if allow_zero { secs >= 0.0 } else { secs > 0.0 };
    if !min_ok || secs > MAX_SYNTH_DURATION_SECS {
        return Err(syntax_err(
            line_no,
            format!(
                "時間は {}〜{MAX_SYNTH_DURATION_SECS} 秒の範囲で指定してください: {tok}",
                if allow_zero { "0" } else { "0 より大きい" }
            ),
        ));
    }
    Ok(secs)
}

fn parse_note_name_hz(tok: &str) -> Option<f32> {
    let mut chars = tok.chars();
    let base_ch = chars.next()?.to_ascii_uppercase();
    let rest = chars.as_str();
    let (acc, oct_str) = if let Some(r) = rest.strip_prefix('#') {
        (1i32, r)
    } else if let Some(r) = rest.strip_prefix('b') {
        (-1i32, r)
    } else {
        (0i32, rest)
    };
    if oct_str.is_empty() {
        return None;
    }
    let octave = oct_str.parse::<i8>().ok()?;
    let base_semi = match base_ch {
        'C' => 0i32,
        'D' => 2,
        'E' => 4,
        'F' => 5,
        'G' => 7,
        'A' => 9,
        'B' => 11,
        _ => return None,
    };
    let shifted = (base_semi + acc).rem_euclid(12);
    let oct_adj = if base_semi + acc < 0 {
        octave.checked_sub(1)?
    } else if base_semi + acc >= 12 {
        octave.checked_add(1)?
    } else {
        octave
    };
    let note_name = match shifted {
        0 => NoteName::C,
        1 => NoteName::Cs,
        2 => NoteName::D,
        3 => NoteName::Ds,
        4 => NoteName::E,
        5 => NoteName::F,
        6 => NoteName::Fs,
        7 => NoteName::G,
        8 => NoteName::Gs,
        9 => NoteName::A,
        10 => NoteName::As,
        _ => NoteName::B,
    };
    Note::create(note_name, oct_adj).ok().map(Note::to_hz)
}

pub(crate) fn parse_freq_or_note_hz(tok: &str, line_no: u32) -> CliResult<f32> {
    if let Some(hz) = parse_note_name_hz(tok) {
        if (1.0..=24_000.0).contains(&hz) {
            return Ok(hz);
        }
        return Err(syntax_err(
            line_no,
            format!("音名の周波数が許容範囲外です: {tok}"),
        ));
    }
    let stripped = tok
        .strip_suffix("Hz")
        .or_else(|| tok.strip_suffix("hz"))
        .or_else(|| tok.strip_suffix("HZ"))
        .unwrap_or(tok);
    parse_range_f32(stripped, 1.0, 24_000.0, line_no, "周波数（Hz）")
}

pub(crate) fn split_kv(tok: &str, line_no: u32) -> CliResult<(&str, &str)> {
    let Some((k, v)) = tok.split_once('=') else {
        return Err(syntax_err(
            line_no,
            format!("key=value 形式のオプションが必要です: {tok}"),
        ));
    };
    if k.is_empty() || v.is_empty() {
        return Err(syntax_err(
            line_no,
            format!("key=value のキーまたは値が空です: {tok}"),
        ));
    }
    Ok((k, v))
}

pub(crate) fn parse_env(body: &str, line_no: u32) -> CliResult<MnemonicStmt> {
    let tokens = split_ascii_ws(body);
    if tokens.is_empty() {
        return Err(syntax_err(
            line_no,
            "ENV: には 1 つ以上の ADSR パラメータが必要です",
        ));
    }
    let mut env = VoiceEnvMod::new();
    for tok in tokens {
        let (k, v) = split_kv(tok, line_no)?;
        if k.eq_ignore_ascii_case("attack") || k.eq_ignore_ascii_case("a") {
            env.attack_secs = parse_duration_secs(v, line_no, true)?;
        } else if k.eq_ignore_ascii_case("decay") || k.eq_ignore_ascii_case("d") {
            env.decay_secs = parse_duration_secs(v, line_no, true)?;
        } else if k.eq_ignore_ascii_case("sustain") || k.eq_ignore_ascii_case("s") {
            env.sustain_level = parse_range_f32(v, 0.0, 1.0, line_no, "sustain")?;
        } else if k.eq_ignore_ascii_case("release") || k.eq_ignore_ascii_case("r") {
            env.release_secs = parse_duration_secs(v, line_no, true)?;
        } else {
            return Err(syntax_err(
                line_no,
                format!("ENV: の未知オプションです: {k}"),
            ));
        }
    }
    Ok(MnemonicStmt::Env(env))
}

pub(crate) fn parse_flt(body: &str, line_no: u32) -> CliResult<MnemonicStmt> {
    let tokens = split_ascii_ws(body);
    let Some(&mode_tok) = tokens.first() else {
        return Err(syntax_err(
            line_no,
            "FLT: には <lpf|hpf|bpf> <cutoff_hz> [q=...] が必要です",
        ));
    };
    let mode = if mode_tok.eq_ignore_ascii_case("lpf") {
        BiquadMode::LowPass
    } else if mode_tok.eq_ignore_ascii_case("hpf") {
        BiquadMode::HighPass
    } else if mode_tok.eq_ignore_ascii_case("bpf") {
        BiquadMode::BandPass
    } else {
        return Err(syntax_err(
            line_no,
            format!("FLT: のフィルタ種別が不正です: {mode_tok}"),
        ));
    };
    let Some(&cut_tok) = tokens.get(1) else {
        return Err(syntax_err(
            line_no,
            "FLT: のカットオフ周波数が不足しています",
        ));
    };
    let cut_clean = cut_tok
        .strip_suffix("Hz")
        .or_else(|| cut_tok.strip_suffix("hz"))
        .unwrap_or(cut_tok);
    let cutoff_hz = parse_range_f32(cut_clean, 10.0, 24_000.0, line_no, "cutoff_hz")?;
    let mut q = 0.707_106_77;
    for &tok in tokens.get(2..).unwrap_or(&[]) {
        let (k, v) = split_kv(tok, line_no)?;
        if k.eq_ignore_ascii_case("q") {
            q = parse_range_f32(v, 0.05, 20.0, line_no, "q")?;
        } else {
            return Err(syntax_err(
                line_no,
                format!("FLT: の未知オプションです: {k}"),
            ));
        }
    }
    Ok(MnemonicStmt::Flt(VoiceFilterMod { mode, cutoff_hz, q }))
}

pub(crate) fn parse_lfo(body: &str, line_no: u32) -> CliResult<MnemonicStmt> {
    let tokens = split_ascii_ws(body);
    if tokens.len() != 3 {
        return Err(syntax_err(
            line_no,
            "LFO: は <vibrato|tremolo|bend> <rate_hz> <depth> の 3 引数を指定してください",
        ));
    }
    let kind_tok = tokens.first().copied().unwrap_or("");
    let rate_tok = tokens.get(1).copied().unwrap_or("");
    let depth_tok = tokens.get(2).copied().unwrap_or("");
    let kind = if kind_tok.eq_ignore_ascii_case("vibrato") {
        VoiceLfoKind::Vibrato
    } else if kind_tok.eq_ignore_ascii_case("tremolo") {
        VoiceLfoKind::Tremolo
    } else if kind_tok.eq_ignore_ascii_case("bend") {
        VoiceLfoKind::Bend
    } else {
        return Err(syntax_err(
            line_no,
            format!("未知の LFO 種別です: {kind_tok}"),
        ));
    };
    let rate_hz = parse_range_f32(rate_tok, 0.0, 100.0, line_no, "LFO rate_hz")?;
    let max_depth = match kind {
        VoiceLfoKind::Vibrato | VoiceLfoKind::Bend => 24.0,
        VoiceLfoKind::Tremolo => 1.0,
    };
    let depth = parse_range_f32(depth_tok, 0.0, max_depth, line_no, "LFO depth")?;
    Ok(MnemonicStmt::Lfo(VoiceLfoMod {
        kind,
        rate_hz,
        depth,
    }))
}

pub(crate) fn parse_mix(body: &str, line_no: u32) -> CliResult<MnemonicStmt> {
    let tokens = split_ascii_ws(body);
    if tokens.is_empty() {
        return Err(syntax_err(
            line_no,
            "MIX: には 1 つ以上のミックス項目が必要です",
        ));
    }
    let mut mix = VoiceMixMod::new();
    for tok in tokens {
        let (k, v) = split_kv(tok, line_no)?;
        if k.eq_ignore_ascii_case("at") {
            if v.eq_ignore_ascii_case("after") {
                mix.placement = VoicePlacement::AfterPrevious;
            } else {
                mix.placement = VoicePlacement::AtSecs(parse_duration_secs(v, line_no, true)?);
            }
        } else if k.eq_ignore_ascii_case("vol") {
            mix.vol = parse_range_f32(v, 0.0, 2.0, line_no, "vol")?;
        } else if k.eq_ignore_ascii_case("pan") {
            mix.pan = parse_range_f32(v, -1.0, 1.0, line_no, "pan")?;
        } else if k.eq_ignore_ascii_case("pitch") {
            mix.pitch = parse_range_f32(v, 0.25, 4.0, line_no, "pitch")?;
        } else {
            return Err(syntax_err(
                line_no,
                format!("MIX: の未知オプションです: {k}"),
            ));
        }
    }
    Ok(MnemonicStmt::Mix(mix))
}

pub(crate) fn parse_control_cmd(
    opcode: &str,
    after_colon: &str,
    line_no: u32,
) -> CliResult<Option<ControlCmd>> {
    let cmd = if opcode.eq_ignore_ascii_case("END") {
        ControlCmd::End
    } else if opcode.eq_ignore_ascii_case("LIST") {
        ControlCmd::List
    } else if opcode.eq_ignore_ascii_case("UNDO") {
        ControlCmd::Undo
    } else if opcode.eq_ignore_ascii_case("CLR") {
        ControlCmd::Clr
    } else if opcode.eq_ignore_ascii_case("HELP") {
        ControlCmd::Help
    } else if opcode.eq_ignore_ascii_case("QUIT") {
        ControlCmd::Quit
    } else {
        return Ok(None);
    };
    if !after_colon.trim().is_empty() {
        return Err(syntax_err(
            line_no,
            format!("{opcode}: は引数を取らない制御命令です"),
        ));
    }
    Ok(Some(cmd))
}
