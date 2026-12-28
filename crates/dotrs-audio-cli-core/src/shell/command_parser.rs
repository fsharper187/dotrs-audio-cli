use alloc::format;
use alloc::string::String;
use dotrs_audio::{DeviceFallbackPolicy, DriveMode, LinuxBackendPolicy, ShareMode};

use crate::error::{CliError, CliErrorKind, CliResult};
use crate::shell::command::{
    BackendMutation, BgmCommand, BusTarget, CodecCliOptions, FireTarget, InputRouteSpec,
    MidiProfileArg, OutputRouteSpec, RecCommand, SeekTarget, SessionCommand, SynthCommand,
    VolTarget, WaitTarget,
};

fn syntax_err(msg: impl Into<String>) -> CliError {
    CliError::new(CliErrorKind::CommandSyntax, msg)
}

fn require_arg<'a>(args: &'a [String], idx: usize, label: &str) -> CliResult<&'a str> {
    args.get(idx)
        .map(String::as_str)
        .ok_or_else(|| syntax_err(format!("{label} が指定されていません")))
}

fn ensure_no_extra(args: &[String], expected: usize, cmd: &str) -> CliResult<()> {
    if args.len() > expected {
        return Err(syntax_err(format!("{cmd} コマンドに余剰な引数があります")));
    }
    Ok(())
}

fn parse_finite_f32_range(raw: &str, min: f32, max: f32, label: &str) -> CliResult<f32> {
    let val = raw
        .parse::<f32>()
        .map_err(|_| syntax_err(format!("{label} を数値として解釈できません: {raw}")))?;
    if !val.is_finite() || val < min || val > max {
        return Err(syntax_err(format!(
            "{label} は {min}〜{max} の有限値で指定してください: {raw}"
        )));
    }
    Ok(val)
}

fn parse_u64_range(raw: &str, min: u64, max: u64, label: &str) -> CliResult<u64> {
    let val = raw
        .parse::<u64>()
        .map_err(|_| syntax_err(format!("{label} を非負整数として解釈できません: {raw}")))?;
    if val < min || val > max {
        return Err(syntax_err(format!(
            "{label} は {min}〜{max} の範囲で指定してください: {raw}"
        )));
    }
    Ok(val)
}

fn parse_usize_range(raw: &str, min: usize, max: usize, label: &str) -> CliResult<usize> {
    let val = raw
        .parse::<usize>()
        .map_err(|_| syntax_err(format!("{label} を非負整数として解釈できません: {raw}")))?;
    if val < min || val > max {
        return Err(syntax_err(format!(
            "{label} は {min}〜{max} の範囲で指定してください: {raw}"
        )));
    }
    Ok(val)
}

fn parse_optional_index(args: &[String], idx: usize, label: &str) -> CliResult<Option<usize>> {
    match args.get(idx) {
        None => Ok(None),
        Some(raw) => {
            ensure_no_extra(args, idx.saturating_add(1), label)?;
            let parsed = raw
                .parse::<usize>()
                .map_err(|_| syntax_err(format!("{label} のデバイス番号が不正です: {raw}")))?;
            Ok(Some(parsed))
        }
    }
}

fn parse_midi_profile(raw: &str) -> CliResult<MidiProfileArg> {
    if raw.eq_ignore_ascii_case("gm") {
        Ok(MidiProfileArg::Gm)
    } else if raw.eq_ignore_ascii_case("nes") {
        Ok(MidiProfileArg::Nes)
    } else {
        Err(syntax_err(format!(
            "--midi には gm または nes を指定してください: {raw}"
        )))
    }
}

