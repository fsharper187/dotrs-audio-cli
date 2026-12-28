use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use dotrs::System::IO::{IoError, IoErrorKind};
use dotrs_audio::codec::{CodecError, CodecErrorKind};
use dotrs_audio::{
    AudioError, AudioErrorKind, AudioOutputOptions, AudioOutputStream, MmlErrorKind, MmlParseError,
    OutputTarget, SynthError, SynthErrorKind,
};
use dotrs_audio_cli_core::{CLI_NAME, CLI_VERSION, CliError, CliErrorKind};

fn check_eq_str(actual: &str, expected: &str, label: &str) -> Result<(), String> {
    if actual == expected {
        Ok(())
    } else {
        Err(format!("{label}: expected='{expected}', actual='{actual}'"))
    }
}

fn check_eq_kind(actual: CliErrorKind, expected: CliErrorKind, label: &str) -> Result<(), String> {
    if actual == expected {
        Ok(())
    } else {
        Err(format!("{label}: expected={expected:?}, actual={actual:?}"))
    }
}

pub fn test_cli_error_display_and_conversions() -> Result<(), String> {
    let all_kinds = [
        CliErrorKind::Io,
        CliErrorKind::Audio,
        CliErrorKind::Codec,
        CliErrorKind::Synth,
        CliErrorKind::Mml,
        CliErrorKind::InvalidArgs,
        CliErrorKind::CommandSyntax,
        CliErrorKind::MnemonicSyntax,
        CliErrorKind::InvalidState,
        CliErrorKind::DeviceNotFound,
        CliErrorKind::QuotaExceeded,
        CliErrorKind::UnsupportedFormat,
        CliErrorKind::Internal,
    ];
    for kind in all_kinds {
        let err = CliError::from_kind(kind);
        check_eq_kind(err.kind(), kind, "CliErrorKind 一致")?;
        if err.message().is_empty() {
            return Err(format!("{kind:?} の既定メッセージが空です"));
        }
        check_eq_str(&format!("{err}"), kind.default_message(), "Display 一致")?;
    }

    let with_line = CliError::new(CliErrorKind::CommandSyntax, "不明なコマンドです").with_line(7);
    if with_line.detail_line() != Some(7) {
        return Err(String::from("detail_line が 7 ではありません"));
    }
    check_eq_str(
        &format!("{with_line}"),
        "行 7: 不明なコマンドです",
        "with_line Display 形式",
    )?;

    let io_src = IoError::new(IoErrorKind::NotFound, "対象ファイルがありません");
    let io_cli: CliError = io_src.into();
    check_eq_kind(io_cli.kind(), CliErrorKind::Io, "IoError 種別変換")?;
    check_eq_str(
        io_cli.message(),
        "対象ファイルがありません",
        "IoError メッセージ保持",
    )?;

    let audio_quota: CliError = AudioError::from_kind(AudioErrorKind::QuotaExceeded).into();
    check_eq_kind(
        audio_quota.kind(),
        CliErrorKind::QuotaExceeded,
        "AudioError QuotaExceeded 変換",
    )?;
    check_eq_str(
        audio_quota.message(),
        AudioErrorKind::QuotaExceeded.default_message(),
        "AudioError メッセージ保持",
    )?;

    let audio_dev: CliError = AudioError::from_kind(AudioErrorKind::DeviceNotFound).into();
    check_eq_kind(
        audio_dev.kind(),
        CliErrorKind::DeviceNotFound,
        "AudioError DeviceNotFound 変換",
    )?;

    let audio_fmt: CliError = AudioError::from_kind(AudioErrorKind::UnsupportedFormat).into();
    check_eq_kind(
        audio_fmt.kind(),
        CliErrorKind::UnsupportedFormat,
        "AudioError UnsupportedFormat 変換",
    )?;

    let audio_state: CliError = AudioError::from_kind(AudioErrorKind::StreamClosed).into();
    check_eq_kind(
        audio_state.kind(),
        CliErrorKind::InvalidState,
        "AudioError StreamClosed 変換",
    )?;

    let codec_fmt: CliError = CodecError::from_kind(CodecErrorKind::UnsupportedContainer).into();
    check_eq_kind(
        codec_fmt.kind(),
        CliErrorKind::UnsupportedFormat,
        "CodecError UnsupportedContainer 変換",
    )?;
    check_eq_str(
        codec_fmt.message(),
        CodecErrorKind::UnsupportedContainer.default_message(),
        "CodecError メッセージ保持",
    )?;

    let codec_quota: CliError = CodecError::from_kind(CodecErrorKind::QuotaExceeded).into();
    check_eq_kind(
        codec_quota.kind(),
        CliErrorKind::QuotaExceeded,
        "CodecError QuotaExceeded 変換",
    )?;

    let synth_err: CliError = SynthError::from_kind(SynthErrorKind::InvalidFrequency).into();
    check_eq_kind(synth_err.kind(), CliErrorKind::Synth, "SynthError 変換")?;
    check_eq_str(
        synth_err.message(),
        SynthErrorKind::InvalidFrequency.default_message(),
        "SynthError メッセージ保持",
    )?;

    let synth_limit: CliError =
        SynthError::from_kind(SynthErrorKind::SequencerLimitExceeded).into();
    check_eq_kind(
        synth_limit.kind(),
        CliErrorKind::QuotaExceeded,
        "SynthError SequencerLimitExceeded 変換",
    )?;

    let mml_err: CliError = MmlParseError::new(MmlErrorKind::UnexpectedByte, 0, 12, 3, 45).into();
    check_eq_kind(mml_err.kind(), CliErrorKind::Mml, "MmlParseError 種別変換")?;
    if mml_err.detail_line() != Some(12) {
        return Err(String::from("MmlParseError の行番号が保持されていません"));
    }
    check_eq_str(
        &format!("{mml_err}"),
        &format!("行 12: {}", MmlErrorKind::UnexpectedByte.default_message()),
        "MmlParseError Display 形式",
    )?;

    let mml_limit: CliError = MmlParseError::new(MmlErrorKind::TooManyEvents, 0, 4, 1, 20).into();
    check_eq_kind(
        mml_limit.kind(),
        CliErrorKind::QuotaExceeded,
        "MmlParseError 上限超過変換",
    )?;

    Ok(())
}

