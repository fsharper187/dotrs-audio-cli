use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use dotrs::System::MathF;
use dotrs::System::Threading::Mutex;

/// 計測対象 4 バス（BGM / MIC / SYNTH / MASTER）の総数です。
pub const METER_BUS_COUNT: usize = 4;
/// `BGM` バスのメータ番号です。
pub const METER_BUS_BGM: usize = 0;
/// `MIC` バスのメータ番号です。
pub const METER_BUS_MIC: usize = 1;
/// `SYNTH` バスのメータ番号です。
pub const METER_BUS_SYNTH: usize = 2;
/// `MASTER` バスのメータ番号です。
pub const METER_BUS_MASTER: usize = 3;

/// 無音判定時の dBFS 下限値です。
pub const METER_DB_FLOOR: f32 = -96.0f32;
/// ASCII レベルバー表示の下限（dBFS）です。
pub const METER_BAR_DB_MIN: f32 = -60.0f32;
/// ASCII レベルバーの幅（文字数）です。
pub const METER_BAR_WIDTH: usize = 20;
/// ソフトクリッパ作動カウントのしきい値（絶対振幅）です。
pub const SOFT_CLIP_THRESHOLD: f32 = 0.85f32;

/// 線形振幅から dBFS 値へ変換します（`<= 1.0e-5` は `-96.0 dBFS`）。
pub fn linear_to_dbfs(amp: f32) -> f32 {
    if !amp.is_finite() || amp <= 1.0e-5f32 {
        return METER_DB_FLOOR;
    }
    let db = 20.0f32 * MathF::log10(amp);
    if db.is_finite() {
        MathF::max(db, METER_DB_FLOOR)
    } else {
        METER_DB_FLOOR
    }
}

/// 1 バス分の線形 Peak / RMS 計測値です。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BusLevelRaw {
    pub peak_l: f32,
    pub peak_r: f32,
    pub rms_l: f32,
    pub rms_r: f32,
}

impl Default for BusLevelRaw {
    fn default() -> Self {
        Self::zero()
    }
}

impl BusLevelRaw {
    /// 無音（全ゼロ）の計測値を返します。
    pub const fn zero() -> Self {
        Self {
            peak_l: 0.0f32,
            peak_r: 0.0f32,
            rms_l: 0.0f32,
            rms_r: 0.0f32,
        }
    }
}

/// インターリーブ PCM チャンクから L/R Peak および RMS 線形振幅を計算します。
pub fn compute_bus_levels(interleaved: &[f32], channels: usize, gain: f32) -> BusLevelRaw {
    if interleaved.is_empty() || channels == 0 || !gain.is_finite() || gain <= 0.0f32 {
        return BusLevelRaw::zero();
    }
    let mut peak_l = 0.0f32;
    let mut peak_r = 0.0f32;
    let mut sum_sq_l = 0.0f64;
    let mut sum_sq_r = 0.0f64;
    let mut frames = 0u64;

    if channels == 1 {
        for &raw in interleaved {
            let s = if raw.is_finite() {
                MathF::clamp(MathF::abs(raw * gain), 0.0f32, 2.0f32)
            } else {
                0.0f32
            };
            if s > peak_l {
                peak_l = s;
            }
            let sf = s as f64;
            sum_sq_l += sf * sf;
            frames = frames.saturating_add(1);
        }
        let rms = if frames > 0 {
            MathF::sqrt((sum_sq_l / (frames as f64)) as f32)
        } else {
            0.0f32
        };
        return BusLevelRaw {
            peak_l,
            peak_r: peak_l,
            rms_l: rms,
            rms_r: rms,
        };
    }

    for frame in interleaved.chunks_exact(channels) {
        let rl = frame.first().copied().unwrap_or(0.0f32);
        let rr = frame.get(1).copied().unwrap_or(rl);
        let l = if rl.is_finite() {
            MathF::clamp(MathF::abs(rl * gain), 0.0f32, 2.0f32)
        } else {
            0.0f32
        };
        let r = if rr.is_finite() {
            MathF::clamp(MathF::abs(rr * gain), 0.0f32, 2.0f32)
        } else {
            0.0f32
        };
        if l > peak_l {
            peak_l = l;
        }
        if r > peak_r {
            peak_r = r;
        }
        let lf = l as f64;
        let rf = r as f64;
        sum_sq_l += lf * lf;
        sum_sq_r += rf * rf;
        frames = frames.saturating_add(1);
    }

    if frames == 0 {
        return BusLevelRaw::zero();
    }
    let denom = frames as f64;
    let rms_l = MathF::sqrt((sum_sq_l / denom) as f32);
    let rms_r = MathF::sqrt((sum_sq_r / denom) as f32);
    BusLevelRaw {
        peak_l,
        peak_r,
        rms_l,
        rms_r,
    }
}