fn consume_codec_option(
    args: &[String],
    idx: &mut usize,
    codec: &mut CodecCliOptions,
) -> CliResult<bool> {
    let Some(flag) = args.get(*idx).map(String::as_str) else {
        return Ok(false);
    };
    if flag.eq_ignore_ascii_case("--enc") {
        let next = idx.saturating_add(1);
        let val = require_arg(args, next, "--enc の値")?;
        codec.enc = Some(String::from(val));
        *idx = next.saturating_add(1);
        return Ok(true);
    }
    if flag.eq_ignore_ascii_case("--bitrate") {
        let next = idx.saturating_add(1);
        let raw = require_arg(args, next, "--bitrate の値")?;
        let kbps = parse_u64_range(raw, 6, 4_000, "ビットレート（kbps）")? as u32;
        codec.bitrate_kbps = Some(kbps);
        *idx = next.saturating_add(1);
        return Ok(true);
    }
    if flag.eq_ignore_ascii_case("--wvc") {
        codec.wvc = true;
        *idx = idx.saturating_add(1);
        return Ok(true);
    }
    if flag.eq_ignore_ascii_case("--midi") {
        let next = idx.saturating_add(1);
        let raw = require_arg(args, next, "--midi の値")?;
        codec.midi_profile = parse_midi_profile(raw)?;
        *idx = next.saturating_add(1);
        return Ok(true);
    }
    if flag.eq_ignore_ascii_case("--quality") {
        let next = idx.saturating_add(1);
        let raw = require_arg(args, next, "--quality の値")?;
        codec.quality = Some(parse_finite_f32_range(raw, -0.1, 1.0, "品質値")?);
        *idx = next.saturating_add(1);
        return Ok(true);
    }
    Ok(false)
}

fn parse_codec_options(args: &[String], start_idx: usize, cmd: &str) -> CliResult<CodecCliOptions> {
    let mut codec = CodecCliOptions::default();
    let mut idx = start_idx;
    while idx < args.len() {
        if !consume_codec_option(args, &mut idx, &mut codec)? {
            let bad = args.get(idx).map(String::as_str).unwrap_or("");
            return Err(syntax_err(format!("{cmd} の未知のオプションです: {bad}")));
        }
    }
    Ok(codec)
}

fn parse_in(args: &[String]) -> CliResult<SessionCommand> {
    let sub = require_arg(args, 0, "in の入力種別")?.to_ascii_lowercase();
    let spec = match sub.as_str() {
        "none" => {
            ensure_no_extra(args, 1, "in none")?;
            InputRouteSpec::None
        }
        "mic" => InputRouteSpec::Mic(parse_optional_index(args, 1, "in mic")?),
        "loopback" => InputRouteSpec::Loopback(parse_optional_index(args, 1, "in loopback")?),
        "memory" => {
            ensure_no_extra(args, 2, "in memory")?;
            let freq = match args.get(1) {
                None => 440.0f32,
                Some(raw) => parse_finite_f32_range(raw, 1.0, 20_000.0, "メモリ入力周波数（Hz）")?,
            };
            InputRouteSpec::Memory(freq)
        }
        other => {
            return Err(syntax_err(format!(
                "in の種別が不正です（none / mic / loopback / memory）: {other}"
            )));
        }
    };
    Ok(SessionCommand::In(spec))
}

fn parse_out(args: &[String]) -> CliResult<SessionCommand> {
    let sub = require_arg(args, 0, "out の出力種別")?.to_ascii_lowercase();
    let spec = match sub.as_str() {
        "speaker" => OutputRouteSpec::Speaker(parse_optional_index(args, 1, "out speaker")?),
        "memory" => {
            ensure_no_extra(args, 1, "out memory")?;
            OutputRouteSpec::Memory
        }
        "null" => {
            ensure_no_extra(args, 1, "out null")?;
            OutputRouteSpec::Null
        }
        "file" => {
            let path = String::from(require_arg(args, 1, "out file の出力パス")?);
            let codec = parse_codec_options(args, 2, "out file")?;
            OutputRouteSpec::File { path, codec }
        }
        "both" => {
            let path = String::from(require_arg(args, 1, "out both の出力パス")?);
            let codec = parse_codec_options(args, 2, "out both")?;
            OutputRouteSpec::Both { path, codec }
        }
        other => {
            return Err(syntax_err(format!(
                "out の種別が不正です（speaker / file / both / memory / null）: {other}"
            )));
        }
    };
    Ok(SessionCommand::Out(spec))
}

