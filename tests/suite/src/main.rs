#![no_std]
#![no_main]
#![forbid(unsafe_code)]
#![windows_subsystem = "console"]

extern crate alloc;

mod test_convert_bench;
mod test_engine_bgm;
mod test_engine_mix;
mod test_foundation;
mod test_live_record_e2e;
mod test_shell_info;
mod test_synth_edit;

use alloc::format;
use alloc::string::String;
use dotrs::System::Console;

type TestFn = fn() -> Result<(), String>;

const TEST_CASES: &[(&str, TestFn)] = &[
    (
        "CliError 日本語表示および各種エラー From 変換",
        test_foundation::test_cli_error_display_and_conversions,
    ),
    (
        "dotrs-audio OutputTarget::Memory 出力・キャプチャ疎通",
        test_foundation::test_audio_memory_output_smoke,
    ),
    (
        "CLI 名前・バージョンメタデータ確認",
        test_foundation::test_version_metadata,
    ),
    (
        "起動引数解析およびクォート／セミコロンレキサ",
        test_shell_info::test_launch_args_and_lexer,
    ),
    (
        "全 27 セッションコマンド AST パースおよび異常値拒否",
        test_shell_info::test_command_parser_all_27_commands,
    ),
    (
        "ヘッドレスセッション help / devices / backend / status / quit",
        test_shell_info::test_session_headless_devices_and_help,
    ),
    (
        "全 11 系統コンテナ info 解析・ループタグ・ギャップレス・.wvc 検出",
        test_shell_info::test_info_all_11_families,
    ),
    (
        "info 不正マジック・空ファイル・不存在パス非パニック拒否",
        test_shell_info::test_info_invalid_and_missing_file,
    ),
    (
        "ニーモニック厳密コロン空白規則・制御命令・先行ボイス検証",
        test_synth_edit::test_mnemonic_strict_colon_whitespace,
    ),
    (
        "ニーモニック UNDO: / CLR: および先頭からの決定論再構築",
        test_synth_edit::test_mnemonic_undo_clr_and_rebuild,
    ),
    (
        "ニーモニック全ボイス種別合成・0 ULP XxHash64 決定論検証",
        test_synth_edit::test_mnemonic_multivoice_digest_determinism,
    ),
    (
        "END: メニュー save(wav/flac/ogg/opus/wv/mid) / split / script 往復",
        test_synth_edit::test_synth_menu_save_split_script_and_smf,
    ),
    (
        "全エンコーダ相互変換および未知 --enc 拒否",
        test_convert_bench::test_convert_roundtrip_all_encoders,
    ),
    (
        "44.1kHz/2ch -> 48kHz/1ch リサンプル・ch変換・Opus 自動48kHz",
        test_convert_bench::test_convert_resample_and_channel_map,
    ),
    (
        "WavPack hybrid+.wvc 生成・単体復号・自動検出可逆復元",
        test_convert_bench::test_convert_wavpack_hybrid_wvc_lossless,
    ),
    (
        "MP3 2フレーム変換および SMF gm/nes 2モード波形差異",
        test_convert_bench::test_convert_mp3_and_smf_profiles,
    ),
    (
        "全 15 ターゲット一斉ベンチマーク決定論ハッシュ検証",
        test_convert_bench::test_bench_all_15_targets,
    ),
    (
        "ヘッドレス自己診断 doctor 全項目 PASS",
        test_convert_bench::test_doctor_headless_all_pass,
    ),
    (
        "out memory WAV 再生・vol/pan 定位・pause/resume/stop",
        test_engine_bgm::test_engine_output_memory_wav_and_vol_pan,
    ),
    (
        "Vorbis ループタグ再生・seek frame:N・シームレス折り返し",
        test_engine_bgm::test_engine_bgm_seek_and_seamless_loop,
    ),
    (
        "WavPack .wv+.wvc 自動ペアおよび SMF gm/nes 2 モード再生",
        test_engine_bgm::test_engine_bgm_wavpack_wvc_and_smf_profiles,
    ),
    (
        "OS 条件分岐ゼロ 2 層 backend オプション反映検証",
        test_engine_bgm::test_engine_backend_two_layer_options,
    ),
    (
        "既定バッファ 4096 および 24 小節 4ch 合成スクリプト検証",
        test_engine_bgm::test_default_hardware_buffer_and_multibar_4ch_script,
    ),
    (
        "模擬マイク mic off/on ライブ切替・64f 脱クリック混入検証",
        test_engine_mix::test_engine_mic_live_toggle_mix,
    ),
    (
        "synth slot fire + SE 16 ボイス重ね撃ち 3 バス同時加算検証",
        test_engine_mix::test_engine_synth_slot_fire_and_sfx_polyphony,
    ),
    (
        "SYNTH 持続トラック track --loop 連続出力検証",
        test_engine_mix::test_engine_synth_track_loop,
    ),
    (
        "OS 条件分岐ゼロ 2 層 capture オプション構築検証",
        test_engine_mix::test_engine_capture_two_layer_options,
    ),
    (
        "E2E: out both 3 バス同時出力 (FLAC/Opus/WavPack+.wvc)",
        test_live_record_e2e::test_e2e_out_both_three_bus_flac_opus_wavpack_wvc,
    ),
    (
        "E2E: out file スピーカー非起動 WAV 録音合成",
        test_live_record_e2e::test_e2e_out_file_headless_no_speaker,
    ),
    (
        "E2E: rec start/stop 途中録音・m4a 確定・再生継続",
        test_live_record_e2e::test_e2e_live_rec_start_stop_keeps_playback,
    ),
    (
        "E2E: 4 バス Peak/RMS dBFS メータ・リミッタ・クリップ保護",
        test_live_record_e2e::test_e2e_meter_dbfs_and_clip_counter,
    ),
    (
        "E2E: フルスクリプト完走 (synth/rec/meter/convert/info/doctor/quit)",
        test_live_record_e2e::test_e2e_full_script_workflow,
    ),
];

fn run_case(name: &str, func: TestFn, passed: &mut usize, failed: &mut usize) {
    match func() {
        Ok(()) => {
            *passed = passed.saturating_add(1);
            Console::write_line(&format!("PASS: {name}"));
        }
        Err(reason) => {
            *failed = failed.saturating_add(1);
            Console::write_line(&format!("FAIL: {name}: {reason}"));
        }
    }
}

fn suite_main() -> i32 {
    let mut passed = 0usize;
    let mut failed = 0usize;

    for &(name, func) in TEST_CASES {
        run_case(name, func, &mut passed, &mut failed);
    }

    Console::write_line(&format!("テスト集計: {passed} 件 PASS / {failed} 件 FAIL"));
    if failed == 0 { 0 } else { 1 }
}

dotrs::entry!(suite_main);
