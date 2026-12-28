use alloc::vec::Vec;
use dotrs_audio::{
    AudioCaptureOptions, AudioDeviceInfo, AudioOutputOptions, CaptureTarget, LinuxBackendPolicy,
    LinuxCaptureOptions, LinuxOutputOptions, OutputTarget, enumerate_capture_devices_with_options,
    enumerate_output_devices_with_options,
};

use crate::error::CliResult;

/// 再生・録音デバイス列挙の結果です。
#[derive(Clone, Debug)]
pub struct DeviceListReport {
    /// 検出された再生（Output）デバイス一覧です。
    pub outputs: Vec<AudioDeviceInfo>,
    /// 検出された録音（Capture）デバイス一覧です。
    pub captures: Vec<AudioDeviceInfo>,
    /// ヘッドレス（メモリ仮想デバイス）モードで列挙したかどうかを示します。
    pub headless: bool,
}

/// 出力・録音オプションを構築して再生／録音デバイス一覧を取得します。
pub fn enumerate_all_devices(
    headless: bool,
    linux_policy: LinuxBackendPolicy,
) -> CliResult<DeviceListReport> {
    let out_target = if headless {
        OutputTarget::Memory
    } else {
        OutputTarget::Hardware
    };
    let cap_target = if headless {
        CaptureTarget::Memory
    } else {
        CaptureTarget::Hardware
    };

    let out_opts = AudioOutputOptions::new()
        .with_target(out_target)
        .with_linux(LinuxOutputOptions::new().with_backend(linux_policy));
    let cap_opts = AudioCaptureOptions::new()
        .with_target(cap_target)
        .with_linux(LinuxCaptureOptions::new().with_backend(linux_policy));

    let outputs = enumerate_output_devices_with_options(&out_opts)?;
    let captures = enumerate_capture_devices_with_options(&cap_opts)?;

    Ok(DeviceListReport {
        outputs,
        captures,
        headless,
    })
}
