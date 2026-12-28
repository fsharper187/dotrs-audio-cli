use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use dotrs_audio::AudioDeviceInfo;
use dotrs_audio::codec::{SmfFormat, SmfTimeDivision};

use crate::shell::format_engine::{
    engine_backend_name, engine_drive_mode_name, engine_fallback_name, engine_linux_policy_name,
    engine_share_mode_name,
};
use crate::shell::repl::SessionSettings;
use crate::tools::bench::BenchReport;
use crate::tools::convert::ConvertReport;
use crate::tools::devices::DeviceListReport;
use crate::tools::doctor::DoctorReport;
use crate::tools::info::{
    AudioFileReport, FormatDetails, encoding_name, mp3_channel_mode_name, mp3_vbr_kind_name,
    mpeg_version_name,
};

fn format_device_line(idx: usize, dev: &AudioDeviceInfo) -> String {
    let mark = if dev.is_default() { "*" } else { " " };
    let rate_str = match dev.preferred_sample_rate() {
        Some(r) => format!("{r}Hz"),
        None => String::from("-"),
    };
    let ch_str = match dev.preferred_channels() {
        Some(c) => format!("{c}ch"),
        None => String::from("-"),
    };
    let excl = if dev.supports_exclusive() {
        "排他可"
    } else {
        "共有"
    };
    format!(
        "  [{idx}]{mark} {} | {} | {} | {rate_str}/{ch_str} | {excl}",
        dev.id().as_str(),
        dev.name(),
        engine_backend_name(dev.backend())
    )
}

/// デバイス列挙結果を表示用行配列へ整形します。
pub fn format_device_report(report: &DeviceListReport) -> Vec<String> {
    let mut lines = Vec::new();
    let mode = if report.headless {
        "ヘッドレス（仮想メモリ）"
    } else {
        "ハードウェア"
    };
    lines.push(format!("=== 再生デバイス（{mode}）==="));
    if report.outputs.is_empty() {
        lines.push(String::from("  検出されたデバイスはありません"));
    } else {
        for (idx, dev) in report.outputs.iter().enumerate() {
            lines.push(format_device_line(idx, dev));
        }
    }

    lines.push(format!("=== 録音デバイス（{mode}）==="));
    if report.captures.is_empty() {
        lines.push(String::from("  検出されたデバイスはありません"));
    } else {
        for (idx, dev) in report.captures.iter().enumerate() {
            lines.push(format_device_line(idx, dev));
        }
    }
    lines
}

fn format_fourcc(fourcc: &[u8; 4]) -> String {
    let mut out = String::with_capacity(4);
    for &b in fourcc {
        if b.is_ascii_graphic() || b == b' ' {
            out.push(b as char);
        } else {
            out.push('.');
        }
    }
    out
}

