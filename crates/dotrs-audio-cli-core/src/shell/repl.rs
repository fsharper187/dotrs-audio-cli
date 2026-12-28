use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use dotrs::System::Console;
use dotrs::System::IO::{File, Path};
use dotrs_audio::{
    AudioQuota, DeviceFallbackPolicy, DriveMode, LinuxBackendPolicy, OutputTarget, ShareMode,
};

use crate::engine::{BackendSettings, PatchbayEngine};
use crate::error::{CliError, CliErrorKind, CliResult};
use crate::shell::command::{InputRouteSpec, OutputRouteSpec, SessionCommand, SynthCommand};
use crate::shell::command_parser::parse_command_tokens;
use crate::shell::format::{
    format_bench_report, format_command_help, format_convert_report, format_device_report,
    format_doctor_report, format_file_info_report, format_help_overview,
};
use crate::shell::format_engine::format_session_status_with_engine;
use crate::shell::lexer::{is_comment_or_blank, split_semicolon_commands, tokenize_line};
use crate::shell::repl_synth::ShellMode;
use crate::synth_edit::ast::{RenderedClip, SynthProject};
use crate::tools::bench::run_bench;
use crate::tools::convert::convert_audio_file;
use crate::tools::devices::enumerate_all_devices;
use crate::tools::doctor::run_doctor_report;
use crate::tools::info::inspect_audio_file;

/// セッション出力先トレイトです（実機コンソール／テストバッファ差し替え用）。
pub trait SessionOutput {
    /// 通常出力として 1 行書き出します。
    fn write_line(&mut self, line: &str);
    /// エラー出力として 1 行書き出します。
    fn write_error(&mut self, line: &str);
}

/// 実機標準出力／標準エラー出力向けの出力アダプタです。
pub struct ConsoleOutput;

impl SessionOutput for ConsoleOutput {
    fn write_line(&mut self, line: &str) {
        Console::write_line(line);
    }

    fn write_error(&mut self, line: &str) {
        Console::write_error_line(line);
    }
}

/// テスト検証用のインメモリ出力バッファです。
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct BufferOutput {
    /// 通常出力行の記録です。
    pub lines: Vec<String>,
    /// エラー出力行の記録です。
    pub errors: Vec<String>,
}

impl BufferOutput {
    /// 空の出力バッファを作成します。
    pub const fn new() -> Self {
        Self {
            lines: Vec::new(),
            errors: Vec::new(),
        }
    }
}

impl SessionOutput for BufferOutput {
    fn write_line(&mut self, line: &str) {
        self.lines.push(String::from(line));
    }

    fn write_error(&mut self, line: &str) {
        self.errors.push(String::from(line));
    }
}

/// セッションが保持する設定状態です。
#[derive(Clone, Debug, PartialEq)]
pub struct SessionSettings {
    pub headless: bool,
    pub input: InputRouteSpec,
    pub output: OutputRouteSpec,
    pub sample_rate: u32,
    pub channels: u16,
    pub buffer_frames: usize,
    pub drive_mode: DriveMode,
    pub win_share_mode: ShareMode,
    pub linux_policy: LinuxBackendPolicy,
    pub fallback_policy: DeviceFallbackPolicy,
    pub master_vol: f32,
    pub bgm_vol: f32,
    pub mic_vol: f32,
    pub synth_vol: f32,
    pub bgm_pan: f32,
    pub mic_pan: f32,
    pub synth_pan: f32,
    pub mic_enabled: bool,
    pub tempo: f32,
}

impl SessionSettings {
    /// ヘッドレス指定に応じた既定設定を構築します。
    pub const fn new(headless: bool) -> Self {
        let output = if headless {
            OutputRouteSpec::Memory
        } else {
            OutputRouteSpec::Speaker(None)
        };
        Self {
            headless,
            input: InputRouteSpec::None,
            output,
            sample_rate: 48_000,
            channels: 2,
            buffer_frames: 1_024,
            drive_mode: DriveMode::EventAsync,
            win_share_mode: ShareMode::Shared,
            linux_policy: LinuxBackendPolicy::PulseThenAlsa,
            fallback_policy: DeviceFallbackPolicy::ReturnError,
            master_vol: 1.0,
            bgm_vol: 1.0,
            mic_vol: 1.0,
            synth_vol: 1.0,
            bgm_pan: 0.0,
            mic_pan: 0.0,
            synth_pan: 0.0,
            mic_enabled: false,
            tempo: 1.0,
        }
    }
}

/// 対話・スクリプト・ワンライナー共通の CLI セッション本体です。
pub struct CliSession {
    pub(crate) settings: SessionSettings,
    pub(crate) quota: AudioQuota,
    should_quit: bool,
    pub(crate) mode: ShellMode,
    pub(crate) synth_project: SynthProject,
    pub(crate) synth_rendered: Option<RenderedClip>,
    pub(crate) synth_line_no: u32,
    pub(crate) slots: [Option<RenderedClip>; 8],
    pub(crate) pending_synth_track: Option<(RenderedClip, bool)>,
    pub(crate) engine: PatchbayEngine,
}

