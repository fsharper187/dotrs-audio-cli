use alloc::format;
use dotrs_audio::{
    ActiveBackend, AudioCaptureOptions, AudioOutputOptions, AudioQuota, CaptureMode, CaptureTarget,
    DeviceFallbackPolicy, DeviceSelector, DriveMode, LinuxBackendPolicy, LinuxCaptureOptions,
    LinuxOutputOptions, OutputTarget, ShareMode, WindowsCaptureOptions, WindowsOutputOptions,
    enumerate_capture_devices_with_options, enumerate_output_devices_with_options,
};

use crate::error::{CliError, CliErrorKind, CliResult};
use crate::shell::command::{BackendMutation, InputRouteSpec};

/// ミキシングエンジンのマスター出力フォーマットです。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MasterFormat {
    /// マスターサンプルレート（Hz）。
    pub sample_rate: u32,
    /// マスターチャンネル数。
    pub channels: u16,
}

impl Default for MasterFormat {
    fn default() -> Self {
        Self::new()
    }
}

impl MasterFormat {
    /// 既定フォーマット（48 kHz / 2 ch）を返します。
    pub const fn new() -> Self {
        Self {
            sample_rate: 48_000,
            channels: 2,
        }
    }

    /// 指定のサンプルレートとチャンネル数からフォーマットを構築します。
    pub const fn with_values(sample_rate: u32, channels: u16) -> Self {
        Self {
            sample_rate,
            channels,
        }
    }

    /// クォータと CLI 範囲（8,000〜192,000 Hz / 1〜8 ch）に対して妥当性を検証します。
    pub fn validate(&self, quota: &AudioQuota) -> CliResult<()> {
        if !(8_000..=192_000).contains(&self.sample_rate) {
            return Err(CliError::new(
                CliErrorKind::InvalidArgs,
                format!(
                    "サンプルレート {} Hz は範囲外です（8000〜192000）",
                    self.sample_rate
                ),
            ));
        }
        if !(1..=8).contains(&self.channels) {
            return Err(CliError::new(
                CliErrorKind::InvalidArgs,
                format!("チャンネル数 {} は範囲外です（1〜8）", self.channels),
            ));
        }
        quota.validate_sample_rate(self.sample_rate)?;
        quota.validate_channels(self.channels)?;
        Ok(())
    }
}

/// 2 層 OS オプションを保持するバックエンド設定です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BackendSettings {
    /// 共通駆動モード（イベント駆動／ポーリング）。
    pub drive_mode: DriveMode,
    /// Windows 共有／排他モード。
    pub win_share_mode: ShareMode,
    /// Windows 排他モード失敗時に共有モードへフォールバックするか。
    pub win_exclusive_fallback: bool,
    /// Linux バックエンド優先順位。
    pub linux_policy: LinuxBackendPolicy,
    /// ストリームリングバッファ要求フレーム数。
    pub buffer_frames: usize,
    /// デバイス不在時のフォールバック方針。
    pub fallback_policy: DeviceFallbackPolicy,
}

impl Default for BackendSettings {
    fn default() -> Self {
        Self::new()
    }
}

impl BackendSettings {
    /// 既定バックエンド設定を返します。
    pub const fn new() -> Self {
        Self {
            drive_mode: DriveMode::EventAsync,
            win_share_mode: ShareMode::Shared,
            win_exclusive_fallback: true,
            linux_policy: LinuxBackendPolicy::PulseThenAlsa,
            buffer_frames: 4_096,
            fallback_policy: DeviceFallbackPolicy::FallbackToNull,
        }
    }

    /// `backend` コマンドの変更指定を適用します。
    pub fn apply_mutation(&mut self, mutation: BackendMutation) {
        match mutation {
            BackendMutation::Drive(mode) => self.drive_mode = mode,
            BackendMutation::WinShare(mode) => self.win_share_mode = mode,
            BackendMutation::Linux(policy) => self.linux_policy = policy,
            BackendMutation::Frames(frames) => self.buffer_frames = frames,
            BackendMutation::Fallback(policy) => self.fallback_policy = policy,
        }
    }

    /// OS 条件分岐なしで Windows / Linux 双方の 2 層オプションを構築します。
    pub fn build_output_options(
        &self,
        target: OutputTarget,
        dev_index: Option<usize>,
        master: MasterFormat,
        quota: &AudioQuota,
    ) -> CliResult<AudioOutputOptions> {
        master.validate(quota)?;
        if !(64..=131_072).contains(&self.buffer_frames) {
            return Err(CliError::new(
                CliErrorKind::InvalidArgs,
                format!(
                    "バッファフレーム数 {} は範囲外です（64〜131072）",
                    self.buffer_frames
                ),
            ));
        }

        let win_opts = WindowsOutputOptions::new()
            .with_share_mode(self.win_share_mode)
            .with_exclusive_fallback_to_shared(self.win_exclusive_fallback);
        let linux_opts = LinuxOutputOptions::new().with_backend(self.linux_policy);

        let mut opts = AudioOutputOptions::new()
            .with_sample_rate(master.sample_rate)
            .with_channels(master.channels)
            .with_buffer_frames(self.buffer_frames)
            .with_target(target)
            .with_drive_mode(self.drive_mode)
            .with_fallback_policy(self.fallback_policy)
            .with_quota(*quota)
            .with_windows(win_opts)
            .with_linux(linux_opts);

        if target != OutputTarget::Hardware {
            opts = opts.with_simulated_device_format(master.sample_rate, master.channels);
        } else if let Some(idx) = dev_index {
            let probe_opts = AudioOutputOptions::new()
                .with_target(OutputTarget::Hardware)
                .with_windows(win_opts)
                .with_linux(linux_opts);
            let devices = enumerate_output_devices_with_options(&probe_opts)?;
            let selected = devices.get(idx).ok_or_else(|| {
                CliError::new(
                    CliErrorKind::DeviceNotFound,
                    format!(
                        "指定された出力デバイス番号 {idx} は存在しません（検出数 {}）",
                        devices.len()
                    ),
                )
            })?;
            opts = opts.with_device(DeviceSelector::from_id(selected.id().clone()));
        }

        Ok(opts)
    }

