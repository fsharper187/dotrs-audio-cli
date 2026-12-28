use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use dotrs::System::Diagnostics::Stopwatch;
use dotrs::System::IO::{Directory, File, Path};
use dotrs::System::Threading::sleep_ms;
use dotrs_audio::codec::write_smf_file_with_quota;
use dotrs_audio::{AudioOutputOptions, AudioOutputStream, AudioQuota, OutputTarget};

use crate::engine::PatchbayEngine;
use crate::error::{CliError, CliErrorKind, CliResult};
use crate::shell::command::CodecCliOptions;
use crate::shell::lexer::tokenize_line;
use crate::synth_edit::ast::{RenderedClip, SynthProject};
use crate::synth_edit::render::render_project_split;
use crate::synth_edit::smf_export::build_smf_from_project;
use crate::tools::encode_out::write_pcm_to_path;

/// `END:` 後アクションメニューで選択された操作です。
#[derive(Clone, Debug, PartialEq)]
pub enum SynthMenuAction {
    /// 合成済みクリップをスロット（`1..=8`）へ登録します。
    Slot(usize),
    /// リアルタイムエンジンの `SYNTH` 持続トラック予約へ格納します。
    Track { loop_enabled: bool },
    /// 合成済みクリップを一時ストリームへ 1 回試聴送出します。
    Preview,
    /// 指定ファイルパスへ書き出します（`.mid` 時は SMF 出力）。
    Save {
        path: String,
        codec: CodecCliOptions,
    },
    /// 各ボイスをディレクトリ配下に `voice_01.<ext>` 形式で個別書き出します。
    Split { dir: String, ext: String },
    /// 有効な原文ニーモニック行（LF 改行）をスクリプトファイルへ保存します。
    Script(String),
    /// プロジェクトを維持したままエディットモードへ戻ります。
    Edit,
    /// 通常プロンプト（`audio> `）へ復帰します。
    Done,
}

/// メニュー操作実行後の状態遷移指示です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MenuOutcome {
    /// メニューモードを維持します。
    StayMenu,
    /// エディットモードへ復帰します。
    BackToEdit,
    /// 通常シェルモードへ復帰します。
    ExitToShell,
}

fn parse_codec_flags(tokens: &[String]) -> CliResult<CodecCliOptions> {
    let mut codec = CodecCliOptions::default();
    let mut idx = 0usize;
    while let Some(tok) = tokens.get(idx) {
        match tok.as_str() {
            "--enc" => {
                let next = idx.saturating_add(1);
                let Some(val) = tokens.get(next) else {
                    return Err(CliError::new(
                        CliErrorKind::CommandSyntax,
                        "--enc には符号化形式名が必要です",
                    ));
                };
                codec.enc = Some(val.clone());
                idx = next.saturating_add(1);
            }
            "--bitrate" => {
                let next = idx.saturating_add(1);
                let Some(val) = tokens.get(next) else {
                    return Err(CliError::new(
                        CliErrorKind::CommandSyntax,
                        "--bitrate には kbps 数値が必要です",
                    ));
                };
                let kbps = val.parse::<u32>().map_err(|_| {
                    CliError::new(
                        CliErrorKind::CommandSyntax,
                        format!("--bitrate の値が不正です: {val}"),
                    )
                })?;
                codec.bitrate_kbps = Some(kbps);
                idx = next.saturating_add(1);
            }
            "--quality" => {
                let next = idx.saturating_add(1);
                let Some(val) = tokens.get(next) else {
                    return Err(CliError::new(
                        CliErrorKind::CommandSyntax,
                        "--quality には数値が必要です",
                    ));
                };
                let q = val.parse::<f32>().map_err(|_| {
                    CliError::new(
                        CliErrorKind::CommandSyntax,
                        format!("--quality の値が不正です: {val}"),
                    )
                })?;
                if !q.is_finite() {
                    return Err(CliError::new(
                        CliErrorKind::CommandSyntax,
                        "--quality に非有限値は指定できません",
                    ));
                }
                codec.quality = Some(q);
                idx = next.saturating_add(1);
            }
            "--wvc" => {
                codec.wvc = true;
                idx = idx.saturating_add(1);
            }
            other => {
                return Err(CliError::new(
                    CliErrorKind::CommandSyntax,
                    format!("save の未知オプションです: {other}"),
                ));
            }
        }
    }
    Ok(codec)
}