/// 1 バス分の読み取り用メータスナップショットです。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BusMeterSnapshot {
    pub peak_l: f32,
    pub peak_r: f32,
    pub rms_l: f32,
    pub rms_r: f32,
    pub peak_l_db: f32,
    pub peak_r_db: f32,
    pub rms_l_db: f32,
    pub rms_r_db: f32,
}

impl BusMeterSnapshot {
    /// 線形値から dBFS 付きのバススナップショットを生成します。
    pub fn from_raw(raw: BusLevelRaw) -> Self {
        Self {
            peak_l: raw.peak_l,
            peak_r: raw.peak_r,
            rms_l: raw.rms_l,
            rms_r: raw.rms_r,
            peak_l_db: linear_to_dbfs(raw.peak_l),
            peak_r_db: linear_to_dbfs(raw.peak_r),
            rms_l_db: linear_to_dbfs(raw.rms_l),
            rms_r_db: linear_to_dbfs(raw.rms_r),
        }
    }

    /// L/R 最大 Peak（dBFS）を返します。
    pub const fn peak_db(&self) -> f32 {
        MathF::max(self.peak_l_db, self.peak_r_db)
    }

    /// L/R 最大 RMS（dBFS）を返します。
    pub const fn rms_db(&self) -> f32 {
        MathF::max(self.rms_l_db, self.rms_r_db)
    }

    /// L/R 最大 Peak 線形振幅を返します。
    pub const fn peak_linear(&self) -> f32 {
        MathF::max(self.peak_l, self.peak_r)
    }

    /// L/R 最大 RMS 線形振幅を返します。
    pub const fn rms_linear(&self) -> f32 {
        MathF::max(self.rms_l, self.rms_r)
    }
}

/// 全 4 バス + リミッタ／クリッパ／バッファ／録音状態のスナップショットです。
#[derive(Clone, Debug, PartialEq)]
pub struct MeterSnapshot {
    pub bgm: BusMeterSnapshot,
    pub mic: BusMeterSnapshot,
    pub synth: BusMeterSnapshot,
    pub master: BusMeterSnapshot,
    pub limiter_min_gr_db: f32,
    pub clip_samples: u64,
    pub output_fill_pct: f32,
    pub capture_fill_pct: f32,
    pub underrun_frames: u64,
    pub capture_overrun_frames: u64,
    pub rec_active: bool,
    pub rec_frames: u64,
    pub rec_path: Option<String>,
}

struct AtomicBusLevel {
    peak_l_bits: AtomicU32,
    peak_r_bits: AtomicU32,
    rms_l_bits: AtomicU32,
    rms_r_bits: AtomicU32,
}

impl AtomicBusLevel {
    const fn new() -> Self {
        Self {
            peak_l_bits: AtomicU32::new(0),
            peak_r_bits: AtomicU32::new(0),
            rms_l_bits: AtomicU32::new(0),
            rms_r_bits: AtomicU32::new(0),
        }
    }

    fn reset(&self) {
        self.peak_l_bits.store(0, Ordering::Release);
        self.peak_r_bits.store(0, Ordering::Release);
        self.rms_l_bits.store(0, Ordering::Release);
        self.rms_r_bits.store(0, Ordering::Release);
    }

    fn store(&self, raw: BusLevelRaw) {
        self.peak_l_bits
            .store(raw.peak_l.to_bits(), Ordering::Release);
        self.peak_r_bits
            .store(raw.peak_r.to_bits(), Ordering::Release);
        self.rms_l_bits
            .store(raw.rms_l.to_bits(), Ordering::Release);
        self.rms_r_bits
            .store(raw.rms_r.to_bits(), Ordering::Release);
    }