    /// OS 条件分岐なしで Windows / Linux 双方の 2 層キャプチャオプションを構築します。
    pub fn build_capture_options(
        &self,
        route: &InputRouteSpec,
        master: MasterFormat,
        quota: &AudioQuota,
    ) -> CliResult<Option<AudioCaptureOptions>> {
        let (target, capture_mode, dev_index) = match route {
            InputRouteSpec::None => return Ok(None),
            InputRouteSpec::Mic(idx) => (CaptureTarget::Hardware, CaptureMode::Microphone, *idx),
            InputRouteSpec::Loopback(idx) => (CaptureTarget::Hardware, CaptureMode::Loopback, *idx),
            InputRouteSpec::Memory(_) => (CaptureTarget::Memory, CaptureMode::Microphone, None),
        };

        master.validate(quota)?;
        if !(64..=131_072).contains(&self.buffer_frames) {
            return Err(CliError::new(
                CliErrorKind::InvalidArgs,
                format!(
                    "バッファフレーム数 {} は範囲外です（64〜131072）",
                    self.buffer_frames
                ),
            ));
        }

        let win_opts = WindowsCaptureOptions::new()
            .with_share_mode(self.win_share_mode)
            .with_exclusive_fallback_to_shared(self.win_exclusive_fallback);
        let linux_opts = LinuxCaptureOptions::new().with_backend(self.linux_policy);

        let mut opts = AudioCaptureOptions::new()
            .with_sample_rate(master.sample_rate)
            .with_channels(master.channels)
            .with_buffer_frames(self.buffer_frames)
            .with_target(target)
            .with_capture_mode(capture_mode)
            .with_drive_mode(self.drive_mode)
            .with_fallback_policy(self.fallback_policy)
            .with_quota(*quota)
            .with_windows(win_opts)
            .with_linux(linux_opts);

        if target != CaptureTarget::Hardware {
            opts = opts.with_simulated_device_format(master.sample_rate, master.channels);
        } else if let Some(idx) = dev_index {
            let probe_opts = AudioCaptureOptions::new()
                .with_target(CaptureTarget::Hardware)
                .with_capture_mode(capture_mode)
                .with_windows(win_opts)
                .with_linux(linux_opts);
            let devices = enumerate_capture_devices_with_options(&probe_opts)?;
            let selected = devices.get(idx).ok_or_else(|| {
                CliError::new(
                    CliErrorKind::DeviceNotFound,
                    format!(
                        "指定された入力デバイス番号 {idx} は存在しません（検出数 {}）",
                        devices.len()
                    ),
                )
            })?;
            opts = opts.with_device(DeviceSelector::from_id(selected.id().clone()));
        }

        Ok(Some(opts))
    }
}

/// アトミック格納用に `ActiveBackend` を数値コードへ変換します。
pub const fn active_backend_to_code(backend: ActiveBackend) -> u32 {
    match backend {
        ActiveBackend::Null => 0,
        ActiveBackend::Memory => 1,
        ActiveBackend::Wasapi => 2,
        ActiveBackend::PulseSocket => 3,
        ActiveBackend::AlsaLib => 4,
        ActiveBackend::AlsaIoctl => 5,
    }
}

/// 数値コードから `ActiveBackend` を復元します。
pub const fn active_backend_from_code(code: u32) -> ActiveBackend {
    match code {
        1 => ActiveBackend::Memory,
        2 => ActiveBackend::Wasapi,
        3 => ActiveBackend::PulseSocket,
        4 => ActiveBackend::AlsaLib,
        5 => ActiveBackend::AlsaIoctl,
        _ => ActiveBackend::Null,
    }
}

/// アトミック格納用に `OutputTarget` を数値コードへ変換します。
pub const fn output_target_to_code(target: OutputTarget) -> u32 {
    match target {
        OutputTarget::Hardware => 0,
        OutputTarget::Memory => 1,
        OutputTarget::Null => 2,
    }
}

/// 数値コードから `OutputTarget` を復元します。
pub const fn output_target_from_code(code: u32) -> OutputTarget {
    match code {
        1 => OutputTarget::Memory,
        2 => OutputTarget::Null,
        _ => OutputTarget::Hardware,
    }
}

/// アトミック格納用に `ShareMode` を数値コードへ変換します。
pub const fn share_mode_to_code(mode: ShareMode) -> u32 {
    match mode {
        ShareMode::Shared => 0,
        ShareMode::Exclusive => 1,
    }
}

/// 数値コードから `ShareMode` を復元します。
pub const fn share_mode_from_code(code: u32) -> ShareMode {
    match code {
        1 => ShareMode::Exclusive,
        _ => ShareMode::Shared,
    }
}