/// オーディオファイル解析結果を表示用行配列へ整形します。
pub fn format_file_info_report(report: &AudioFileReport) -> Vec<String> {
    let mut lines = Vec::new();
    let info = &report.stream_info;
    lines.push(format!("ファイル: {}", report.path));
    lines.push(format!("  サイズ: {} bytes", report.file_size_bytes));
    lines.push(format!("  コンテナ: {}", report.container.as_str()));
    lines.push(format!("  符号化: {}", encoding_name(info.encoding)));
    lines.push(format!(
        "  形式: {} Hz / {} ch / {} bit (有効 {} bit / ブロック整列 {} bytes)",
        info.sample_rate,
        info.channels,
        info.bits_per_sample,
        info.valid_bits_per_sample,
        info.block_align
    ));
    if let Some(frames) = info.total_frames {
        lines.push(format!("  総フレーム: {frames}"));
    }
    if let Some(secs) = report.duration_seconds {
        lines.push(format!("  推定再生時間: {secs:.3} 秒"));
    }

    match &report.details {
        FormatDetails::Basic => {}
        FormatDetails::Flac(d) => {
            lines.push(format!(
                "  FLAC ブロック長: {}〜{} / 総サンプル: {}",
                d.min_block_size, d.max_block_size, d.total_samples
            ));
            if d.has_md5 {
                lines.push(format!("  FLAC MD5: {}", d.md5_hex));
            } else {
                lines.push(String::from("  FLAC MD5: 未設定"));
            }
            lines.push(format!("  シークポイント数: {}", d.seek_point_count));
            if let Some(v) = &d.vendor {
                lines.push(format!("  ベンダ: {v}"));
            }
            if !d.comments.is_empty() {
                lines.push(format!("  Vorbis コメント数: {}", d.comments.len()));
                for entry in &d.comments {
                    lines.push(format!("    - {entry}"));
                }
            }
            lines.push(format!(
                "  ループタグ: {}",
                if d.has_loop_tag { "あり" } else { "なし" }
            ));
        }
        FormatDetails::Vorbis(d) => {
            lines.push(format!("  Vorbis ベンダ: {}", d.vendor));
            lines.push(format!(
                "  公称ビットレート: {} bps / blocksize: {} / {}",
                d.nominal_bitrate_bps, d.blocksize_0, d.blocksize_1
            ));
            if let Some(li) = d.loop_info {
                lines.push(format!(
                    "  ループタグ: start={} end={:?} length={:?} resolved={:?}",
                    li.start_frame, li.end_frame, li.length_frames, d.resolved_loop
                ));
            } else {
                lines.push(String::from("  ループタグ: なし"));
            }
        }
        FormatDetails::Opus(d) => {
            lines.push(format!("  Opus ベンダ: {}", d.vendor));
            lines.push(format!(
                "  OpusHead: pre_skip={} input_rate={}Hz gain_q8={} family={}",
                d.pre_skip, d.input_sample_rate, d.output_gain_q8, d.mapping_family
            ));
            lines.push(format!(
                "  ギャップレス: pre_skip={} end_trim={} valid_frames={:?}",
                d.gapless.pre_skip, d.gapless.end_trim_frames, d.gapless.valid_pcm_frames
            ));
            if let Some(li) = d.loop_info {
                lines.push(format!(
                    "  ループタグ: start={} end={:?} length={:?} resolved={:?}",
                    li.start_frame, li.end_frame, li.length_frames, d.resolved_loop
                ));
            } else {
                lines.push(String::from("  ループタグ: なし"));
            }
        }
        FormatDetails::Mp3(d) => {
            lines.push(format!(
                "  MP3: {} Layer III / {} / {} kbps / {} Hz",
                mpeg_version_name(d.version),
                mp3_channel_mode_name(d.channel_mode),
                d.bitrate_kbps,
                d.sample_rate
            ));
            let g = d.gapless;
            lines.push(format!(
                "  VBR ヘッダ: {} / ギャップレスタグ: {}",
                mp3_vbr_kind_name(g.vbr_header),
                if g.has_gapless_tag {
                    "あり"
                } else {
                    "なし"
                }
            ));
            if g.has_gapless_tag {
                lines.push(format!(
                    "  遅延/パディング: delay={} padding={} lead_trim={} tail_trim={} valid={:?}",
                    g.encoder_delay,
                    g.encoder_padding,
                    g.lead_in_trim_frames,
                    g.tail_trim_frames,
                    g.valid_pcm_frames
                ));
            }
        }
        FormatDetails::M4a(tracks) => {
            lines.push(format!("  ISO BMFF トラック数: {}", tracks.len()));
            for t in tracks {
                lines.push(format!(
                    "    - track#{} codec={} {}Hz/{}ch/{}bit frames={} packets={} supported={}",
                    t.track_id,
                    format_fourcc(&t.codec_fourcc),
                    t.sample_rate,
                    t.channels,
                    t.bit_depth,
                    t.total_frames,
                    t.packet_count,
                    if t.is_supported { "yes" } else { "no" }
                ));
            }
        }
        FormatDetails::WavPack(d) => {
            lines.push(format!(
                "  WavPack: hybrid={} float={} wvc補正ファイル={}",
                if d.is_hybrid { "yes" } else { "no" },
                if d.is_float { "yes" } else { "no" },
                if d.has_correction_file {
                    "検出"
                } else {
                    "なし"
                }
            ));
        }
        FormatDetails::Smf(d) => {
            let fmt_str = match d.format {
                SmfFormat::Format0 => "Format 0",
                SmfFormat::Format1 => "Format 1",
            };
            let div_str = match d.division {
                SmfTimeDivision::TicksPerQuarter(ppqn) => format!("{ppqn} PPQN"),
                SmfTimeDivision::Smpte {
                    fps_neg,
                    ticks_per_frame,
                } => format!("SMPTE {fps_neg}fps/{ticks_per_frame}tpf"),
            };
            lines.push(format!(
                "  SMF: {fmt_str} / {div_str} / トラック {} / イベント {} / 48kHz換算 {} frames",
                d.track_count, d.event_count, d.total_frames_48k
            ));
            if d.loop_info.has_loop() {
                lines.push(format!(
                    "  SMF ループ: tick={:?}..{:?} frame={:?}..{:?}",
                    d.loop_info.loop_start_tick,
                    d.loop_info.loop_end_tick,
                    d.loop_info.loop_start_frame,
                    d.loop_info.loop_end_frame
                ));
            } else {
                lines.push(String::from("  SMF ループ: なし"));
            }
        }
    }
    lines
}