impl CliSession {
    /// 指定のヘッドレス設定で新しいセッションを構築します。
    pub fn new(headless: bool) -> Self {
        let settings = SessionSettings::new(headless);
        let quota = AudioQuota::new();
        let mut engine = PatchbayEngine::new(quota);
        engine.set_backend_settings(BackendSettings {
            drive_mode: settings.drive_mode,
            win_share_mode: settings.win_share_mode,
            win_exclusive_fallback: true,
            linux_policy: settings.linux_policy,
            buffer_frames: settings.buffer_frames,
            fallback_policy: settings.fallback_policy,
        });
        let init_target = if headless {
            OutputTarget::Memory
        } else {
            OutputTarget::Hardware
        };
        let _ = engine.set_output_route(init_target, None);
        Self {
            settings,
            quota,
            should_quit: false,
            mode: ShellMode::Normal,
            synth_project: SynthProject::new(),
            synth_rendered: None,
            synth_line_no: 0,
            slots: [None, None, None, None, None, None, None, None],
            pending_synth_track: None,
            engine,
        }
    }

    /// 現在の設定参照を返します。
    pub const fn settings(&self) -> &SessionSettings {
        &self.settings
    }

    /// 終了要求（`quit` / `exit`）が発行済みかを返します。
    pub const fn should_quit(&self) -> bool {
        self.should_quit
    }

    /// 単一の `SessionCommand` を実行します。
    pub fn execute_command(
        &mut self,
        cmd: SessionCommand,
        out: &mut dyn SessionOutput,
    ) -> CliResult<()> {
        match cmd {
            SessionCommand::Help(topic) => {
                let lines = match topic {
                    Some(name) => format_command_help(&name),
                    None => format_help_overview(),
                };
                for line in lines {
                    out.write_line(&line);
                }
                Ok(())
            }
            SessionCommand::Devices => {
                let report =
                    enumerate_all_devices(self.settings.headless, self.settings.linux_policy)?;
                for line in format_device_report(&report) {
                    out.write_line(&line);
                }
                Ok(())
            }
            SessionCommand::Info(path_str) => {
                let report = inspect_audio_file(Path::new(&path_str), &self.quota)?;
                for line in format_file_info_report(&report) {
                    out.write_line(&line);
                }
                Ok(())
            }
            SessionCommand::Convert {
                input,
                output,
                rate,
                channels,
                codec,
            } => {
                let report = convert_audio_file(
                    Path::new(&input),
                    Path::new(&output),
                    rate,
                    channels,
                    &codec,
                    &self.quota,
                )?;
                for line in format_convert_report(&report) {
                    out.write_line(&line);
                }
                Ok(())
            }
            SessionCommand::Bench(opt_path) => {
                let report = match opt_path.as_deref() {
                    Some(p) => run_bench(Some(Path::new(p)), &self.quota)?,
                    None => run_bench(None, &self.quota)?,
                };
                for line in format_bench_report(&report) {
                    out.write_line(&line);
                }
                Ok(())
            }
            SessionCommand::Doctor => {
                let report = run_doctor_report(&self.quota);
                for line in format_doctor_report(&report) {
                    out.write_line(&line);
                }
                if report.failed_count > 0 {
                    Err(CliError::new(
                        CliErrorKind::Internal,
                        format!(
                            "自己診断で {} 件の FAIL が検出されました",
                            report.failed_count
                        ),
                    ))
                } else {
                    Ok(())
                }
            }
            SessionCommand::Synth(SynthCommand::Enter) => {
                self.enter_synth_mode(out);
                Ok(())
            }
            SessionCommand::Synth(SynthCommand::LoadScript(path_str)) => {
                self.load_synth_script_file(&path_str, out)
            }
            SessionCommand::In(route) => self.handle_in_route(route, out),
            SessionCommand::Out(route) => self.handle_out_route(route, out),
            SessionCommand::Backend(mutation) => {
                self.handle_backend_mutation(mutation, out);
                Ok(())
            }
            SessionCommand::Format {
                sample_rate,
                channels,
            } => self.handle_format(sample_rate, channels, out),
            SessionCommand::Bgm(bgm_cmd) => self.handle_bgm_command(bgm_cmd, out),
            SessionCommand::Start => self.handle_start(out),
            SessionCommand::Stop => {
                self.handle_stop(out);
                Ok(())
            }
            SessionCommand::Pause => self.handle_pause(out),
            SessionCommand::Resume => self.handle_resume(out),
            SessionCommand::Vol { target, value } => {
                self.handle_vol(target, value, out);
                Ok(())
            }
            SessionCommand::Pan { target, value } => {
                self.handle_pan(target, value, out);
                Ok(())
            }
            SessionCommand::Seek(target) => self.handle_seek(target, out),
            SessionCommand::Mic(enabled) => {
                self.handle_mic(enabled, out);
                Ok(())
            }
            SessionCommand::Fire {
                target,
                vol,
                pan,
                pitch,
            } => self.handle_fire(target, vol, pan, pitch, out),
            SessionCommand::Tempo(mult) => {
                self.handle_tempo(mult, out);
                Ok(())
            }
            SessionCommand::Wait(target) => self.handle_wait(target, out),
            SessionCommand::Status => {
                for line in format_session_status_with_engine(&self.settings, &self.engine) {
                    out.write_line(&line);
                }
                Ok(())
            }
            SessionCommand::Quit => {
                self.engine.stop();
                self.should_quit = true;
                out.write_line("終了します。");
                Ok(())
            }
            SessionCommand::Rec(rec_cmd) => self.handle_rec_command(rec_cmd, out),
            SessionCommand::Meter(count) => self.handle_meter(count, out),
        }
    }