    fn load(&self) -> BusMeterSnapshot {
        let raw = BusLevelRaw {
            peak_l: f32::from_bits(self.peak_l_bits.load(Ordering::Acquire)),
            peak_r: f32::from_bits(self.peak_r_bits.load(Ordering::Acquire)),
            rms_l: f32::from_bits(self.rms_l_bits.load(Ordering::Acquire)),
            rms_r: f32::from_bits(self.rms_r_bits.load(Ordering::Acquire)),
        };
        BusMeterSnapshot::from_raw(raw)
    }
}

/// ワーカースレッドから Lock-Free 更新される 4 バスメータ共有状態です。
pub struct SharedMeterState {
    buses: [AtomicBusLevel; METER_BUS_COUNT],
    min_gr_bits: AtomicU32,
    clip_samples: AtomicU64,
    rec_active: AtomicBool,
    rec_frames: AtomicU64,
    rec_path: Mutex<Option<String>>,
}

impl Default for SharedMeterState {
    fn default() -> Self {
        Self::new()
    }
}

impl SharedMeterState {
    /// 初期状態（無音・GR 1.0・クリップ 0）で構築します。
    pub const fn new() -> Self {
        Self {
            buses: [
                AtomicBusLevel::new(),
                AtomicBusLevel::new(),
                AtomicBusLevel::new(),
                AtomicBusLevel::new(),
            ],
            min_gr_bits: AtomicU32::new(1.0f32.to_bits()),
            clip_samples: AtomicU64::new(0),
            rec_active: AtomicBool::new(false),
            rec_frames: AtomicU64::new(0),
            rec_path: Mutex::new(None),
        }
    }

    /// エンジン開始前に全メータおよび統計を初期化します。
    pub fn reset(&self) {
        for bus in &self.buses {
            bus.reset();
        }
        self.min_gr_bits.store(1.0f32.to_bits(), Ordering::Release);
        self.clip_samples.store(0, Ordering::Release);
        self.rec_active.store(false, Ordering::Release);
        self.rec_frames.store(0, Ordering::Release);
        let mut path = self.rec_path.lock();
        *path = None;
    }

    /// 指定バス番号（`0..4`）の Peak/RMS 値を更新します。
    pub fn update_bus(&self, bus_index: usize, raw: BusLevelRaw) {
        if let Some(bus) = self.buses.get(bus_index) {
            bus.store(raw);
        }
    }

    /// マスターリミッタの最小ゲインリダクションおよびクリップ累計を更新します。
    pub fn update_limiter_and_clips(&self, chunk_min_gr: f32, added_clips: u64) {
        if chunk_min_gr.is_finite() {
            let clamped = MathF::clamp(chunk_min_gr, 1.0e-5f32, 1.0f32);
            let prev = f32::from_bits(self.min_gr_bits.load(Ordering::Acquire));
            if clamped < prev {
                self.min_gr_bits.store(clamped.to_bits(), Ordering::Release);
            }
        }
        if added_clips > 0 {
            self.clip_samples.fetch_add(added_clips, Ordering::AcqRel);
        }
    }

    /// 現在の録音状態（アクティブ・フレーム数・パス）を更新します。
    pub fn set_recording_state(&self, active: bool, frames: u64, path: Option<String>) {
        self.rec_active.store(active, Ordering::Release);
        self.rec_frames.store(frames, Ordering::Release);
        let mut guard = self.rec_path.lock();
        *guard = path;
    }

    /// 現在の録音済みフレーム数のみを高速更新します。
    pub fn set_recording_frames(&self, frames: u64) {
        self.rec_frames.store(frames, Ordering::Release);
    }

