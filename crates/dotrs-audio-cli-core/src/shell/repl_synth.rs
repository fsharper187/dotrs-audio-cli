use alloc::format;
use dotrs::System::IO::{File, Path};

use crate::error::{CliError, CliErrorKind, CliResult};
use crate::shell::repl::{CliSession, SessionOutput};
use crate::synth_edit::ast::{ControlCmd, ParsedLine};
use crate::synth_edit::menu::{
    MenuOutcome, execute_synth_menu_action, parse_synth_menu_line, sync_synth_menu_to_engine,
};
use crate::synth_edit::parser::parse_mnemonic_line;
use crate::synth_edit::render::render_project_mixed;

/// セッションの現在の対話入力モードです。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ShellMode {
    /// 通常の `audio> ` コマンドモードです。
    #[default]
    Normal,
    /// `synth` ニーモニック波形エディットモードです。
    SynthEdit,
    /// `END:` 後のアクションメニューモードです。
    SynthMenu,
}

fn write_synth_edit_help(out: &mut dyn SessionOutput) {
    out.write_line("ニーモニックエディタ命令（引数必須命令はコロン直後に空白必須）:");
    out.write_line("  CFG:  rate=48000 ch=2 master=0.85 dac=nonlinear|linear");
    out.write_line("  OSC:  <sine|saw|pulse|tri|white|pink> <freq|note> <dur> [duty=..] [amp=..]");
    out.write_line("  NES:  pulse|tri|noise|dpcm ...");
    out.write_line(
        "  SFX:  <blip|chime|sweep_up|sweep_down|laser|impact|noise_burst|alert> [seed=..]",
    );
    out.write_line("  MML:  <p1|p2|tri|noise|dpcm|s1..s8> <mml_body>");
    out.write_line("  ENV:  attack=<dur> decay=<dur> sustain=<0..1> release=<dur>");
    out.write_line("  FLT:  <lpf|hpf|bpf> <cutoff_hz> [q=..]");
    out.write_line("  LFO:  <vibrato|tremolo|bend> <rate_hz> <depth>");
    out.write_line("  MIX:  [at=<dur>|after] [vol=..] [pan=..] [pitch=..]");
    out.write_line("制御命令: LIST: / UNDO: / CLR: / HELP: / END: / QUIT:");
}

fn write_synth_menu_help(out: &mut dyn SessionOutput) {
    out.write_line("合成完了メニュー:");
    out.write_line("  slot <1..8> | track [--loop] | preview | save <path> [opts]");
    out.write_line("  split <dir> <ext> | script <path> | edit | done (0)");
}

impl CliSession {
    /// 現在の対話モードを返します。
    pub const fn mode(&self) -> ShellMode {
        self.mode
    }

    /// 指定スロット番号（`1..=8`）に登録された合成クリップ参照を返します。
    pub fn synth_slot(&self, slot_no: usize) -> Option<&crate::synth_edit::RenderedClip> {
        if !(1..=8).contains(&slot_no) {
            return None;
        }
        self.slots
            .get(slot_no.saturating_sub(1))
            .and_then(Option::as_ref)
    }

    /// `track` で予約された持続トラック（クリップ＋ループ有無）を返します。
    pub const fn pending_synth_track(&self) -> Option<&(crate::synth_edit::RenderedClip, bool)> {
        self.pending_synth_track.as_ref()
    }

    /// 現在のシンセ編集プロジェクト参照を返します。
    pub const fn synth_project(&self) -> &crate::synth_edit::SynthProject {
        &self.synth_project
    }

    /// 最新の合成済みクリップ参照を返します。
    pub const fn synth_rendered(&self) -> Option<&crate::synth_edit::RenderedClip> {
        self.synth_rendered.as_ref()
    }

    pub(crate) fn enter_synth_mode(&mut self, out: &mut dyn SessionOutput) {
        self.mode = ShellMode::SynthEdit;
        self.synth_line_no = self.synth_project.entries.len() as u32;
        out.write_line("ニーモニック波形エディタに入りました（HELP: で一覧 / END: で合成）。");
    }

    pub(crate) fn finish_synth_edit(&mut self, out: &mut dyn SessionOutput) -> CliResult<()> {
        let clip = render_project_mixed(&self.synth_project, &self.quota)?;
        out.write_line(&format!(
            "合成完了: {} Hz / {} ch / {} frames / {} voices (hash=0x{:016x})",
            clip.sample_rate,
            clip.channels,
            clip.frames,
            self.synth_project.voices.len(),
            clip.digest_xxhash64()
        ));
        self.synth_rendered = Some(clip);
        self.mode = ShellMode::SynthMenu;
        write_synth_menu_help(out);
        Ok(())
    }