/// 現在のセッション設定サマリーを表示用行配列へ整形します。
pub fn format_session_status(settings: &SessionSettings) -> Vec<String> {
    let mut lines = Vec::new();
    lines.push(String::from("=== セッション状態 ==="));
    lines.push(format!(
        "  モード: {}",
        if settings.headless {
            "ヘッドレス"
        } else {
            "通常"
        }
    ));
    lines.push(format!(
        "  形式: {} Hz / {} ch / バッファ {} frames",
        settings.sample_rate, settings.channels, settings.buffer_frames
    ));
    lines.push(format!(
        "  バックエンド: drive={} winshare={} linux={} fallback={}",
        engine_drive_mode_name(settings.drive_mode),
        engine_share_mode_name(settings.win_share_mode),
        engine_linux_policy_name(settings.linux_policy),
        engine_fallback_name(settings.fallback_policy)
    ));
    lines.push(format!(
        "  音量: master={:.2} bgm={:.2} mic={:.2} synth={:.2} (mic={})",
        settings.master_vol,
        settings.bgm_vol,
        settings.mic_vol,
        settings.synth_vol,
        if settings.mic_enabled { "on" } else { "off" }
    ));
    lines.push(format!(
        "  パン: bgm={:.2} mic={:.2} synth={:.2} / テンポ: {:.2}x",
        settings.bgm_pan, settings.mic_pan, settings.synth_pan, settings.tempo
    ));
    lines
}

/// ヘルプ一覧を返します。
pub fn format_help_overview() -> Vec<String> {
    alloc::vec![
        String::from("=== dotrs-audio-cli コマンド一覧 ==="),
        String::from("  help [cmd]           ヘルプ一覧または個別コマンド説明を表示"),
        String::from("  devices              再生／録音デバイスを一覧表示"),
        String::from("  in <route>           入力ルート設定 (none|mic|loopback|memory [Hz])"),
        String::from("  out <route>          出力ルート設定 (speaker|file|both|memory|null)"),
        String::from("  backend <k> <v>      drive|winshare|linux|frames|fallback 設定"),
        String::from("  format <rate> <ch>   サンプルレート・チャンネル数設定"),
        String::from("  vol <target> <val>   音量設定 (master|bgm|mic|synth, 0.0..=2.0)"),
        String::from("  pan <target> <val>   パン設定 (bgm|mic|synth, -1.0..=1.0)"),
        String::from("  mic <on|off>         マイク有効／無効切替"),
        String::from("  tempo <mult>         再生テンポ倍率設定 (0.25..=4.0)"),
        String::from("  status               現在のセッション設定サマリー表示"),
        String::from("  info <path>          全 11 系統オーディオファイル詳細解析"),
        String::from("  convert <in> <out>   全 11 系統相互変換（リサンプル/ch/.wvc/SMF対応）"),
        String::from("  bench [path]         全 15 ターゲット一斉ベンチマーク比較"),
        String::from("  doctor               実機非依存ヘッドレス自己診断"),
        String::from("  synth [load <path>]  ニーモニック波形エディタ対話モード／読込"),
        String::from("  bgm <load|clear>     BGM ファイル読込 (--loop/--midi gm|nes) または消去"),
        String::from("  start|stop|pause|resume  リアルタイムエンジン制御"),
        String::from("  seek <sec|frame:N>   BGM シーク"),
        String::from("  wait <ms|bgm-end>    指定時間または BGM 終端/ループ完了待機"),
        String::from("  fire <1..8|preset>   スロット波形または内蔵 SE を重ね撃ち発音"),
        String::from("  rec <start|stop>     稼働中途中録音開始/確定 (stop でも再生継続)"),
        String::from("  meter [snapshots]    4 バス Peak/RMS dBFS レベルメータ表示 (1..=100)"),
        String::from("  quit | exit          CLI を終了"),
    ]
}