/// メニュー入力 1 行を `SynthMenuAction` へ解析します。
pub fn parse_synth_menu_line(line: &str) -> CliResult<SynthMenuAction> {
    let tokens = tokenize_line(line)?;
    let Some(head) = tokens.first() else {
        return Err(CliError::new(
            CliErrorKind::CommandSyntax,
            "メニューコマンドが空です",
        ));
    };
    let lower = head.to_ascii_lowercase();
    match lower.as_str() {
        "slot" => {
            if tokens.len() != 2 {
                return Err(CliError::new(
                    CliErrorKind::CommandSyntax,
                    "slot <1..8> の形式で指定してください",
                ));
            }
            let num_str = tokens.get(1).map(String::as_str).unwrap_or("");
            let slot = num_str.parse::<usize>().map_err(|_| {
                CliError::new(
                    CliErrorKind::CommandSyntax,
                    format!("スロット番号が不正です: {num_str}"),
                )
            })?;
            if !(1..=8).contains(&slot) {
                return Err(CliError::new(
                    CliErrorKind::CommandSyntax,
                    "スロット番号は 1〜8 の範囲で指定してください",
                ));
            }
            Ok(SynthMenuAction::Slot(slot))
        }
        "track" => {
            let mut loop_enabled = false;
            for tok in tokens.get(1..).unwrap_or(&[]) {
                if tok == "--loop" {
                    loop_enabled = true;
                } else {
                    return Err(CliError::new(
                        CliErrorKind::CommandSyntax,
                        format!("track の未知オプションです: {tok}"),
                    ));
                }
            }
            Ok(SynthMenuAction::Track { loop_enabled })
        }
        "preview" => {
            if tokens.len() != 1 {
                return Err(CliError::new(
                    CliErrorKind::CommandSyntax,
                    "preview に引数は指定できません",
                ));
            }
            Ok(SynthMenuAction::Preview)
        }
        "save" => {
            let Some(path) = tokens.get(1) else {
                return Err(CliError::new(
                    CliErrorKind::CommandSyntax,
                    "save <path> [options] の形式で指定してください",
                ));
            };
            let codec = parse_codec_flags(tokens.get(2..).unwrap_or(&[]))?;
            Ok(SynthMenuAction::Save {
                path: path.clone(),
                codec,
            })
        }
        "split" => {
            if tokens.len() != 3 {
                return Err(CliError::new(
                    CliErrorKind::CommandSyntax,
                    "split <dir> <ext> の形式で指定してください",
                ));
            }
            let dir = tokens.get(1).cloned().unwrap_or_default();
            let raw_ext = tokens.get(2).map(String::as_str).unwrap_or("");
            let ext = raw_ext.trim_start_matches('.').to_ascii_lowercase();
            if dir.is_empty() || ext.is_empty() {
                return Err(CliError::new(
                    CliErrorKind::CommandSyntax,
                    "split のディレクトリ名と拡張子は空にできません",
                ));
            }
            Ok(SynthMenuAction::Split { dir, ext })
        }
        "script" => {
            if tokens.len() != 2 {
                return Err(CliError::new(
                    CliErrorKind::CommandSyntax,
                    "script <path> の形式で指定してください",
                ));
            }
            let path = tokens.get(1).cloned().unwrap_or_default();
            if path.is_empty() {
                return Err(CliError::new(
                    CliErrorKind::CommandSyntax,
                    "script の保存先パスが空です",
                ));
            }
            Ok(SynthMenuAction::Script(path))
        }
        "edit" => {
            if tokens.len() != 1 {
                return Err(CliError::new(
                    CliErrorKind::CommandSyntax,
                    "edit に引数は指定できません",
                ));
            }
            Ok(SynthMenuAction::Edit)
        }
        "done" | "0" => {
            if tokens.len() != 1 {
                return Err(CliError::new(
                    CliErrorKind::CommandSyntax,
                    "done に引数は指定できません",
                ));
            }
            Ok(SynthMenuAction::Done)
        }
        other => Err(CliError::new(
            CliErrorKind::CommandSyntax,
            format!("未知のメニューコマンドです: {other}"),
        )),
    }
}