fn parse_backend(args: &[String]) -> CliResult<SessionCommand> {
    let sub = require_arg(args, 0, "backend のサブコマンド")?.to_ascii_lowercase();
    let val = require_arg(args, 1, "backend の設定値")?;
    ensure_no_extra(args, 2, "backend")?;
    let val_lower = val.to_ascii_lowercase();

    let mutation = match sub.as_str() {
        "drive" => match val_lower.as_str() {
            "event" | "eventasync" => BackendMutation::Drive(DriveMode::EventAsync),
            "poll" | "polling" => BackendMutation::Drive(DriveMode::Polling),
            _ => {
                return Err(syntax_err(format!(
                    "backend drive は event または polling を指定してください: {val}"
                )));
            }
        },
        "winshare" => match val_lower.as_str() {
            "shared" => BackendMutation::WinShare(ShareMode::Shared),
            "exclusive" => BackendMutation::WinShare(ShareMode::Exclusive),
            _ => {
                return Err(syntax_err(format!(
                    "backend winshare は shared または exclusive を指定してください: {val}"
                )));
            }
        },
        "linux" => match val_lower.as_str() {
            "pulse-then-alsa" => BackendMutation::Linux(LinuxBackendPolicy::PulseThenAlsa),
            "alsa-then-pulse" => BackendMutation::Linux(LinuxBackendPolicy::AlsaThenPulse),
            "pulse-only" => BackendMutation::Linux(LinuxBackendPolicy::PulseSocketOnly),
            "alsa-only" => BackendMutation::Linux(LinuxBackendPolicy::AlsaOnly),
            _ => {
                return Err(syntax_err(format!(
                    "backend linux の値が不正です（pulse-then-alsa / alsa-then-pulse / pulse-only / alsa-only）: {val}"
                )));
            }
        },
        "frames" => {
            let frames = parse_usize_range(val, 64, 65_536, "バッファフレーム数")?;
            BackendMutation::Frames(frames)
        }
        "fallback" => match val_lower.as_str() {
            "error" => BackendMutation::Fallback(DeviceFallbackPolicy::ReturnError),
            "null" => BackendMutation::Fallback(DeviceFallbackPolicy::FallbackToNull),
            _ => {
                return Err(syntax_err(format!(
                    "backend fallback は error または null を指定してください: {val}"
                )));
            }
        },
        other => {
            return Err(syntax_err(format!(
                "backend のサブコマンドが不正です（drive / winshare / linux / frames / fallback）: {other}"
            )));
        }
    };
    Ok(SessionCommand::Backend(mutation))
}

fn parse_format(args: &[String]) -> CliResult<SessionCommand> {
    let rate_raw = require_arg(args, 0, "サンプルレート（Hz）")?;
    let ch_raw = require_arg(args, 1, "チャンネル数")?;
    ensure_no_extra(args, 2, "format")?;
    let sample_rate = parse_u64_range(rate_raw, 8_000, 192_000, "サンプルレート（Hz）")? as u32;
    let channels = parse_u64_range(ch_raw, 1, 8, "チャンネル数")? as u16;
    Ok(SessionCommand::Format {
        sample_rate,
        channels,
    })
}

fn parse_bgm(args: &[String]) -> CliResult<SessionCommand> {
    let sub = require_arg(args, 0, "bgm のサブコマンド")?.to_ascii_lowercase();
    if sub == "clear" {
        ensure_no_extra(args, 1, "bgm clear")?;
        return Ok(SessionCommand::Bgm(BgmCommand::Clear));
    }
    if sub != "load" {
        return Err(syntax_err(format!(
            "bgm のサブコマンドが不正です（load / clear）: {sub}"
        )));
    }
    let path = String::from(require_arg(args, 1, "bgm load のファイルパス")?);
    let mut loop_enabled = false;
    let mut midi_profile = MidiProfileArg::Gm;
    let mut idx = 2usize;
    while let Some(flag) = args.get(idx).map(String::as_str) {
        if flag.eq_ignore_ascii_case("--loop") {
            loop_enabled = true;
            idx = idx.saturating_add(1);
        } else if flag.eq_ignore_ascii_case("--midi") {
            let next = idx.saturating_add(1);
            let raw = require_arg(args, next, "--midi の値")?;
            midi_profile = parse_midi_profile(raw)?;
            idx = next.saturating_add(1);
        } else {
            return Err(syntax_err(format!(
                "bgm load の未知のオプションです: {flag}"
            )));
        }
    }
    Ok(SessionCommand::Bgm(BgmCommand::Load {
        path,
        loop_enabled,
        midi_profile,
    }))
}