/// 個別コマンドのヘルプを返します。
pub fn format_command_help(cmd: &str) -> Vec<String> {
    let key = cmd.to_ascii_lowercase();
    let msg = match key.as_str() {
        "devices" => "devices: 再生／録音デバイス一覧を表示します。",
        "info" => {
            "info <path>: 全 11 系統コンテナのマジックバイト判別と詳細メタデータを表示します。"
        }
        "in" => "in <none|mic [idx]|loopback [idx]|memory [Hz]>: 入力ルートを設定します。",
        "out" => {
            "out <speaker [idx]|file <path> [opts]|both <path> [opts]|memory|null>: 出力ルートを設定します。"
        }
        "backend" => {
            "backend <drive|winshare|linux|frames|fallback> <value>: バックエンド設定を変更します。"
        }
        "format" => "format <8000..=192000> <1..=8>: サンプルレートとチャンネル数を設定します。",
        "vol" => "vol <master|bgm|mic|synth> <0.0..=2.0>: バス音量を設定します。",
        "pan" => "pan <bgm|mic|synth> <-1.0..=1.0>: バスのステレオ定位を設定します。",
        "mic" => "mic <on|off>: マイク入力の有効／無効を切り替えます。",
        "tempo" => "tempo <0.25..=4.0>: 再生テンポ倍率を設定します。",
        "status" => "status: 現在のセッション設定サマリーを表示します。",
        "synth" => {
            "synth [load <script-path>]: シンセサイザサブシェル起動またはニーモニックスクリプト読込。"
        }
        "bgm" => {
            "bgm <load <path> [--loop] [--midi gm|nes]|clear>: BGM を読み込みまたはクリアします。"
        }
        "rec" => {
            "rec <start <path> [--enc E] [--bitrate K] [--wvc] [--quality Q]|stop>: 再生継続中のまま途中録音を開始／確定します。"
        }
        "meter" => {
            "meter [1..=100]: 4 バス（BGM/MIC/SYNTH/MASTER）の Peak/RMS dBFS・リミッタ・クリップ統計を表示します。"
        }
        "start" => "start: リアルタイムミキシングエンジンを起動します。",
        "stop" => "stop: 録音中ファイルがあれば確定してエンジンを停止します。",
        "pause" => "pause: エンジン出力を一時停止します。",
        "resume" => "resume: 一時停止中のエンジン出力を再開します。",
        "seek" => "seek <seconds|frame:N>: 再生中の BGM をシークします。",
        "wait" => "wait <ms|bgm-end>: 指定ミリ秒または BGM 終端／1 周完了まで待機します。",
        "fire" => {
            "fire <1..=8|preset> [--vol V] [--pan P] [--pitch S]: スロット波形または内蔵 SE をライブ発音します。"
        }
        "convert" => {
            "convert <in> <out> [--rate N] [--channels N] [--enc E] [--bitrate K] [--wvc] [--midi gm|nes]: 形式変換を実行します。"
        }
        "bench" => {
            "bench [path]: 全 15 ターゲットへ一斉変換・再復号し圧縮率・速度・品質・ハッシュを比較します。"
        }
        "doctor" => {
            "doctor: 実機デバイス非依存で安全弁・全コーデック往復・シンセ決定論・Memory I/O を診断します。"
        }
        "quit" | "exit" => "quit | exit: セッションを終了します。",
        _ => "指定されたコマンドの個別ヘルプは未登録です。help で一覧を確認してください。",
    };
    alloc::vec![String::from(msg)]
}