    /// 全メータ値とストリーム統計を統合したスナップショットを返します。
    pub fn snapshot(
        &self,
        output_fill_permille: u32,
        capture_fill_permille: u32,
        underrun_frames: u64,
        capture_overrun_frames: u64,
    ) -> MeterSnapshot {
        let bgm = self
            .buses
            .get(METER_BUS_BGM)
            .map(AtomicBusLevel::load)
            .unwrap_or_else(|| BusMeterSnapshot::from_raw(BusLevelRaw::zero()));
        let mic = self
            .buses
            .get(METER_BUS_MIC)
            .map(AtomicBusLevel::load)
            .unwrap_or_else(|| BusMeterSnapshot::from_raw(BusLevelRaw::zero()));
        let synth = self
            .buses
            .get(METER_BUS_SYNTH)
            .map(AtomicBusLevel::load)
            .unwrap_or_else(|| BusMeterSnapshot::from_raw(BusLevelRaw::zero()));
        let master = self
            .buses
            .get(METER_BUS_MASTER)
            .map(AtomicBusLevel::load)
            .unwrap_or_else(|| BusMeterSnapshot::from_raw(BusLevelRaw::zero()));

        let min_gr = f32::from_bits(self.min_gr_bits.load(Ordering::Acquire));
        let limiter_min_gr_db = if min_gr >= 0.99999f32 {
            0.0f32
        } else {
            linear_to_dbfs(min_gr)
        };
        let rec_path = {
            let guard = self.rec_path.lock();
            guard.clone()
        };

        MeterSnapshot {
            bgm,
            mic,
            synth,
            master,
            limiter_min_gr_db,
            clip_samples: self.clip_samples.load(Ordering::Acquire),
            output_fill_pct: (output_fill_permille as f32) / 10.0f32,
            capture_fill_pct: (capture_fill_permille as f32) / 10.0f32,
            underrun_frames,
            capture_overrun_frames,
            rec_active: self.rec_active.load(Ordering::Acquire),
            rec_frames: self.rec_frames.load(Ordering::Acquire),
            rec_path,
        }
    }
}

/// `-60 dBFS`〜`0 dBFS` を幅 20 文字の ASCII レベルバーへ変換します。
pub fn format_ascii_bar(db: f32) -> String {
    let clamped = if db.is_finite() {
        MathF::clamp(db, METER_BAR_DB_MIN, 0.0f32)
    } else {
        METER_BAR_DB_MIN
    };
    let ratio = (clamped - METER_BAR_DB_MIN) / (0.0f32 - METER_BAR_DB_MIN);
    let filled = (MathF::clamp(ratio, 0.0f32, 1.0f32) * (METER_BAR_WIDTH as f32)) as usize;
    let filled = filled.min(METER_BAR_WIDTH);
    let mut bar = String::with_capacity(METER_BAR_WIDTH * 2 + 2);
    bar.push('[');
    let mut i = 0usize;
    while i < METER_BAR_WIDTH {
        if i < filled {
            bar.push('#');
        } else {
            bar.push('·');
        }
        i = i.saturating_add(1);
    }
    bar.push(']');
    bar
}

fn format_bus_line(label: &str, bus: &BusMeterSnapshot) -> String {
    let peak = bus.peak_db();
    let rms = bus.rms_db();
    format!(
        "  {:<6} {} {:>6.1} dBFS (RMS {:>6.1} dBFS)",
        label,
        format_ascii_bar(peak),
        peak,
        rms
    )
}

/// 4 バスメータスナップショットを表示用行配列へ整形します。
pub fn format_meter_snapshot(snap: &MeterSnapshot) -> Vec<String> {
    let mut lines = Vec::with_capacity(7);
    lines.push(format_bus_line("BGM", &snap.bgm));
    lines.push(format_bus_line("MIC", &snap.mic));
    lines.push(format_bus_line("SYNTH", &snap.synth));
    lines.push(format_bus_line("MASTER", &snap.master));
    lines.push(format!(
        "  STAT   limiter_min_gr={:.2} dB / clip={} samples / out_fill={:.1}% / cap_fill={:.1}%",
        snap.limiter_min_gr_db, snap.clip_samples, snap.output_fill_pct, snap.capture_fill_pct
    ));
    let rec_str = if snap.rec_active {
        let p = snap.rec_path.as_deref().unwrap_or("-");
        format!("録音中 ({p}, {} frames)", snap.rec_frames)
    } else if let Some(p) = snap.rec_path.as_deref() {
        format!("停止中 (直近: {p}, {} frames)", snap.rec_frames)
    } else {
        String::from("停止中")
    };
    lines.push(format!(
        "  IO     underrun={} frames / cap_overrun={} frames / rec={rec_str}",
        snap.underrun_frames, snap.capture_overrun_frames
    ));
    lines
}