fn is_mid_extension(path_str: &str) -> bool {
    let base = match path_str.rfind(|c| c == '/' || c == '\\') {
        Some(pos) => path_str.get(pos.saturating_add(1)..).unwrap_or(""),
        None => path_str,
    };
    base.rfind('.')
        .and_then(|dot| base.get(dot.saturating_add(1)..))
        .is_some_and(|ext| ext.eq_ignore_ascii_case("mid") || ext.eq_ignore_ascii_case("midi"))
}

fn preview_clip(clip: &RenderedClip, headless: bool) -> CliResult<()> {
    let target = if headless {
        OutputTarget::Memory
    } else {
        OutputTarget::Hardware
    };
    let mut opts = AudioOutputOptions::new()
        .with_sample_rate(clip.sample_rate)
        .with_channels(clip.channels)
        .with_buffer_frames(4_096)
        .with_target(target);
    if headless {
        opts = opts.with_simulated_device_format(clip.sample_rate, clip.channels);
    }
    let mut stream = AudioOutputStream::create(&opts)?;
    let ch = (clip.channels as usize).max(1);
    let chunk_frames = 1_024usize;
    let chunk_samples = chunk_frames.saturating_mul(ch);
    let mut offset = 0usize;
    while offset < clip.samples.len() {
        let end = offset.saturating_add(chunk_samples).min(clip.samples.len());
        let Some(slice) = clip.samples.get(offset..end) else {
            break;
        };
        let written = stream.write_frames_f32(slice)?;
        if headless {
            let _ = stream.pump_device_frames(written)?;
        }
        if written == 0 {
            if stream.active_target() == OutputTarget::Hardware {
                sleep_ms(2);
                continue;
            }
            break;
        }
        offset = offset.saturating_add(written.saturating_mul(ch));
    }
    if stream.active_target() == OutputTarget::Hardware {
        let clip_ms =
            ((clip.frames as u64).saturating_mul(1_000)) / u64::from(clip.sample_rate.max(1));
        let max_wait_ms = clip_ms.saturating_add(2_000) as i64;
        let sw = Stopwatch::start_new();
        while stream.buffered_frames() > 0 && sw.elapsed_millis() < max_wait_ms {
            sleep_ms(5);
        }
    }
    stream.close();
    Ok(())
}

