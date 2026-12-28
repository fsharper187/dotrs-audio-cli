use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use dotrs_audio::{
    ActiveBackend, DeviceFallbackPolicy, DriveMode, LinuxBackendPolicy, OutputTarget, ShareMode,
};

use crate::engine::{EngineTelemetrySnapshot, PatchbayEngine};
use crate::shell::command::{InputRouteSpec, OutputRouteSpec};
use crate::shell::repl::SessionSettings;

/// `ActiveBackend` の表示名を返します。
pub fn engine_backend_name(backend: ActiveBackend) -> &'static str {
    match backend {
        ActiveBackend::Null => "Null",
        ActiveBackend::Memory => "Memory",
        ActiveBackend::Wasapi => "WASAPI",
        ActiveBackend::PulseSocket => "PulseSocket",
        ActiveBackend::AlsaLib => "ALSA(lib)",
        ActiveBackend::AlsaIoctl => "ALSA(ioctl)",
    }
}

/// `OutputTarget` の表示名を返します。
pub fn output_target_name(target: OutputTarget) -> &'static str {
    match target {
        OutputTarget::Hardware => "hardware",
        OutputTarget::Memory => "memory",
        OutputTarget::Null => "null",
    }
}

/// `DriveMode` の表示名を返します。
pub fn engine_drive_mode_name(mode: DriveMode) -> &'static str {
    match mode {
        DriveMode::EventAsync => "event",
        DriveMode::Polling => "polling",
    }
}

/// `ShareMode` の表示名を返します。
pub fn engine_share_mode_name(mode: ShareMode) -> &'static str {
    match mode {
        ShareMode::Shared => "shared",
        ShareMode::Exclusive => "exclusive",
    }
}

/// `LinuxBackendPolicy` の表示名を返します。
pub fn engine_linux_policy_name(policy: LinuxBackendPolicy) -> &'static str {
    match policy {
        LinuxBackendPolicy::PulseThenAlsa => "pulse-then-alsa",
        LinuxBackendPolicy::AlsaThenPulse => "alsa-then-pulse",
        LinuxBackendPolicy::PulseSocketOnly => "pulse-only",
        LinuxBackendPolicy::AlsaOnly => "alsa-only",
    }
}

/// `DeviceFallbackPolicy` の表示名を返します。
pub fn engine_fallback_name(policy: DeviceFallbackPolicy) -> &'static str {
    match policy {
        DeviceFallbackPolicy::ReturnError => "error",
        DeviceFallbackPolicy::FallbackToNull => "null",
    }
}

fn format_input_route(route: &InputRouteSpec) -> String {
    match route {
        InputRouteSpec::None => String::from("none"),
        InputRouteSpec::Mic(None) => String::from("mic (既定)"),
        InputRouteSpec::Mic(Some(idx)) => format!("mic [{idx}]"),
        InputRouteSpec::Loopback(None) => String::from("loopback (既定)"),
        InputRouteSpec::Loopback(Some(idx)) => format!("loopback [{idx}]"),
        InputRouteSpec::Memory(freq) => format!("memory ({freq:.1} Hz)"),
    }
}

fn format_output_route(route: &OutputRouteSpec) -> String {
    match route {
        OutputRouteSpec::Speaker(None) => String::from("speaker (既定)"),
        OutputRouteSpec::Speaker(Some(idx)) => format!("speaker [{idx}]"),
        OutputRouteSpec::File { path, .. } => format!("file ({path})"),
        OutputRouteSpec::Both { path, .. } => format!("both ({path})"),
        OutputRouteSpec::Memory => String::from("memory"),
        OutputRouteSpec::Null => String::from("null"),
    }
}

/// エンジン稼働スナップショットを複数行文字列へ整形します。
pub fn format_engine_telemetry(
    snap: &EngineTelemetrySnapshot,
    engine: &PatchbayEngine,
) -> Vec<String> {
    let mut lines = Vec::new();
    let state_str = if !snap.running {
        "STOPPED"
    } else if snap.paused {
        "PAUSED"
    } else {
        "RUNNING"
    };
    lines.push(format!("  エンジン: {state_str}"));

    if snap.running {
        let dev_name = snap.active_device_name.as_deref().unwrap_or("-");
        lines.push(format!(
            "  実効出力: backend={} target={} share={} device={}",
            engine_backend_name(snap.active_backend),
            output_target_name(snap.active_target),
            engine_share_mode_name(snap.effective_share_mode),
            dev_name
        ));
        lines.push(format!(
            "  ストリーム: output={} frames / underrun={} frames / fill={:.1}%",
            snap.output_frames,
            snap.underrun_frames,
            (snap.buffer_fill_permille as f32) / 10.0f32
        ));
        lines.push(format!(
            "  入力/シンセ: mic={} cap_fill={:.1}% cap_overrun={} frames / synth_voices={}",
            if snap.mic_enabled { "on" } else { "off" },
            (snap.capture_fill_permille as f32) / 10.0f32,
            snap.capture_overrun_frames,
            snap.active_synth_voices
        ));
    }

    if let Some(spec) = engine.current_bgm_spec() {
        let mode = if spec.loop_enabled { "loop" } else { "oneshot" };
        lines.push(format!(
            "  BGM: {} ({mode}, midi={}, pos={}/{} frames, loops={}, finished={})",
            spec.path,
            spec.midi_profile.as_str(),
            snap.bgm_pos_frames,
            snap.bgm_total_frames,
            snap.bgm_completed_loops,
            if snap.bgm_finished { "yes" } else { "no" }
        ));
    } else {
        lines.push(String::from("  BGM: なし"));
    }

    if snap.rec_active {
        let p = snap.rec_path.as_deref().unwrap_or("-");
        lines.push(format!("  録音: 録音中 ({p}, {} frames)", snap.rec_frames));
    } else if let Some(p) = snap.rec_path.as_deref() {
        lines.push(format!(
            "  録音: 停止中 (直近: {p}, {} frames)",
            snap.rec_frames
        ));
    } else {
        lines.push(String::from("  録音: 停止中"));
    }

    if let Some(err) = &snap.last_error {
        lines.push(format!("  直近エラー: {err}"));
    }
    lines
}

/// 設定サマリーとエンジン稼働状態を合わせて整形します。
pub fn format_session_status_with_engine(
    settings: &SessionSettings,
    engine: &PatchbayEngine,
) -> Vec<String> {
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
    lines.push(format!("  入力: {}", format_input_route(&settings.input)));
    lines.push(format!("  出力: {}", format_output_route(&settings.output)));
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
    let snap = engine.telemetry_snapshot();
    lines.extend(format_engine_telemetry(&snap, engine));
    lines
}
