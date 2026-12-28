#![no_std]
#![no_main]
#![forbid(unsafe_code)]
#![windows_subsystem = "console"]

extern crate alloc;

use alloc::format;
use dotrs::System::Console;
use dotrs::System::Diagnostics::ShutdownSignal;
use dotrs_audio_cli_core::shell::{
    CliSession, ConsoleOutput, LaunchMode, format_help_overview, parse_launch_args_from_env,
};
use dotrs_audio_cli_core::{CLI_NAME, CLI_VERSION};

fn print_usage() {
    Console::write_line(&format!("{CLI_NAME} v{CLI_VERSION}"));
    Console::write_line("使い方: dotrs-audio-cli [--headless] [--script <path> | -c <cmds>]");
    Console::write_line("  --headless       in none / out memory で初期化して起動します");
    Console::write_line("  --script <path>  スクリプトファイルを順次実行して終了します");
    Console::write_line("  -c <cmds>        セミコロン区切りのコマンド列を実行して終了します");
    Console::write_line("  -h, --help       このヘルプを表示します");
    Console::write_line("  -V, --version    バージョンを表示します");
    for line in format_help_overview() {
        Console::write_line(&line);
    }
}

fn cli_main() -> i32 {
    if let Err(err) = ShutdownSignal::install() {
        Console::write_error_line(&format!("終了シグナルハンドラの登録に失敗しました: {err}"));
        return 1;
    }

    let args = match parse_launch_args_from_env() {
        Ok(parsed) => parsed,
        Err(err) => {
            Console::write_error_line(&format!("引数エラー: {err}"));
            return 2;
        }
    };

    match args.mode {
        LaunchMode::Version => {
            Console::write_line(&format!("{CLI_NAME} v{CLI_VERSION}"));
            0
        }
        LaunchMode::Help => {
            print_usage();
            0
        }
        LaunchMode::Script(path) => {
            let mut session = CliSession::new(args.headless);
            let mut out = ConsoleOutput;
            session.run_script_file(&path, &mut out)
        }
        LaunchMode::OneLiner(cmds) => {
            let mut session = CliSession::new(args.headless);
            let mut out = ConsoleOutput;
            session.run_one_liner(&cmds, &mut out)
        }
        LaunchMode::Interactive => {
            Console::write_line(&format!(
                "{CLI_NAME} v{CLI_VERSION}（help で一覧、quit で終了）"
            ));
            let mut session = CliSession::new(args.headless);
            session.run_interactive()
        }
    }
}

dotrs::entry!(cli_main);