fn parse_synth(args: &[String]) -> CliResult<SessionCommand> {
    if args.is_empty() {
        return Ok(SessionCommand::Synth(SynthCommand::Enter));
    }
    let sub = require_arg(args, 0, "synth のサブコマンド")?.to_ascii_lowercase();
    if sub == "load" {
        let path = String::from(require_arg(args, 1, "synth load のファイルパス")?);
        ensure_no_extra(args, 2, "synth load")?;
        Ok(SessionCommand::Synth(SynthCommand::LoadScript(path)))
    } else {
        Err(syntax_err(format!(
            "synth の引数が不正です（省略 または load <path>）: {sub}"
        )))
    }
}

fn parse_rec(args: &[String]) -> CliResult<SessionCommand> {
    let sub = require_arg(args, 0, "rec のサブコマンド")?.to_ascii_lowercase();
    match sub.as_str() {
        "start" => {
            let path = String::from(require_arg(args, 1, "rec start の出力パス")?);
            let codec = parse_codec_options(args, 2, "rec start")?;
            Ok(SessionCommand::Rec(RecCommand::Start { path, codec }))
        }
        "stop" => {
            ensure_no_extra(args, 1, "rec stop")?;
            Ok(SessionCommand::Rec(RecCommand::Stop))
        }
        other => Err(syntax_err(format!(
            "rec のサブコマンドが不正です（start / stop）: {other}"
        ))),
    }
}

fn parse_mic(args: &[String]) -> CliResult<SessionCommand> {
    let raw = require_arg(args, 0, "mic の状態（on / off）")?;
    ensure_no_extra(args, 1, "mic")?;
    if raw.eq_ignore_ascii_case("on") {
        Ok(SessionCommand::Mic(true))
    } else if raw.eq_ignore_ascii_case("off") {
        Ok(SessionCommand::Mic(false))
    } else {
        Err(syntax_err(format!(
            "mic には on または off を指定してください: {raw}"
        )))
    }
}

fn parse_vol(args: &[String]) -> CliResult<SessionCommand> {
    let target_raw = require_arg(args, 0, "vol の対象")?.to_ascii_lowercase();
    let val_raw = require_arg(args, 1, "vol の値")?;
    ensure_no_extra(args, 2, "vol")?;
    let target = match target_raw.as_str() {
        "master" => VolTarget::Master,
        "bgm" => VolTarget::Bgm,
        "mic" => VolTarget::Mic,
        "synth" => VolTarget::Synth,
        other => {
            return Err(syntax_err(format!(
                "vol の対象が不正です（master / bgm / mic / synth）: {other}"
            )));
        }
    };
    let value = parse_finite_f32_range(val_raw, 0.0, 2.0, "音量")?;
    Ok(SessionCommand::Vol { target, value })
}

fn parse_pan(args: &[String]) -> CliResult<SessionCommand> {
    let target_raw = require_arg(args, 0, "pan の対象")?.to_ascii_lowercase();
    let val_raw = require_arg(args, 1, "pan の値")?;
    ensure_no_extra(args, 2, "pan")?;
    let target = match target_raw.as_str() {
        "bgm" => BusTarget::Bgm,
        "mic" => BusTarget::Mic,
        "synth" => BusTarget::Synth,
        other => {
            return Err(syntax_err(format!(
                "pan の対象が不正です（bgm / mic / synth）: {other}"
            )));
        }
    };
    let value = parse_finite_f32_range(val_raw, -1.0, 1.0, "パン")?;
    Ok(SessionCommand::Pan { target, value })
}