    /// 1 行（通常時は `;` 区切りの複数コマンドを含む場合あり）を実行し、エラー件数を返します。
    pub fn execute_line(&mut self, line: &str, out: &mut dyn SessionOutput) -> usize {
        match self.mode {
            ShellMode::SynthEdit => return self.execute_synth_edit_line(line, out),
            ShellMode::SynthMenu => return self.execute_synth_menu_line(line, out),
            ShellMode::Normal => {}
        }

        if is_comment_or_blank(line) {
            return 0;
        }
        let commands = match split_semicolon_commands(line) {
            Ok(list) => list,
            Err(err) => {
                out.write_error(&format!("エラー: {err}"));
                return 1;
            }
        };

        let mut error_count = 0usize;
        for cmd_text in commands {
            if is_comment_or_blank(&cmd_text) {
                continue;
            }
            let tokens = match tokenize_line(&cmd_text) {
                Ok(t) => t,
                Err(err) => {
                    out.write_error(&format!("エラー: {err}"));
                    error_count = error_count.saturating_add(1);
                    continue;
                }
            };
            if tokens.is_empty() {
                continue;
            }
            let parsed = match parse_command_tokens(&tokens) {
                Ok(c) => c,
                Err(err) => {
                    out.write_error(&format!("エラー: {err}"));
                    error_count = error_count.saturating_add(1);
                    continue;
                }
            };
            if let Err(err) = self.execute_command(parsed, out) {
                out.write_error(&format!("エラー: {err}"));
                error_count = error_count.saturating_add(1);
            }
            if self.should_quit || self.mode != ShellMode::Normal {
                break;
            }
        }
        error_count
    }

    /// `-c` ワンライナー文字列を実行し、エラーがなければ終了コード `0` を返します。
    pub fn run_one_liner(&mut self, script: &str, out: &mut dyn SessionOutput) -> i32 {
        let errors = self.execute_line(script, out);
        if errors == 0 { 0 } else { 1 }
    }

    /// スクリプトテキスト（複数行）を順次実行し、エラーがなければ終了コード `0` を返します。
    pub fn run_script_text(&mut self, content: &str, out: &mut dyn SessionOutput) -> i32 {
        let mut errors = 0usize;
        for (idx, line) in content.lines().enumerate() {
            let line_no = (idx.saturating_add(1)) as u32;
            let count = self.execute_line(line, out);
            if count > 0 {
                out.write_error(&format!("（スクリプト行 {line_no} でエラー発生）"));
                errors = errors.saturating_add(count);
            }
            if self.should_quit {
                break;
            }
        }
        if errors == 0 { 0 } else { 1 }
    }

    /// スクリプトファイルを読み込んで実行します。
    pub fn run_script_file(&mut self, path: &str, out: &mut dyn SessionOutput) -> i32 {
        let content = match File::read_all_text(Path::new(path)) {
            Ok(text) => text,
            Err(err) => {
                out.write_error(&format!(
                    "スクリプトファイルを読み込めません: {path} ({err})"
                ));
                return 1;
            }
        };
        self.run_script_text(&content, out)
    }

    /// 標準入出力を使った対話 REPL ループを実行します（EOF または `quit` で終了）。
    pub fn run_interactive(&mut self) -> i32 {
        let mut out = ConsoleOutput;
        while !self.should_quit {
            Console::write(self.current_prompt());
            let _ = Console::flush();
            match Console::read_line() {
                Ok(Some(line)) => {
                    let _ = self.execute_line(&line, &mut out);
                }
                Ok(None) => {
                    self.engine.stop();
                    break;
                }
                Err(err) => {
                    self.engine.stop();
                    out.write_error(&format!("標準入力の読み取りに失敗しました: {err}"));
                    return 1;
                }
            }
        }
        self.engine.stop();
        0
    }
}