/// 相互変換結果レポートを表示用行配列へ整形します。
pub fn format_convert_report(report: &ConvertReport) -> Vec<String> {
    let mut lines = Vec::new();
    lines.push(String::from("=== 変換完了 ==="));
    lines.push(format!(
        "  入力: {} ({}, {} Hz / {} ch{})",
        report.input_path,
        report.input_container.as_str(),
        report.src_sample_rate,
        report.src_channels,
        if report.used_wvc_correction {
            ", .wvc補正適用"
        } else {
            ""
        }
    ));
    lines.push(format!(
        "  出力: {} ({}, {} Hz / {} ch, {} frames, {} bytes)",
        report.output_path,
        report.output_container.as_str(),
        report.dst_sample_rate,
        report.dst_channels,
        report.frames,
        report.output_bytes
    ));
    if let Some(wvc) = &report.correction_path {
        lines.push(format!("  補正: {wvc} ({} bytes)", report.correction_bytes));
    }
    if let Some(note) = &report.note {
        lines.push(format!("  注記: {note}"));
    }
    lines.push(format!("  所要時間: {} ms", report.elapsed_ms));
    lines
}

/// 一斉ベンチマーク結果レポートを表示用テーブル行配列へ整形します。
pub fn format_bench_report(report: &BenchReport) -> Vec<String> {
    let mut lines = Vec::new();
    lines.push(String::from("=== コーデック一斉ベンチマーク ==="));
    lines.push(format!(
        "  音源: {} ({} Hz / {} ch / {} frames / 基準PCM16 {} bytes)",
        report.source_label,
        report.sample_rate,
        report.channels,
        report.frames,
        report.raw_pcm16_bytes
    ));
    lines.push(String::from(
        "  ターゲット               サイズ(B)     圧縮率  Enc(ms)  Dec(ms)    品質/SNR  CRC32     XxHash64",
    ));
    for row in &report.rows {
        let size_str = if row.wvc_bytes > 0 {
            format!(
                "{}({}+{})",
                row.output_bytes.saturating_add(row.wvc_bytes),
                row.output_bytes,
                row.wvc_bytes
            )
        } else {
            format!("{}", row.output_bytes)
        };
        let quality_str = if row.is_exact {
            String::from("EXACT")
        } else if let Some(snr) = row.snr_db {
            format!("{snr:.1}dB")
        } else {
            String::from("INF")
        };
        lines.push(format!(
            "  {:<20} {:>12} {:>6.1}% {:>8.2} {:>8.2} {:>10}  {:08x}  {:016x}",
            row.name,
            size_str,
            row.ratio_pct,
            row.encode_ms,
            row.decode_ms,
            quality_str,
            row.crc32,
            row.xxhash64
        ));
    }
    lines
}

/// ヘッドレス自己診断レポートを表示用行配列へ整形します。
pub fn format_doctor_report(report: &DoctorReport) -> Vec<String> {
    let mut lines = Vec::new();
    lines.push(String::from("=== ヘッドレス自己診断 (doctor) ==="));
    for item in &report.items {
        let tag = if item.passed { "PASS" } else { "FAIL" };
        lines.push(format!(
            "  [{tag}] [{}] {}: {} ({:.2} ms)",
            item.category, item.name, item.detail, item.elapsed_ms
        ));
    }
    lines.push(format!(
        "  集計: {} 件 PASS / {} 件 FAIL (合計 {:.2} ms)",
        report.passed_count, report.failed_count, report.total_ms
    ));
    lines
}