fn parse_seek(args: &[String]) -> CliResult<SessionCommand> {
    let raw = require_arg(args, 0, "seek の位置")?;
    ensure_no_extra(args, 1, "seek")?;
    if let Some(frame_str) = raw.strip_prefix("frame:") {
        let frame = parse_u64_range(frame_str, 0, u64::MAX, "シークフレーム")?;
        Ok(SessionCommand::Seek(SeekTarget::Frame(frame)))
    } else if let Some(frame_str) = raw.strip_prefix("FRAME:") {
        let frame = parse_u64_range(frame_str, 0, u64::MAX, "シークフレーム")?;
        Ok(SessionCommand::Seek(SeekTarget::Frame(frame)))
    } else {
        let secs = parse_finite_f32_range(raw, 0.0, 86_400.0, "シーク秒数")?;
        Ok(SessionCommand::Seek(SeekTarget::Seconds(secs)))
    }
}

fn parse_fire(args: &[String]) -> CliResult<SessionCommand> {
    let raw_target = require_arg(args, 0, "fire の対象（1〜8 またはプリセット名）")?;
    let target = if let Ok(slot) = raw_target.parse::<usize>() {
        if !(1..=8).contains(&slot) {
            return Err(syntax_err(format!(
                "fire のスロット番号は 1〜8 で指定してください: {slot}"
            )));
        }
        FireTarget::Slot(slot)
    } else {
        FireTarget::Preset(String::from(raw_target))
    };

    let mut vol = None;
    let mut pan = None;
    let mut pitch = None;
    let mut idx = 1usize;
    while let Some(flag) = args.get(idx).map(String::as_str) {
        let next = idx.saturating_add(1);
        if flag.eq_ignore_ascii_case("--vol") {
            let v = require_arg(args, next, "--vol の値")?;
            vol = Some(parse_finite_f32_range(v, 0.0, 2.0, "発音音量")?);
        } else if flag.eq_ignore_ascii_case("--pan") {
            let v = require_arg(args, next, "--pan の値")?;
            pan = Some(parse_finite_f32_range(v, -1.0, 1.0, "発音パン")?);
        } else if flag.eq_ignore_ascii_case("--pitch") {
            let v = require_arg(args, next, "--pitch の値")?;
            pitch = Some(parse_finite_f32_range(v, -24.0, 24.0, "ピッチ（半音）")?);
        } else {
            return Err(syntax_err(format!("fire の未知のオプションです: {flag}")));
        }
        idx = next.saturating_add(1);
    }

    Ok(SessionCommand::Fire {
        target,
        vol,
        pan,
        pitch,
    })
}

fn parse_wait(args: &[String]) -> CliResult<SessionCommand> {
    let raw = require_arg(args, 0, "wait の待機指定（ミリ秒 または bgm-end）")?;
    ensure_no_extra(args, 1, "wait")?;
    if raw.eq_ignore_ascii_case("bgm-end") {
        Ok(SessionCommand::Wait(WaitTarget::BgmEnd))
    } else {
        let ms = parse_u64_range(raw, 0, 3_600_000, "待機ミリ秒")?;
        Ok(SessionCommand::Wait(WaitTarget::Millis(ms)))
    }
}