pub fn test_audio_memory_output_smoke() -> Result<(), String> {
    let opts = AudioOutputOptions::new()
        .with_sample_rate(48_000)
        .with_channels(2)
        .with_target(OutputTarget::Memory)
        .with_simulated_device_format(48_000, 2);
    let mut stream =
        AudioOutputStream::create(&opts).map_err(|e| format!("メモリストリーム作成失敗: {e}"))?;

    let frames = 64usize;
    let channels = 2usize;
    let total_samples = frames.saturating_mul(channels);
    let mut input: Vec<f32> = Vec::with_capacity(total_samples);
    let mut frame = 0usize;
    while frame < frames {
        let base = (frame.saturating_add(1) as f32) / 64.0f32;
        input.push(base * 0.5f32);
        input.push(-base * 0.25f32);
        frame = frame.saturating_add(1);
    }

    let written = stream
        .write_frames_f32(&input)
        .map_err(|e| format!("write_frames_f32 失敗: {e}"))?;
    if written != frames {
        return Err(format!(
            "書き込みフレーム数不一致: expected={frames}, actual={written}"
        ));
    }

    let pumped = stream
        .pump_device_frames(frames)
        .map_err(|e| format!("pump_device_frames 失敗: {e}"))?;
    if pumped != frames {
        return Err(format!(
            "ポンプフレーム数不一致: expected={frames}, actual={pumped}"
        ));
    }

    let captured = stream.captured_device_samples();
    if captured.len() != total_samples {
        return Err(format!(
            "キャプチャサンプル数不一致: expected={total_samples}, actual={}",
            captured.len()
        ));
    }

    let mut idx = 0usize;
    while idx < total_samples {
        let (Some(&exp), Some(&act)) = (input.get(idx), captured.get(idx)) else {
            return Err(format!("サンプル参照範囲外: idx={idx}"));
        };
        if act.to_bits() != exp.to_bits() {
            return Err(format!(
                "サンプル不一致 idx={idx}: expected={exp}, actual={act}"
            ));
        }
        idx = idx.saturating_add(1);
    }

    stream.close();
    Ok(())
}

pub fn test_version_metadata() -> Result<(), String> {
    check_eq_str(CLI_NAME, "dotrs-audio-cli", "CLI_NAME 一致")?;
    if CLI_VERSION.is_empty() {
        return Err(String::from("CLI_VERSION が空です"));
    }
    Ok(())
}