    pub(crate) fn load_synth_script_file(
        &mut self,
        path_str: &str,
        out: &mut dyn SessionOutput,
    ) -> CliResult<()> {
        let content = File::read_all_text(Path::new(path_str))?;
        self.synth_project.clear();
        self.synth_rendered = None;
        self.synth_line_no = 0;

        let mut saw_end = false;
        for (idx, line) in content.lines().enumerate() {
            let line_no = (idx.saturating_add(1)) as u32;
            match parse_mnemonic_line(line, line_no)? {
                ParsedLine::Empty => {}
                ParsedLine::Stmt(stmt) => {
                    self.synth_project
                        .push_statement(line, stmt)
                        .map_err(|e| e.with_line(line_no))?;
                }
                ParsedLine::Control(ControlCmd::End) => {
                    saw_end = true;
                    break;
                }
                ParsedLine::Control(ControlCmd::Undo) => {
                    let _ = self.synth_project.undo_last()?;
                }
                ParsedLine::Control(ControlCmd::Clr) => {
                    self.synth_project.clear();
                }
                ParsedLine::Control(ControlCmd::List) => {
                    self.write_synth_listing(out);
                }
                ParsedLine::Control(ControlCmd::Help) => {
                    write_synth_edit_help(out);
                }
                ParsedLine::Control(ControlCmd::Quit) => {
                    self.mode = ShellMode::Normal;
                    return Ok(());
                }
            }
        }

        if saw_end {
            self.finish_synth_edit(out)?;
        } else {
            self.mode = ShellMode::SynthEdit;
            out.write_line(&format!(
                "スクリプトを読み込みました: {path_str} ({} 行)。END: で合成します。",
                self.synth_project.entries.len()
            ));
        }
        Ok(())
    }

    fn write_synth_listing(&self, out: &mut dyn SessionOutput) {
        if self.synth_project.entries.is_empty() {
            out.write_line("（定義済みニーモニック行はありません）");
            return;
        }
        for (idx, entry) in self.synth_project.entries.iter().enumerate() {
            out.write_line(&format!("{:02}: {}", idx.saturating_add(1), entry.raw_line));
        }
    }

    pub(crate) fn execute_synth_edit_line(
        &mut self,
        line: &str,
        out: &mut dyn SessionOutput,
    ) -> usize {
        let next_line_no = self.synth_line_no.saturating_add(1);
        let parsed = match parse_mnemonic_line(line, next_line_no) {
            Ok(p) => p,
            Err(err) => {
                out.write_error(&format!("エラー: {err}"));
                return 1;
            }
        };

        match parsed {
            ParsedLine::Empty => 0,
            ParsedLine::Stmt(stmt) => {
                if let Err(err) = self.synth_project.push_statement(line, stmt) {
                    out.write_error(&format!("エラー: {}", err.with_line(next_line_no)));
                    return 1;
                }
                self.synth_line_no = next_line_no;
                0
            }
            ParsedLine::Control(ctrl) => match ctrl {
                ControlCmd::End => match self.finish_synth_edit(out) {
                    Ok(()) => 0,
                    Err(err) => {
                        out.write_error(&format!("エラー: {err}"));
                        1
                    }
                },
                ControlCmd::List => {
                    self.write_synth_listing(out);
                    0
                }
                ControlCmd::Undo => match self.synth_project.undo_last() {
                    Ok(Some(removed)) => {
                        self.synth_line_no = self.synth_project.entries.len() as u32;
                        out.write_line(&format!("取り消しました: {removed}"));
                        0
                    }
                    Ok(None) => {
                        out.write_line("取り消す行はありません。");
                        0
                    }
                    Err(err) => {
                        out.write_error(&format!("エラー: {err}"));
                        1
                    }
                },
                ControlCmd::Clr => {
                    self.synth_project.clear();
                    self.synth_rendered = None;
                    self.synth_line_no = 0;
                    out.write_line("プロジェクトを消去しました。");
                    0
                }
                ControlCmd::Help => {
                    write_synth_edit_help(out);
                    0
                }
                ControlCmd::Quit => {
                    self.mode = ShellMode::Normal;
                    out.write_line("通常プロンプトへ戻ります。");
                    0
                }
            },
        }
    }

    pub(crate) fn execute_synth_menu_line(
        &mut self,
        line: &str,
        out: &mut dyn SessionOutput,
    ) -> usize {
        if line.trim().is_empty() {
            return 0;
        }
        let action = match parse_synth_menu_line(line) {
            Ok(a) => a,
            Err(err) => {
                out.write_error(&format!("エラー: {err}"));
                return 1;
            }
        };
        let Some(rendered) = self.synth_rendered.clone() else {
            let err = CliError::new(CliErrorKind::InvalidState, "合成済みクリップが存在しません");
            out.write_error(&format!("エラー: {err}"));
            self.mode = ShellMode::SynthEdit;
            return 1;
        };
        let sync_action = action.clone();
        match execute_synth_menu_action(
            action,
            &self.synth_project,
            &rendered,
            &mut self.slots,
            &mut self.pending_synth_track,
            self.settings.headless,
            &self.quota,
        ) {
            Ok((outcome, msgs)) => {
                if let Err(err) =
                    sync_synth_menu_to_engine(&sync_action, &rendered, &mut self.engine)
                {
                    out.write_error(&format!("エラー: {err}"));
                    return 1;
                }
                for m in msgs {
                    out.write_line(&m);
                }
                match outcome {
                    MenuOutcome::StayMenu => {}
                    MenuOutcome::BackToEdit => self.mode = ShellMode::SynthEdit,
                    MenuOutcome::ExitToShell => self.mode = ShellMode::Normal,
                }
                0
            }
            Err(err) => {
                out.write_error(&format!("エラー: {err}"));
                1
            }
        }
    }

    pub(crate) fn current_prompt(&self) -> &'static str {
        match self.mode {
            ShellMode::Normal => {
                if self.engine.is_running() {
                    "audio[RUN]> "
                } else {
                    "audio> "
                }
            }
            ShellMode::SynthEdit => "synth> ",
            ShellMode::SynthMenu => "synth:menu> ",
        }
    }
}