fn parse_convert(args: &[String]) -> CliResult<SessionCommand> {
    let input = String::from(require_arg(args, 0, "convert の入力パス")?);
    let output = String::from(require_arg(args, 1, "convert の出力パス")?);
    let mut rate = None;
    let mut channels = None;
    let mut codec = CodecCliOptions::default();
    let mut idx = 2usize;

    while let Some(flag) = args.get(idx).map(String::as_str) {
        if flag.eq_ignore_ascii_case("--rate") {
            let next = idx.saturating_add(1);
            let raw = require_arg(args, next, "--rate の値")?;
            rate = Some(parse_u64_range(raw, 8_000, 192_000, "サンプルレート（Hz）")? as u32);
            idx = next.saturating_add(1);
        } else if flag.eq_ignore_ascii_case("--channels") {
            let next = idx.saturating_add(1);
            let raw = require_arg(args, next, "--channels の値")?;
            channels = Some(parse_u64_range(raw, 1, 8, "チャンネル数")? as u16);
            idx = next.saturating_add(1);
        } else if consume_codec_option(args, &mut idx, &mut codec)? {
            continue;
        } else {
            return Err(syntax_err(format!(
                "convert の未知のオプションです: {flag}"
            )));
        }
    }

    Ok(SessionCommand::Convert {
        input,
        output,
        rate,
        channels,
        codec,
    })
}

/// トークン列を `SessionCommand` AST へ変換します（コマンド名は大文字小文字非区別）。
pub fn parse_command_tokens(tokens: &[String]) -> CliResult<SessionCommand> {
    let Some(head) = tokens.first() else {
        return Err(syntax_err("コマンドが空です"));
    };
    let args = tokens.get(1..).unwrap_or(&[]);
    let cmd = head.to_ascii_lowercase();

    match cmd.as_str() {
        "help" | "?" => {
            ensure_no_extra(args, 1, "help")?;
            Ok(SessionCommand::Help(args.first().cloned()))
        }
        "devices" => {
            ensure_no_extra(args, 0, "devices")?;
            Ok(SessionCommand::Devices)
        }
        "in" => parse_in(args),
        "out" => parse_out(args),
        "backend" => parse_backend(args),
        "format" => parse_format(args),
        "bgm" => parse_bgm(args),
        "synth" => parse_synth(args),
        "start" => {
            ensure_no_extra(args, 0, "start")?;
            Ok(SessionCommand::Start)
        }
        "stop" => {
            ensure_no_extra(args, 0, "stop")?;
            Ok(SessionCommand::Stop)
        }
        "pause" => {
            ensure_no_extra(args, 0, "pause")?;
            Ok(SessionCommand::Pause)
        }
        "resume" => {
            ensure_no_extra(args, 0, "resume")?;
            Ok(SessionCommand::Resume)
        }
        "rec" => parse_rec(args),
        "mic" => parse_mic(args),
        "vol" => parse_vol(args),
        "pan" => parse_pan(args),
        "seek" => parse_seek(args),
        "tempo" => {
            let raw = require_arg(args, 0, "tempo の倍率")?;
            ensure_no_extra(args, 1, "tempo")?;
            Ok(SessionCommand::Tempo(parse_finite_f32_range(
                raw,
                0.25,
                4.0,
                "テンポ倍率",
            )?))
        }
        "fire" => parse_fire(args),
        "wait" => parse_wait(args),
        "status" => {
            ensure_no_extra(args, 0, "status")?;
            Ok(SessionCommand::Status)
        }
        "meter" => {
            ensure_no_extra(args, 1, "meter")?;
            let count = match args.first() {
                None => None,
                Some(raw) => Some(parse_usize_range(raw, 1, 100, "メーター表示回数")?),
            };
            Ok(SessionCommand::Meter(count))
        }
        "info" => {
            let path = String::from(require_arg(args, 0, "info のファイルパス")?);
            ensure_no_extra(args, 1, "info")?;
            Ok(SessionCommand::Info(path))
        }
        "convert" => parse_convert(args),
        "bench" => {
            ensure_no_extra(args, 1, "bench")?;
            Ok(SessionCommand::Bench(args.first().cloned()))
        }
        "doctor" => {
            ensure_no_extra(args, 0, "doctor")?;
            Ok(SessionCommand::Doctor)
        }
        "quit" | "exit" => {
            ensure_no_extra(args, 0, "quit")?;
            Ok(SessionCommand::Quit)
        }
        other => Err(syntax_err(format!("不明なコマンドです: {other}"))),
    }
}