/// 実行されたメニュー操作を状態に反映し、表示メッセージ列と遷移先を返します。
pub fn execute_synth_menu_action(
    action: SynthMenuAction,
    project: &SynthProject,
    rendered: &RenderedClip,
    slots: &mut [Option<RenderedClip>; 8],
    pending_synth_track: &mut Option<(RenderedClip, bool)>,
    headless: bool,
    quota: &AudioQuota,
) -> CliResult<(MenuOutcome, Vec<String>)> {
    let mut msgs = Vec::new();
    match action {
        SynthMenuAction::Slot(slot_no) => {
            let idx = slot_no.saturating_sub(1);
            let Some(dst) = slots.get_mut(idx) else {
                return Err(CliError::new(
                    CliErrorKind::InvalidArgs,
                    "スロット番号が範囲外です",
                ));
            };
            *dst = Some(rendered.clone());
            msgs.push(format!(
                "スロット {slot_no} に合成波形を登録しました ({} frames)。",
                rendered.frames
            ));
            Ok((MenuOutcome::StayMenu, msgs))
        }
        SynthMenuAction::Track { loop_enabled } => {
            *pending_synth_track = Some((rendered.clone(), loop_enabled));
            msgs.push(format!(
                "SYNTH 持続トラック予約へ格納しました (loop={} / {} frames)。",
                if loop_enabled { "on" } else { "off" },
                rendered.frames
            ));
            Ok((MenuOutcome::StayMenu, msgs))
        }
        SynthMenuAction::Preview => {
            preview_clip(rendered, headless)?;
            msgs.push(format!(
                "試聴出力を完了しました ({} Hz / {} ch / {} frames)。",
                rendered.sample_rate, rendered.channels, rendered.frames
            ));
            Ok((MenuOutcome::StayMenu, msgs))
        }
        SynthMenuAction::Save { path, codec } => {
            if is_mid_extension(&path) {
                let smf = build_smf_from_project(project, quota)?;
                write_smf_file_with_quota(Path::new(&path), &smf, quota)?;
                msgs.push(format!(
                    "SMF を保存しました: {path} ({} tracks)",
                    smf.tracks.len()
                ));
            } else {
                let summary = write_pcm_to_path(
                    Path::new(&path),
                    &rendered.samples,
                    rendered.sample_rate,
                    rendered.channels,
                    &codec,
                    quota,
                )?;
                msgs.push(format!(
                    "波形ファイルを保存しました: {} ({} / {} frames)",
                    summary.path,
                    summary.container.as_str(),
                    summary.frames
                ));
                if let Some(wvc) = summary.correction_path {
                    msgs.push(format!("補正ファイルを保存しました: {wvc}"));
                }
            }
            Ok((MenuOutcome::StayMenu, msgs))
        }
        SynthMenuAction::Split { dir, ext } => {
            let clips = render_project_split(project, quota)?;
            let dir_path = Path::new(&dir);
            Directory::create_all(dir_path)?;
            let codec = CodecCliOptions::default();
            for (idx, clip) in clips.iter().enumerate() {
                let file_name = format!("voice_{:02}.{ext}", idx.saturating_add(1));
                let full_path = dir_path.join(&file_name);
                let _ = write_pcm_to_path(
                    full_path.as_path(),
                    &clip.samples,
                    clip.sample_rate,
                    clip.channels,
                    &codec,
                    quota,
                )?;
                msgs.push(format!("分割書き出し: {}", full_path.as_str()));
            }
            Ok((MenuOutcome::StayMenu, msgs))
        }
        SynthMenuAction::Script(path) => {
            let content = project.script_text();
            File::write_all_text(Path::new(&path), &content)?;
            msgs.push(format!(
                "ニーモニックスクリプトを保存しました: {path} ({} 行)",
                project.entries.len()
            ));
            Ok((MenuOutcome::StayMenu, msgs))
        }
        SynthMenuAction::Edit => {
            msgs.push(String::from("エディットモードへ戻ります。"));
            Ok((MenuOutcome::BackToEdit, msgs))
        }
        SynthMenuAction::Done => {
            msgs.push(String::from("通常プロンプトへ戻ります。"));
            Ok((MenuOutcome::ExitToShell, msgs))
        }
    }
}

/// `slot <1..8>` / `track [--loop]` の更新結果をリアルタイムエンジンへ即時反映します。
pub fn sync_synth_menu_to_engine(
    action: &SynthMenuAction,
    rendered: &RenderedClip,
    engine: &mut PatchbayEngine,
) -> CliResult<()> {
    match action {
        SynthMenuAction::Slot(slot_no) => {
            engine.register_slot(slot_no.saturating_sub(1), rendered.clone())
        }
        SynthMenuAction::Track { loop_enabled } => {
            engine.set_synth_track(rendered.clone(), *loop_enabled);
            Ok(())
        }
        _ => Ok(()),
    }
}
