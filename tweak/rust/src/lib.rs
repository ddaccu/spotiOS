//! Self-contained Equalizer APO parametric DSP engine + L/R channel swap + look-ahead limiter
//! for `SpotiEQ.dylib` injected into Spotify iOS.
//!
//! Supports all CoreAudio PCM layouts:
//! - Float32 planar (non-interleaved) & interleaved
//! - Int16 planar & interleaved
//! - Int24 packed or in 32-bit containers, planar & interleaved
//! - Int32 (full-scale & 8.24 fixed-point AudioUnit canonical) planar & interleaved

use std::collections::VecDeque;
use std::f64::consts::PI;
use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_float};
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::atomic::{AtomicPtr, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock};

use serde::{Deserialize, Serialize};

// MARK: - Equalizer APO Model

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FilterKind {
    Peaking,
    LowShelf,
    HighShelf,
    LowPass,
    HighPass,
    Notch,
    AllPass,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChannelTarget {
    #[default]
    Both,
    Left,
    Right,
}

impl ChannelTarget {
    fn mirrored(self) -> Self {
        match self {
            Self::Both => Self::Both,
            Self::Left => Self::Right,
            Self::Right => Self::Left,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EqBand {
    pub enabled: bool,
    pub kind: FilterKind,
    pub freq_hz: f64,
    pub gain_db: f64,
    pub q: f64,
    #[serde(default)]
    pub channel: ChannelTarget,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DspConfig {
    pub enabled: bool,
    pub swap_channels: bool,
    #[serde(default)]
    pub mono: bool,
    #[serde(default)]
    pub balance: f64,
    pub preamp_db: f64,
    #[serde(default = "default_true")]
    pub limiter_enabled: bool,
    pub bands: Vec<EqBand>,
    #[serde(default)]
    pub active_preset_name: Option<String>,
    #[serde(default)]
    pub raw_apo_text: String,
}

fn default_true() -> bool {
    true
}

impl Default for DspConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            swap_channels: false,
            mono: false,
            balance: 0.0,
            preamp_db: 0.0,
            limiter_enabled: true,
            bands: Vec::new(),
            active_preset_name: Some("Flat".to_string()),
            raw_apo_text: String::new(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SavedPreset {
    pub id: String,
    pub name: String,
    pub raw_apo_text: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ApoParseResult {
    pub preamp_db: f64,
    pub swap_channels_directive: Option<bool>,
    pub bands: Vec<EqBand>,
    pub warnings: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TweakSnapshot {
    pub dsp: DspConfig,
    pub presets: Vec<SavedPreset>,
    pub frames_processed: u64,
    pub sample_rate: u32,
    pub format_code: u32,
    pub hook_code: u32,
}

// MARK: - Equalizer APO Parser & Formatter

pub fn parse_equalizer_apo(text: &str) -> ApoParseResult {
    let mut preamp_db = 0.0f64;
    let mut swap_channels_directive: Option<bool> = None;
    let mut current_channel = ChannelTarget::Both;
    let mut bands: Vec<EqBand> = Vec::new();
    let mut warnings = Vec::new();

    for (line_idx, raw_line) in text.lines().enumerate() {
        let line = raw_line
            .trim_start_matches('\u{feff}')
            .split('#')
            .next()
            .unwrap_or("")
            .trim();
        if line.is_empty() {
            continue;
        }
        let Some((key_raw, val_raw)) = line.split_once(':') else {
            continue;
        };
        let key = key_raw.trim().to_ascii_lowercase();
        let val = val_raw.trim();

        if key == "preamp" {
            if let Some(db) = parse_leading_f64(val) {
                preamp_db += db;
            } else {
                warnings.push(format!("Line {}: invalid Preamp '{}'", line_idx + 1, val));
            }
        } else if key == "channel" {
            let tokens: Vec<String> = val
                .split_whitespace()
                .map(|t| t.to_ascii_uppercase())
                .collect();
            let has_l = tokens.iter().any(|t| t == "L" || t == "LEFT" || t == "1");
            let has_r = tokens.iter().any(|t| t == "R" || t == "RIGHT" || t == "2");
            let has_all = tokens.iter().any(|t| t == "ALL");
            current_channel = if has_all || (has_l && has_r) || (!has_l && !has_r) {
                ChannelTarget::Both
            } else if has_l {
                ChannelTarget::Left
            } else {
                ChannelTarget::Right
            };
        } else if key == "copy" {
            let norm = val.to_ascii_uppercase().replace(' ', "");
            if (norm.contains("L=R") && norm.contains("R=L"))
                || (norm.contains("1=2") && norm.contains("2=1"))
            {
                // APO runs top to bottom, but the engine always swaps before the filters.
                // Bands above this line therefore belong to the other ear.
                for band in &mut bands {
                    band.channel = band.channel.mirrored();
                }
                swap_channels_directive = Some(!swap_channels_directive.unwrap_or(false));
            } else if norm.contains("L=L") && norm.contains("R=R") {
                swap_channels_directive = Some(false);
            }
        } else if key.starts_with("filter") {
            match parse_apo_filter(val, current_channel) {
                Ok(Some(band)) => bands.push(band),
                Ok(None) => {}
                Err(msg) => warnings.push(format!("Line {}: {}", line_idx + 1, msg)),
            }
        } else if key == "graphiceq" {
            bands.extend(parse_graphic_eq(val, current_channel));
        }
    }

    ApoParseResult {
        preamp_db: preamp_db.clamp(-24.0, 24.0),
        swap_channels_directive,
        bands,
        warnings,
    }
}

fn parse_leading_f64(s: &str) -> Option<f64> {
    let token = s.split_whitespace().next()?;
    let cleaned = token.trim_end_matches(|c: char| !c.is_ascii_digit() && c != '.' && c != '-' && c != '+');
    cleaned.parse::<f64>().ok().filter(|v| v.is_finite())
}

fn parse_apo_filter(val: &str, channel: ChannelTarget) -> Result<Option<EqBand>, String> {
    let tokens: Vec<&str> = val.split_whitespace().collect();
    if tokens.is_empty() {
        return Ok(None);
    }

    let mut idx = 0;
    let enabled = match tokens[idx].to_ascii_uppercase().as_str() {
        "ON" => {
            idx += 1;
            true
        }
        "OFF" => {
            idx += 1;
            false
        }
        _ => true,
    };
    if idx >= tokens.len() {
        return Ok(None);
    }

    let kind_raw = tokens[idx].to_ascii_uppercase();
    idx += 1;
    if kind_raw == "NONE" {
        return Ok(None);
    }

    let kind = match kind_raw.as_str() {
        "PK" | "PEQ" | "PEAKING" => FilterKind::Peaking,
        "LS" | "LSC" | "LSQ" | "LOWSHELF" => FilterKind::LowShelf,
        "HS" | "HSC" | "HSQ" | "HIGHSHELF" => FilterKind::HighShelf,
        "LP" | "LPQ" | "LOWPASS" => FilterKind::LowPass,
        "HP" | "HPQ" | "HIGHPASS" => FilterKind::HighPass,
        "NO" | "NOTCH" => FilterKind::Notch,
        "AP" | "ALLPASS" => FilterKind::AllPass,
        other => return Err(format!("unsupported filter '{other}'")),
    };

    let mut freq_hz: Option<f64> = None;
    let mut gain_db = 0.0f64;
    let mut q: Option<f64> = None;
    let mut bw_oct: Option<f64> = None;

    while idx < tokens.len() {
        let tok = tokens[idx].to_ascii_uppercase();
        match tok.as_str() {
            "FC" if idx + 1 < tokens.len() => {
                freq_hz = parse_leading_f64(tokens[idx + 1]);
                idx += 2;
                if idx < tokens.len() && tokens[idx].eq_ignore_ascii_case("hz") {
                    idx += 1;
                }
                continue;
            }
            "GAIN" if idx + 1 < tokens.len() => {
                if let Some(g) = parse_leading_f64(tokens[idx + 1]) {
                    gain_db = g;
                }
                idx += 2;
                if idx < tokens.len() && tokens[idx].eq_ignore_ascii_case("db") {
                    idx += 1;
                }
                continue;
            }
            "Q" if idx + 1 < tokens.len() => {
                q = parse_leading_f64(tokens[idx + 1]);
                idx += 2;
                continue;
            }
            "BW" if idx + 1 < tokens.len() => {
                if idx + 2 < tokens.len() && tokens[idx + 1].eq_ignore_ascii_case("oct") {
                    bw_oct = parse_leading_f64(tokens[idx + 2]);
                    idx += 3;
                } else {
                    bw_oct = parse_leading_f64(tokens[idx + 1]);
                    idx += 2;
                }
                continue;
            }
            _ => {}
        }
        idx += 1;
    }

    let freq_hz = freq_hz
        .ok_or_else(|| format!("missing Fc in '{val}'"))?
        .clamp(10.0, 20_000.0);

    let resolved_q = if let Some(q_val) = q {
        q_val
    } else if let Some(bw) = bw_oct.filter(|b| *b > 0.0) {
        let two_pow = 2.0f64.powf(bw);
        two_pow.sqrt() / (two_pow - 1.0)
    } else {
        match kind {
            FilterKind::LowShelf | FilterKind::HighShelf | FilterKind::LowPass | FilterKind::HighPass => {
                std::f64::consts::FRAC_1_SQRT_2
            }
            _ => 1.41,
        }
    }
    .clamp(0.1, 30.0);

    Ok(Some(EqBand {
        enabled,
        kind,
        freq_hz,
        gain_db: gain_db.clamp(-30.0, 30.0),
        q: resolved_q,
        channel,
    }))
}

const GRAPHIC_EQ_BANDS: usize = 31;
/// Filters are fitted at the rate Spotify streams in.
const GRAPHIC_EQ_FIT_RATE: f64 = 44_100.0;

/// Level of the curve at `hz`: straight lines over log frequency, flat beyond the ends.
fn interpolate_graphic_eq(points: &[(f64, f64)], hz: f64) -> f64 {
    let after = points.partition_point(|p| p.0 <= hz);
    if after == 0 {
        return points[0].1;
    }
    if after == points.len() {
        return points[after - 1].1;
    }
    let (f0, g0) = points[after - 1];
    let (f1, g1) = points[after];
    g0 + (g1 - g0) * (hz / f0).ln() / (f1 / f0).ln()
}

/// Solves `a * x = b` (Gaussian elimination with partial pivoting); `b` is the last column.
fn solve_linear(mut a: Vec<Vec<f64>>) -> Option<Vec<f64>> {
    let n = a.len();
    for col in 0..n {
        let pivot = (col..n).max_by(|&i, &j| a[i][col].abs().total_cmp(&a[j][col].abs()))?;
        a.swap(col, pivot);
        if a[col][col].abs() < 1e-12 {
            return None;
        }
        for row in col + 1..n {
            let factor = a[row][col] / a[col][col];
            for k in col..=n {
                a[row][k] -= factor * a[col][k];
            }
        }
    }
    let mut x = vec![0.0; n];
    for row in (0..n).rev() {
        let known: f64 = (row + 1..n).map(|k| a[row][k] * x[k]).sum();
        x[row] = (a[row][n] - known) / a[row][row];
    }
    Some(x)
}

/// Converts a GraphicEQ curve into parametric bands. Neighbouring bands overlap, so their
/// gains are fitted together (Gauss-Newton) until the sum of all bands follows the curve.
fn parse_graphic_eq(val: &str, channel: ChannelTarget) -> Vec<EqBand> {
    let mut points: Vec<(f64, f64)> = Vec::new();
    for part in val.split(';') {
        let mut nums = part.split_whitespace();
        if let (Some(f_s), Some(g_s)) = (nums.next(), nums.next()) {
            if let (Ok(f), Ok(g)) = (f_s.parse::<f64>(), g_s.parse::<f64>()) {
                if f.is_finite() && g.is_finite() && (10.0..=20_000.0).contains(&f) {
                    points.push((f, g.clamp(-24.0, 24.0)));
                }
            }
        }
    }
    points.sort_by(|a, b| a.0.total_cmp(&b.0));
    points.dedup_by(|a, b| a.0 == b.0);
    if points.iter().all(|p| p.1.abs() < 0.05) {
        return Vec::new();
    }

    // Peaking bands from 20 Hz to 14 kHz and a high shelf for the top.
    const TOP_HZ: f64 = 14_000.0;
    const RIDGE: f64 = 0.02;
    let peaks = GRAPHIC_EQ_BANDS - 1;
    let mut bands: Vec<EqBand> = (0..GRAPHIC_EQ_BANDS)
        .map(|i| {
            let is_shelf = i == peaks;
            let step = i.min(peaks - 1) as f64 / (peaks - 1) as f64;
            EqBand {
                enabled: true,
                kind: if is_shelf {
                    FilterKind::HighShelf
                } else {
                    FilterKind::Peaking
                },
                freq_hz: 20.0 * (TOP_HZ / 20.0).powf(step),
                gain_db: 0.0,
                q: if is_shelf { 0.71 } else { 1.8 },
                channel,
            }
        })
        .collect();

    let grid: Vec<f64> = (0..=120)
        .map(|i| 20.0 * 1000f64.powf(f64::from(i) / 120.0))
        .collect();
    let response = |band: &EqBand, gain_db: f64| -> Vec<f64> {
        let band = EqBand {
            gain_db,
            ..band.clone()
        };
        match Biquad::from_band(&band, GRAPHIC_EQ_FIT_RATE) {
            Some(f) => grid
                .iter()
                .map(|&hz| f.gain_db_at(hz, GRAPHIC_EQ_FIT_RATE))
                .collect(),
            None => vec![0.0; grid.len()],
        }
    };

    for _ in 0..8 {
        let mut error: Vec<f64> = grid
            .iter()
            .map(|&hz| interpolate_graphic_eq(&points, hz))
            .collect();
        for band in &bands {
            for (e, db) in error.iter_mut().zip(response(band, band.gain_db)) {
                *e -= db;
            }
        }
        let slopes: Vec<Vec<f64>> = bands
            .iter()
            .map(|band| {
                let up = response(band, band.gain_db + 0.5);
                let down = response(band, band.gain_db - 0.5);
                up.iter().zip(down).map(|(u, d)| u - d).collect()
            })
            .collect();
        let dot = |a: &[f64], b: &[f64]| -> f64 { a.iter().zip(b).map(|(x, y)| x * y).sum() };
        let system: Vec<Vec<f64>> = (0..bands.len())
            .map(|i| {
                let mut row: Vec<f64> = slopes.iter().map(|s| dot(&slopes[i], s)).collect();
                row[i] += RIDGE;
                row.push(dot(&slopes[i], &error) - RIDGE * bands[i].gain_db);
                row
            })
            .collect();
        let Some(step) = solve_linear(system) else {
            break;
        };
        for (band, change) in bands.iter_mut().zip(step) {
            band.gain_db = (band.gain_db + change).clamp(-30.0, 30.0);
        }
    }

    bands.retain(|band| band.gain_db.abs() >= 0.05);
    bands
}

pub fn format_equalizer_apo(config: &DspConfig) -> String {
    let mut out = String::new();
    out.push_str(&format!("Preamp: {:.2} dB\n", config.preamp_db));
    if config.swap_channels {
        out.push_str("Copy: L=R R=L\n");
    }
    let mut last_ch = ChannelTarget::Both;
    for (i, band) in config.bands.iter().enumerate() {
        if band.channel != last_ch {
            match band.channel {
                ChannelTarget::Both => out.push_str("Channel: all\n"),
                ChannelTarget::Left => out.push_str("Channel: L\n"),
                ChannelTarget::Right => out.push_str("Channel: R\n"),
            }
            last_ch = band.channel;
        }
        let state = if band.enabled { "ON" } else { "OFF" };
        let kind = match band.kind {
            FilterKind::Peaking => "PK",
            FilterKind::LowShelf => "LSC",
            FilterKind::HighShelf => "HSC",
            FilterKind::LowPass => "LPQ",
            FilterKind::HighPass => "HPQ",
            FilterKind::Notch => "NO",
            FilterKind::AllPass => "AP",
        };
        out.push_str(&format!(
            "Filter {}: {} {} Fc {:.1} Hz Gain {:.2} dB Q {:.2}\n",
            i + 1,
            state,
            kind,
            band.freq_hz,
            band.gain_db,
            band.q
        ));
    }
    out
}

// MARK: - Biquad + Limiter

#[derive(Clone, Copy, Debug)]
struct Biquad {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
    z1: f64,
    z2: f64,
}

impl Biquad {
    fn from_band(band: &EqBand, sample_rate: f64) -> Option<Self> {
        if !band.enabled {
            return None;
        }
        let nyquist = sample_rate * 0.495;
        let fc = band.freq_hz.clamp(10.0, nyquist);
        let q = band.q.clamp(0.1, 30.0);
        let gain_db = band.gain_db.clamp(-30.0, 30.0);

        if matches!(
            band.kind,
            FilterKind::Peaking | FilterKind::LowShelf | FilterKind::HighShelf
        ) && gain_db.abs() < 0.01
        {
            return None;
        }

        let w0 = 2.0 * PI * fc / sample_rate;
        let cos_w0 = w0.cos();
        let sin_w0 = w0.sin();
        let alpha = sin_w0 / (2.0 * q);
        let a = 10f64.powf(gain_db / 40.0);

        let (b0, b1, b2, a0, a1, a2) = match band.kind {
            FilterKind::Peaking => (
                1.0 + alpha * a,
                -2.0 * cos_w0,
                1.0 - alpha * a,
                1.0 + alpha / a,
                -2.0 * cos_w0,
                1.0 - alpha / a,
            ),
            FilterKind::LowShelf => {
                let s = 2.0 * a.sqrt() * alpha;
                (
                    a * ((a + 1.0) - (a - 1.0) * cos_w0 + s),
                    2.0 * a * ((a - 1.0) - (a + 1.0) * cos_w0),
                    a * ((a + 1.0) - (a - 1.0) * cos_w0 - s),
                    (a + 1.0) + (a - 1.0) * cos_w0 + s,
                    -2.0 * ((a - 1.0) + (a + 1.0) * cos_w0),
                    (a + 1.0) + (a - 1.0) * cos_w0 - s,
                )
            }
            FilterKind::HighShelf => {
                let s = 2.0 * a.sqrt() * alpha;
                (
                    a * ((a + 1.0) + (a - 1.0) * cos_w0 + s),
                    -2.0 * a * ((a - 1.0) + (a + 1.0) * cos_w0),
                    a * ((a + 1.0) + (a - 1.0) * cos_w0 - s),
                    (a + 1.0) - (a - 1.0) * cos_w0 + s,
                    2.0 * ((a - 1.0) - (a + 1.0) * cos_w0),
                    (a + 1.0) - (a - 1.0) * cos_w0 - s,
                )
            }
            FilterKind::LowPass => (
                (1.0 - cos_w0) * 0.5,
                1.0 - cos_w0,
                (1.0 - cos_w0) * 0.5,
                1.0 + alpha,
                -2.0 * cos_w0,
                1.0 - alpha,
            ),
            FilterKind::HighPass => (
                (1.0 + cos_w0) * 0.5,
                -(1.0 + cos_w0),
                (1.0 + cos_w0) * 0.5,
                1.0 + alpha,
                -2.0 * cos_w0,
                1.0 - alpha,
            ),
            FilterKind::Notch => (
                1.0,
                -2.0 * cos_w0,
                1.0,
                1.0 + alpha,
                -2.0 * cos_w0,
                1.0 - alpha,
            ),
            FilterKind::AllPass => (
                1.0 - alpha,
                -2.0 * cos_w0,
                1.0 + alpha,
                1.0 + alpha,
                -2.0 * cos_w0,
                1.0 - alpha,
            ),
        };

        if !a0.is_finite() || a0.abs() < 1e-12 {
            return None;
        }
        Some(Self {
            b0: b0 / a0,
            b1: b1 / a0,
            b2: b2 / a0,
            a1: a1 / a0,
            a2: a2 / a0,
            z1: 0.0,
            z2: 0.0,
        })
    }

    #[inline]
    fn process_sample(&mut self, x: f64) -> f64 {
        let y = self.b0 * x + self.z1;
        self.z1 = self.b1 * x - self.a1 * y + self.z2;
        self.z2 = self.b2 * x - self.a2 * y;
        y
    }

    fn gain_db_at(&self, hz: f64, sample_rate: f64) -> f64 {
        let w = 2.0 * PI * hz / sample_rate;
        let cos_w = w.cos();
        let sin_w = w.sin();
        let cos_2w = (2.0 * w).cos();
        let sin_2w = (2.0 * w).sin();
        let num_re = self.b0 + self.b1 * cos_w + self.b2 * cos_2w;
        let num_im = -self.b1 * sin_w - self.b2 * sin_2w;
        let den_re = 1.0 + self.a1 * cos_w + self.a2 * cos_2w;
        let den_im = -self.a1 * sin_w - self.a2 * sin_2w;
        let num_sq = num_re * num_re + num_im * num_im;
        let den_sq = (den_re * den_re + den_im * den_im).max(1e-24);
        10.0 * (num_sq / den_sq).max(1e-24).log10()
    }

    /// Same frequency response, so the running state can be carried over.
    fn same_response(&self, other: &Self) -> bool {
        self.b0 == other.b0
            && self.b1 == other.b1
            && self.b2 == other.b2
            && self.a1 == other.a1
            && self.a2 == other.a2
    }
}

/// Highest sample rate the engine accepts; buffers are allocated for it up front so that
/// a rate change on the audio thread never allocates.
const MAX_SAMPLE_RATE: f64 = 384_000.0;
const LOOKAHEAD_SECONDS: f64 = 0.006;
const RELEASE_MS: f64 = 90.0;
/// Peaks never leave the limiter above this level; anything below it passes unchanged.
const CEILING_DB: f64 = -0.3;

fn from_db(db: f64) -> f64 {
    10f64.powf(db / 20.0)
}

/// Look-ahead peak limiter. The gain is the moving average of a peak-held envelope over the
/// look-ahead window, so it is already low enough when a peak comes out of the delay line.
struct Limiter {
    ceiling: f64,
    release: f64,
    /// Look-ahead in frames + 1: length of the delay, hold and averaging windows.
    window: usize,
    delay: Vec<[f64; 2]>,
    envelope: Vec<f64>,
    envelope_sum: f64,
    /// How many entries of `envelope` are below 1.0.
    reduced: usize,
    /// Increasing gains still inside the window (sliding minimum).
    held: VecDeque<(u64, f64)>,
    current: f64,
    index: usize,
    frame: u64,
}

impl Limiter {
    fn window_for(sample_rate: f64) -> usize {
        ((LOOKAHEAD_SECONDS * sample_rate).round() as usize).max(1) + 1
    }

    fn new(sample_rate: f64) -> Self {
        let capacity = Self::window_for(MAX_SAMPLE_RATE);
        let mut limiter = Self {
            ceiling: from_db(CEILING_DB),
            release: 0.0,
            window: 0,
            delay: Vec::with_capacity(capacity),
            envelope: Vec::with_capacity(capacity),
            envelope_sum: 0.0,
            reduced: 0,
            held: VecDeque::with_capacity(capacity + 1),
            current: 1.0,
            index: 0,
            frame: 0,
        };
        limiter.configure(sample_rate);
        limiter
    }

    /// Resets the limiter for a sample rate without allocating.
    fn configure(&mut self, sample_rate: f64) {
        self.window = Self::window_for(sample_rate);
        self.release = 1.0 - (-1.0 / (RELEASE_MS / 1000.0 * sample_rate)).exp();
        self.delay.clear();
        self.delay.resize(self.window, [0.0; 2]);
        self.envelope.clear();
        self.envelope.resize(self.window, 1.0);
        self.envelope_sum = self.window as f64;
        self.reduced = 0;
        self.held.clear();
        self.current = 1.0;
        self.index = 0;
        self.frame = 0;
    }

    fn latency(&self) -> usize {
        self.window - 1
    }

    #[inline]
    fn process_frame(&mut self, l: f64, r: f64) -> (f64, f64) {
        let peak = l.abs().max(r.abs());
        let needed = if peak > self.ceiling {
            self.ceiling / peak
        } else {
            1.0
        };

        while self.held.back().map_or(false, |&(_, gain)| gain >= needed) {
            self.held.pop_back();
        }
        self.held.push_back((self.frame, needed));
        if self
            .held
            .front()
            .map_or(false, |&(at, _)| at + self.window as u64 <= self.frame)
        {
            self.held.pop_front();
        }
        let hold = self.held.front().map_or(1.0, |&(_, gain)| gain);

        if hold < self.current {
            self.current = hold;
        } else {
            let released = self.current + (hold - self.current) * self.release;
            self.current = if hold - released < 1e-6 { hold } else { released };
        }

        let leaving = std::mem::replace(&mut self.envelope[self.index], self.current);
        self.reduced -= usize::from(leaving < 1.0);
        self.reduced += usize::from(self.current < 1.0);
        let gain = if self.reduced == 0 {
            // Exact again, whatever rounding error the running sum has collected.
            self.envelope_sum = self.window as f64;
            1.0
        } else {
            self.envelope_sum += self.current - leaving;
            (self.envelope_sum / self.window as f64).min(1.0)
        };

        self.delay[self.index] = [l, r];
        self.index += 1;
        if self.index == self.window {
            self.index = 0;
        }
        self.frame += 1;
        let due = self.delay[self.index];
        (
            (due[0] * gain).clamp(-1.0, 1.0),
            (due[1] * gain).clamp(-1.0, 1.0),
        )
    }
}

// MARK: - Live Real-Time Engine

/// One complete set of settings with its own filter and limiter state.
///
/// Built on the UI thread and handed to the audio thread through [`Mailbox`].
struct Chain {
    config: DspConfig,
    sample_rate: f64,
    preamp_linear: f64,
    gain_l: f64,
    gain_r: f64,
    filters_l: Vec<Biquad>,
    filters_r: Vec<Biquad>,
    limiter: Option<Limiter>,
    /// The settings change nothing: samples must pass bit for bit.
    transparent: bool,
    /// The settings can push samples over full scale.
    can_overshoot: bool,
    /// Link in the mailbox's list of retired chains.
    next: AtomicPtr<Chain>,
}

impl Chain {
    fn new(config: DspConfig, sample_rate: f64) -> Self {
        let balance = if config.mono || config.balance.abs() <= 1e-4 {
            0.0
        } else {
            config.balance.clamp(-1.0, 1.0)
        };
        let mut chain = Self {
            sample_rate,
            preamp_linear: from_db(config.preamp_db.clamp(-24.0, 24.0)),
            gain_l: (1.0 - balance).min(1.0),
            gain_r: (1.0 + balance).min(1.0),
            filters_l: Vec::with_capacity(config.bands.len()),
            filters_r: Vec::with_capacity(config.bands.len()),
            limiter: None,
            transparent: false,
            can_overshoot: false,
            next: AtomicPtr::new(ptr::null_mut()),
            config,
        };
        chain.rebuild_filters();

        let has_filters = !chain.filters_l.is_empty() || !chain.filters_r.is_empty();
        let eq_active = chain.config.enabled && (has_filters || chain.preamp_linear != 1.0);
        chain.can_overshoot = chain.config.enabled && (has_filters || chain.preamp_linear > 1.0);
        chain.transparent =
            !eq_active && !chain.config.swap_channels && !chain.config.mono && balance == 0.0;
        if chain.can_overshoot && chain.config.limiter_enabled {
            chain.limiter = Some(Limiter::new(sample_rate));
        }
        chain
    }

    /// Never allocates: each list holds at most one filter per band.
    fn rebuild_filters(&mut self) {
        self.filters_l.clear();
        self.filters_r.clear();
        for band in &self.config.bands {
            if let Some(filter) = Biquad::from_band(band, self.sample_rate) {
                if band.channel != ChannelTarget::Right {
                    self.filters_l.push(filter);
                }
                if band.channel != ChannelTarget::Left {
                    self.filters_r.push(filter);
                }
            }
        }
    }

    fn set_sample_rate(&mut self, sample_rate: f64) {
        if (sample_rate - self.sample_rate).abs() > 1.0 {
            self.sample_rate = sample_rate;
            self.rebuild_filters();
            if let Some(limiter) = &mut self.limiter {
                limiter.configure(sample_rate);
            }
        }
    }

    fn clear_state(&mut self) {
        for f in self.filters_l.iter_mut().chain(&mut self.filters_r) {
            f.z1 = 0.0;
            f.z2 = 0.0;
        }
        if let Some(limiter) = &mut self.limiter {
            limiter.configure(self.sample_rate);
        }
    }

    fn latency(&self) -> usize {
        self.limiter.as_ref().map_or(0, Limiter::latency)
    }

    /// Carries over the state of the leading filters that did not change. The first changed
    /// filter gets a different input from then on, so everything after it starts clean.
    fn adopt_state(&mut self, old: &Self) {
        if self.sample_rate != old.sample_rate
            || self.config.enabled != old.config.enabled
            || self.config.swap_channels != old.config.swap_channels
        {
            return;
        }
        for (new, old) in [
            (&mut self.filters_l, &old.filters_l),
            (&mut self.filters_r, &old.filters_r),
        ] {
            for (n, o) in new.iter_mut().zip(old) {
                if !n.same_response(o) {
                    break;
                }
                n.z1 = o.z1;
                n.z2 = o.z2;
            }
        }
    }

    #[inline]
    fn process_frame(&mut self, l: f64, r: f64) -> (f64, f64) {
        if self.transparent {
            return (l, r);
        }
        // A single NaN would otherwise stay in the filters forever.
        let mut l = if l.is_finite() { l } else { 0.0 };
        let mut r = if r.is_finite() { r } else { 0.0 };

        // The swap comes first, so a band for "L" is heard on the left.
        if self.config.swap_channels {
            std::mem::swap(&mut l, &mut r);
        }
        if self.config.enabled {
            for f in &mut self.filters_l {
                l = f.process_sample(l);
            }
            for f in &mut self.filters_r {
                r = f.process_sample(r);
            }
            // After the filters, so their state does not depend on the preamp.
            l *= self.preamp_linear;
            r *= self.preamp_linear;
        }
        if self.config.mono {
            let m = 0.5 * (l + r);
            l = m;
            r = m;
        } else {
            l *= self.gain_l;
            r *= self.gain_r;
        }

        if let Some(limiter) = &mut self.limiter {
            limiter.process_frame(l, r)
        } else if self.can_overshoot {
            (l.clamp(-1.0, 1.0), r.clamp(-1.0, 1.0))
        } else {
            (l, r)
        }
    }
}

/// Hands chains between the UI and the audio thread without locks, so the audio thread
/// never waits for the UI, never skips a buffer because of it, and never frees memory.
struct Mailbox {
    /// Newest settings the audio thread has not picked up yet.
    pending: AtomicPtr<Chain>,
    /// Chains the audio thread is done with; the UI thread frees them.
    retired: AtomicPtr<Chain>,
}

impl Mailbox {
    const fn new() -> Self {
        Self {
            pending: AtomicPtr::new(ptr::null_mut()),
            retired: AtomicPtr::new(ptr::null_mut()),
        }
    }

    /// UI thread: publish new settings, replacing any that were not picked up.
    fn post(&self, chain: Box<Chain>) {
        let unused = self.pending.swap(Box::into_raw(chain), Ordering::AcqRel);
        if !unused.is_null() {
            // SAFETY: a non-null `pending` came from Box::into_raw, and the swap made us its only owner.
            drop(unsafe { Box::from_raw(unused) });
        }
        self.free_retired();
    }

    /// Audio thread: take the newest settings, if any.
    fn take(&self) -> Option<Box<Chain>> {
        let chain = self.pending.swap(ptr::null_mut(), Ordering::AcqRel);
        // SAFETY: as in `post`.
        (!chain.is_null()).then(|| unsafe { Box::from_raw(chain) })
    }

    /// Audio thread: give a chain back to be freed.
    fn retire(&self, chain: Box<Chain>) {
        let chain = Box::into_raw(chain);
        let mut head = self.retired.load(Ordering::Relaxed);
        loop {
            // SAFETY: we own `chain` until the exchange below succeeds.
            unsafe { (*chain).next.store(head, Ordering::Relaxed) };
            match self.retired.compare_exchange_weak(
                head,
                chain,
                Ordering::Release,
                Ordering::Relaxed,
            ) {
                Ok(_) => return,
                Err(current) => head = current,
            }
        }
    }

    /// UI thread: free the chains the audio thread has given back.
    fn free_retired(&self) {
        let mut chain = self.retired.swap(ptr::null_mut(), Ordering::Acquire);
        while !chain.is_null() {
            // SAFETY: the swap detached the whole list, so we are its only owner.
            let owned = unsafe { Box::from_raw(chain) };
            chain = owned.next.load(Ordering::Relaxed);
        }
    }
}

impl Drop for Mailbox {
    fn drop(&mut self) {
        drop(self.take());
        self.free_retired();
    }
}

const FADE_SECONDS: f64 = 0.030;

/// Crossfade from the previous settings to the current ones.
struct Fade {
    old: Box<Chain>,
    position: usize,
    /// Frames to wait until the new chain's look-ahead delay is filled.
    hold: usize,
    length: usize,
}

impl Fade {
    fn new_weight(&self) -> f64 {
        let t = self.position.saturating_sub(self.hold) as f64 / self.length as f64;
        t * t * (3.0 - 2.0 * t)
    }
}

/// Audio-thread side of the engine.
struct LiveDsp {
    current: Option<Box<Chain>>,
    fade: Option<Fade>,
}

impl LiveDsp {
    const fn new() -> Self {
        Self {
            current: None,
            fade: None,
        }
    }

    /// Forgets the previous stream, so that a new one starts clean and with the newest settings.
    fn restart(&mut self, mailbox: &Mailbox) {
        if let Some(fade) = self.fade.take() {
            mailbox.retire(fade.old);
        }
        if let Some(next) = mailbox.take() {
            if let Some(old) = self.current.replace(next) {
                mailbox.retire(old);
            }
        } else if let Some(chain) = &mut self.current {
            chain.clear_state();
        }
    }

    /// Picks up new settings and follows the stream's sample rate. Call once per buffer.
    fn begin_block(&mut self, sample_rate: f64, mailbox: &Mailbox) {
        // Settings that arrive during a fade wait for its end; only the newest are kept.
        if self.fade.is_none() {
            if let Some(mut next) = mailbox.take() {
                if let Some(old) = self.current.take() {
                    next.set_sample_rate(old.sample_rate);
                    if next.transparent && old.transparent {
                        mailbox.retire(old);
                    } else {
                        next.adopt_state(&old);
                        self.fade = Some(Fade {
                            position: 0,
                            hold: next.latency(),
                            length: ((FADE_SECONDS * next.sample_rate) as usize).max(1),
                            old,
                        });
                    }
                }
                self.current = Some(next);
            }
        }

        if (8_000.0..=MAX_SAMPLE_RATE).contains(&sample_rate) {
            if let Some(chain) = &mut self.current {
                chain.set_sample_rate(sample_rate);
            }
            if let Some(fade) = &mut self.fade {
                fade.old.set_sample_rate(sample_rate);
            }
        }
    }

    fn is_transparent(&self) -> bool {
        self.fade.is_none() && self.current.as_ref().map_or(true, |c| c.transparent)
    }

    #[inline]
    fn process_frame(&mut self, l: f64, r: f64, mailbox: &Mailbox) -> (f64, f64) {
        let Some(current) = &mut self.current else {
            return (l, r);
        };
        let new = current.process_frame(l, r);
        let Some(fade) = &mut self.fade else {
            return new;
        };
        let old = fade.old.process_frame(l, r);
        let weight = fade.new_weight();
        fade.position += 1;
        if fade.position >= fade.hold + fade.length {
            if let Some(done) = self.fade.take() {
                mailbox.retire(done.old);
            }
        }
        (
            old.0 + (new.0 - old.0) * weight,
            old.1 + (new.1 - old.1) * weight,
        )
    }
}

/// How many audio streams can play at the same time with their own filter state.
const STREAMS: usize = 4;

/// Filter and limiter state of one audio stream. Streams must never share it: mixing two
/// signals in the same filters and delay line distorts both.
struct Stream {
    /// Audio unit or queue that owns this state; changed only while `dsp` is locked.
    id: AtomicUsize,
    last_used: AtomicU64,
    mailbox: Mailbox,
    /// Only audio threads lock this.
    dsp: Mutex<LiveDsp>,
}

impl Stream {
    const fn new() -> Self {
        Self {
            id: AtomicUsize::new(0),
            last_used: AtomicU64::new(0),
            mailbox: Mailbox::new(),
            dsp: Mutex::new(LiveDsp::new()),
        }
    }
}

struct GlobalState {
    data_dir: Mutex<Option<PathBuf>>,
    /// The settings as the UI sees them. The audio thread never touches this lock.
    config: Mutex<DspConfig>,
    streams: [Stream; STREAMS],
    /// Counts processed buffers, to find the stream that has been idle the longest.
    clock: AtomicU64,
    presets: Mutex<Vec<SavedPreset>>,
    frames_processed: AtomicU64,
    sample_rate: AtomicU32,
    format_code: AtomicU32,
    hook_code: AtomicU32,
}

static STATE: OnceLock<GlobalState> = OnceLock::new();

fn state() -> &'static GlobalState {
    STATE.get_or_init(|| GlobalState {
        data_dir: Mutex::new(None),
        config: Mutex::new(DspConfig::default()),
        streams: [const { Stream::new() }; STREAMS],
        clock: AtomicU64::new(0),
        presets: Mutex::new(default_presets()),
        frames_processed: AtomicU64::new(0),
        sample_rate: AtomicU32::new(44_100),
        format_code: AtomicU32::new(0),
        hook_code: AtomicU32::new(0),
    })
}

/// Changes the settings and sends them to the audio thread; returns the new settings.
fn update_config(change: impl FnOnce(&mut DspConfig)) -> DspConfig {
    let st = state();
    let mut config = st.config.lock().unwrap_or_else(|p| p.into_inner());
    change(&mut config);
    let sample_rate = f64::from(st.sample_rate.load(Ordering::Relaxed));
    // Posted under the lock, so the settings arrive in the order they were made.
    for stream in &st.streams {
        stream
            .mailbox
            .post(Box::new(Chain::new(config.clone(), sample_rate)));
    }
    config.clone()
}

fn load_json<T: serde::de::DeserializeOwned>(path: &Path) -> Option<T> {
    let text = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).ok()
}

fn save_json<T: Serialize>(path: &Path, value: &T) {
    if let Ok(text) = serde_json::to_string_pretty(value) {
        let tmp = path.with_extension("tmp");
        if std::fs::write(&tmp, text).is_ok() {
            let _ = std::fs::rename(&tmp, path);
        }
    }
}

fn default_presets() -> Vec<SavedPreset> {
    vec![
        SavedPreset {
            id: "flat".into(),
            name: "Flat (Без обработки)".into(),
            raw_apo_text: "Preamp: 0.0 dB\n".into(),
        },
        SavedPreset {
            id: "harman-bass".into(),
            name: "Harman Bass Boost".into(),
            raw_apo_text: concat!(
                "Preamp: -4.5 dB\n",
                "Filter 1: ON LSC Fc 105 Hz Gain 4.5 dB Q 0.71\n",
                "Filter 2: ON PK Fc 250 Hz Gain -1.5 dB Q 1.20\n",
                "Filter 3: ON HSC Fc 8000 Hz Gain 1.5 dB Q 0.71\n",
            )
            .into(),
        },
        SavedPreset {
            id: "vocal".into(),
            name: "Vocal & Detail".into(),
            raw_apo_text: concat!(
                "Preamp: -3.0 dB\n",
                "Filter 1: ON PK Fc 180 Hz Gain -2.0 dB Q 1.00\n",
                "Filter 2: ON PK Fc 2800 Hz Gain 2.8 dB Q 1.41\n",
                "Filter 3: ON HSC Fc 10000 Hz Gain 2.0 dB Q 0.71\n",
            )
            .into(),
        },
    ]
}

// MARK: - C-FFI Audio Processing Entry Points (Called on CoreAudio real-time thread)

fn record_stats(frames: usize, sample_rate: f64, format_code: u32, hook_code: u32) {
    let st = state();
    st.frames_processed.fetch_add(frames as u64, Ordering::Relaxed);
    if sample_rate.is_finite() && sample_rate >= 8_000.0 {
        st.sample_rate.store(sample_rate.round() as u32, Ordering::Relaxed);
    }
    st.format_code.store(format_code, Ordering::Relaxed);
    st.hook_code.store(hook_code, Ordering::Relaxed);
}

/// Locks the state that belongs to `id`; a new stream takes over the one idle the longest.
fn lock_stream(id: usize) -> Option<(MutexGuard<'static, LiveDsp>, &'static Mailbox)> {
    let st = state();
    let known = st.streams.iter().find(|s| s.id.load(Ordering::Acquire) == id);
    let stream = known.or_else(|| {
        st.streams
            .iter()
            .min_by_key(|s| s.last_used.load(Ordering::Relaxed))
    })?;
    // Fails only if another audio thread is taking over the same state right now.
    let mut dsp = stream.dsp.try_lock().ok()?;
    if stream.id.load(Ordering::Relaxed) != id {
        dsp.restart(&stream.mailbox);
        stream.id.store(id, Ordering::Release);
    }
    let now = st.clock.fetch_add(1, Ordering::Relaxed) + 1;
    stream.last_used.store(now, Ordering::Relaxed);
    Some((dsp, &stream.mailbox))
}

/// Runs the engine over one buffer. `load` reads frame `i` as full-scale ±1.0, `store` writes it back.
fn process_frames(
    frames: usize,
    sample_rate: f64,
    format_code: u32,
    stream_id: usize,
    hook_code: u32,
    load: impl Fn(usize) -> (f64, f64),
    store: impl Fn(usize, f64, f64),
) {
    record_stats(frames, sample_rate, format_code, hook_code);
    let Some((mut dsp, mailbox)) = lock_stream(stream_id) else {
        return;
    };
    dsp.begin_block(sample_rate, mailbox);
    if dsp.is_transparent() {
        return;
    }
    for i in 0..frames {
        let (l, r) = load(i);
        let (l, r) = dsp.process_frame(l, r, mailbox);
        store(i, l, r);
    }
}

/// Process planar (non-interleaved) Float32 stereo buffers in-place.
#[no_mangle]
pub unsafe extern "C" fn spotieq_process_f32_planar(
    left_ptr: *mut c_float,
    right_ptr: *mut c_float,
    frame_count: usize,
    sample_rate: f64,
    stream_id: usize,
    hook_code: u32,
) {
    if left_ptr.is_null() || right_ptr.is_null() || frame_count == 0 {
        return;
    }
    process_frames(
        frame_count,
        sample_rate,
        1,
        stream_id,
        hook_code,
        |i| unsafe { (f64::from(*left_ptr.add(i)), f64::from(*right_ptr.add(i))) },
        |i, l, r| unsafe {
            *left_ptr.add(i) = l as f32;
            *right_ptr.add(i) = r as f32;
        },
    );
}

/// Process interleaved Float32 stereo buffer in-place.
#[no_mangle]
pub unsafe extern "C" fn spotieq_process_f32_interleaved(
    ptr: *mut c_float,
    frame_count: usize,
    sample_rate: f64,
    stream_id: usize,
    hook_code: u32,
) {
    if ptr.is_null() || frame_count == 0 {
        return;
    }
    process_frames(
        frame_count,
        sample_rate,
        2,
        stream_id,
        hook_code,
        |i| unsafe { (f64::from(*ptr.add(2 * i)), f64::from(*ptr.add(2 * i + 1))) },
        |i, l, r| unsafe {
            *ptr.add(2 * i) = l as f32;
            *ptr.add(2 * i + 1) = r as f32;
        },
    );
}

const I16_SCALE: f64 = 32_768.0;

// Reading and writing use the same scale, so untouched samples survive the round trip.
// The float-to-int `as` casts below saturate, which takes care of +1.0.
fn to_i16(x: f64) -> i16 {
    (x * I16_SCALE).round() as i16
}

/// Process interleaved Int16 stereo buffer in-place.
#[no_mangle]
pub unsafe extern "C" fn spotieq_process_i16_interleaved(
    ptr: *mut i16,
    frame_count: usize,
    sample_rate: f64,
    stream_id: usize,
    hook_code: u32,
) {
    if ptr.is_null() || frame_count == 0 {
        return;
    }
    process_frames(
        frame_count,
        sample_rate,
        3,
        stream_id,
        hook_code,
        |i| unsafe {
            (
                f64::from(*ptr.add(2 * i)) / I16_SCALE,
                f64::from(*ptr.add(2 * i + 1)) / I16_SCALE,
            )
        },
        |i, l, r| unsafe {
            *ptr.add(2 * i) = to_i16(l);
            *ptr.add(2 * i + 1) = to_i16(r);
        },
    );
}

/// Process planar Int16 stereo buffers in-place.
#[no_mangle]
pub unsafe extern "C" fn spotieq_process_i16_planar(
    left_ptr: *mut i16,
    right_ptr: *mut i16,
    frame_count: usize,
    sample_rate: f64,
    stream_id: usize,
    hook_code: u32,
) {
    if left_ptr.is_null() || right_ptr.is_null() || frame_count == 0 {
        return;
    }
    process_frames(
        frame_count,
        sample_rate,
        4,
        stream_id,
        hook_code,
        |i| unsafe {
            (
                f64::from(*left_ptr.add(i)) / I16_SCALE,
                f64::from(*right_ptr.add(i)) / I16_SCALE,
            )
        },
        |i, l, r| unsafe {
            *left_ptr.add(i) = to_i16(l);
            *right_ptr.add(i) = to_i16(r);
        },
    );
}

/// Value of 1.0 in an Int32 stream: full scale, or `frac_bits` fraction bits (24 for 8.24).
fn i32_scale(frac_bits: u32) -> f64 {
    if frac_bits > 0 && frac_bits <= 30 {
        (1u64 << frac_bits) as f64
    } else {
        2_147_483_648.0
    }
}

/// Process planar Int32 (full-scale or fixed-point) stereo buffers in-place.
/// `frac_bits`: 0 for full-scale Int32 (also 24-in-32 left-aligned), 24 for Apple 8.24 fixed-point.
#[no_mangle]
pub unsafe extern "C" fn spotieq_process_i32_planar(
    left_ptr: *mut i32,
    right_ptr: *mut i32,
    frame_count: usize,
    sample_rate: f64,
    frac_bits: u32,
    stream_id: usize,
    hook_code: u32,
) {
    if left_ptr.is_null() || right_ptr.is_null() || frame_count == 0 {
        return;
    }
    let scale = i32_scale(frac_bits);
    process_frames(
        frame_count,
        sample_rate,
        5,
        stream_id,
        hook_code,
        |i| unsafe {
            (
                f64::from(*left_ptr.add(i)) / scale,
                f64::from(*right_ptr.add(i)) / scale,
            )
        },
        |i, l, r| unsafe {
            *left_ptr.add(i) = (l * scale).round() as i32;
            *right_ptr.add(i) = (r * scale).round() as i32;
        },
    );
}

/// Process interleaved Int32 (full-scale or fixed-point) stereo buffer in-place.
#[no_mangle]
pub unsafe extern "C" fn spotieq_process_i32_interleaved(
    ptr: *mut i32,
    frame_count: usize,
    sample_rate: f64,
    frac_bits: u32,
    stream_id: usize,
    hook_code: u32,
) {
    if ptr.is_null() || frame_count == 0 {
        return;
    }
    let scale = i32_scale(frac_bits);
    process_frames(
        frame_count,
        sample_rate,
        6,
        stream_id,
        hook_code,
        |i| unsafe {
            (
                f64::from(*ptr.add(2 * i)) / scale,
                f64::from(*ptr.add(2 * i + 1)) / scale,
            )
        },
        |i, l, r| unsafe {
            *ptr.add(2 * i) = (l * scale).round() as i32;
            *ptr.add(2 * i + 1) = (r * scale).round() as i32;
        },
    );
}

const I24_SCALE: f64 = 8_388_608.0;

unsafe fn load_i24(ptr: *const u8) -> f64 {
    let v = i32::from_le_bytes([0, *ptr, *ptr.add(1), *ptr.add(2)]) >> 8;
    f64::from(v) / I24_SCALE
}

unsafe fn store_i24(ptr: *mut u8, x: f64, sign_extend: bool) {
    let v = (x * I24_SCALE).round().clamp(-I24_SCALE, I24_SCALE - 1.0) as i32;
    let bytes = v.to_le_bytes();
    let count = if sign_extend { 4 } else { 3 };
    ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, count);
}

/// Process little-endian 24-bit stereo in-place, packed or in 32-bit containers.
/// `left_ptr` / `right_ptr` point at the lowest of the three sample bytes and `stride` is the
/// distance in bytes to the next frame. With `sign_extend` the byte above the sample is
/// written too (24 bits in the low part of a 32-bit container).
#[no_mangle]
pub unsafe extern "C" fn spotieq_process_i24(
    left_ptr: *mut u8,
    right_ptr: *mut u8,
    stride: usize,
    sign_extend: bool,
    frame_count: usize,
    sample_rate: f64,
    stream_id: usize,
    hook_code: u32,
) {
    if left_ptr.is_null() || right_ptr.is_null() || frame_count == 0 {
        return;
    }
    let interleaved = (right_ptr as usize).wrapping_sub(left_ptr as usize) < stride;
    process_frames(
        frame_count,
        sample_rate,
        if interleaved { 6 } else { 5 },
        stream_id,
        hook_code,
        |i| unsafe { (load_i24(left_ptr.add(i * stride)), load_i24(right_ptr.add(i * stride))) },
        |i, l, r| unsafe {
            store_i24(left_ptr.add(i * stride), l, sign_extend);
            store_i24(right_ptr.add(i * stride), r, sign_extend);
        },
    );
}

// MARK: - C-FFI Config & UI Bridge

fn to_c_string(s: String) -> *mut c_char {
    CString::new(s)
        .unwrap_or_else(|_| CString::new("{}").unwrap())
        .into_raw()
}

#[no_mangle]
pub unsafe extern "C" fn spotieq_init(data_dir_cstr: *const c_char) {
    if data_dir_cstr.is_null() {
        return;
    }
    let Ok(dir_str) = CStr::from_ptr(data_dir_cstr).to_str() else {
        return;
    };
    let dir = PathBuf::from(dir_str);
    let _ = std::fs::create_dir_all(&dir);

    let st = state();
    *st.data_dir.lock().unwrap_or_else(|p| p.into_inner()) = Some(dir.clone());

    if let Some(cfg) = load_json::<DspConfig>(&dir.join("dsp.json")) {
        update_config(|config| *config = cfg);
    }
    if let Some(presets) = load_json::<Vec<SavedPreset>>(&dir.join("presets.json")) {
        *st.presets.lock().unwrap_or_else(|p| p.into_inner()) = presets;
    }
}

#[no_mangle]
pub unsafe extern "C" fn spotieq_get_snapshot() -> *mut c_char {
    let st = state();
    for stream in &st.streams {
        stream.mailbox.free_retired();
    }
    let cfg = st.config.lock().unwrap_or_else(|p| p.into_inner()).clone();
    let presets = st.presets.lock().unwrap_or_else(|p| p.into_inner()).clone();
    let snap = TweakSnapshot {
        dsp: cfg,
        presets,
        frames_processed: st.frames_processed.load(Ordering::Relaxed),
        sample_rate: st.sample_rate.load(Ordering::Relaxed),
        format_code: st.format_code.load(Ordering::Relaxed),
        hook_code: st.hook_code.load(Ordering::Relaxed),
    };
    to_c_string(serde_json::to_string(&snap).unwrap_or_else(|_| "{}".into()))
}

fn save_config(cfg: &DspConfig) {
    let dir = state().data_dir.lock().unwrap_or_else(|p| p.into_inner()).clone();
    if let Some(dir) = dir {
        save_json(&dir.join("dsp.json"), cfg);
    }
}

#[no_mangle]
pub unsafe extern "C" fn spotieq_set_config(json_cstr: *const c_char) -> bool {
    if json_cstr.is_null() {
        return false;
    }
    let Ok(s) = CStr::from_ptr(json_cstr).to_str() else {
        return false;
    };
    let Ok(cfg) = serde_json::from_str::<DspConfig>(s) else {
        return false;
    };
    let updated_cfg = update_config(|config| *config = cfg);
    save_config(&updated_cfg);
    true
}

#[no_mangle]
pub unsafe extern "C" fn spotieq_apply_apo_text(
    name_cstr: *const c_char,
    raw_text_cstr: *const c_char,
) -> *mut c_char {
    if raw_text_cstr.is_null() {
        return to_c_string("{}".into());
    }
    let raw_text = CStr::from_ptr(raw_text_cstr).to_string_lossy().into_owned();
    let name = if name_cstr.is_null() {
        None
    } else {
        let s = CStr::from_ptr(name_cstr).to_string_lossy().into_owned();
        (!s.trim().is_empty()).then_some(s)
    };

    let parsed = parse_equalizer_apo(&raw_text);
    let updated_cfg = update_config(|config| {
        config.preamp_db = parsed.preamp_db;
        config.bands = parsed.bands.clone();
        if let Some(swap) = parsed.swap_channels_directive {
            config.swap_channels = swap;
        }
        config.active_preset_name = name;
        config.raw_apo_text = raw_text;
    });
    save_config(&updated_cfg);
    to_c_string(serde_json::to_string(&parsed).unwrap_or_else(|_| "{}".into()))
}

#[no_mangle]
pub unsafe extern "C" fn spotieq_format_apo_text() -> *mut c_char {
    let cfg = state().config.lock().unwrap_or_else(|p| p.into_inner()).clone();
    to_c_string(format_equalizer_apo(&cfg))
}

#[no_mangle]
pub unsafe extern "C" fn spotieq_save_preset(
    id_cstr: *const c_char,
    name_cstr: *const c_char,
    raw_text_cstr: *const c_char,
) {
    if id_cstr.is_null() || name_cstr.is_null() || raw_text_cstr.is_null() {
        return;
    }
    let id = CStr::from_ptr(id_cstr).to_string_lossy().into_owned();
    let name = CStr::from_ptr(name_cstr).to_string_lossy().into_owned();
    let raw_apo_text = CStr::from_ptr(raw_text_cstr).to_string_lossy().into_owned();

    let st = state();
    let list_copy = {
        let mut list = st.presets.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(existing) = list.iter_mut().find(|p| p.id == id) {
            existing.name = name;
            existing.raw_apo_text = raw_apo_text;
        } else {
            list.push(SavedPreset {
                id,
                name,
                raw_apo_text,
            });
        }
        list.clone()
    };
    if let Some(dir) = st.data_dir.lock().unwrap_or_else(|p| p.into_inner()).clone() {
        save_json(&dir.join("presets.json"), &list_copy);
    }
}

#[no_mangle]
pub unsafe extern "C" fn spotieq_delete_preset(id_cstr: *const c_char) {
    if id_cstr.is_null() {
        return;
    }
    let id = CStr::from_ptr(id_cstr).to_string_lossy();
    let st = state();
    let list_copy = {
        let mut list = st.presets.lock().unwrap_or_else(|p| p.into_inner());
        list.retain(|p| p.id != id.as_ref());
        list.clone()
    };
    if let Some(dir) = st.data_dir.lock().unwrap_or_else(|p| p.into_inner()).clone() {
        save_json(&dir.join("presets.json"), &list_copy);
    }
}

#[no_mangle]
pub unsafe extern "C" fn spotieq_eval_curve(
    freqs_hz: *const f64,
    out_db: *mut f64,
    count: usize,
) {
    if freqs_hz.is_null() || out_db.is_null() || count == 0 {
        return;
    }
    let freqs = std::slice::from_raw_parts(freqs_hz, count);
    let out = std::slice::from_raw_parts_mut(out_db, count);
    let cfg = state().config.lock().unwrap_or_else(|p| p.into_inner()).clone();
    let sr = f64::from(state().sample_rate.load(Ordering::Relaxed));
    if !cfg.enabled {
        out.fill(0.0);
        return;
    }
    let filters: Vec<(ChannelTarget, Biquad)> = cfg
        .bands
        .iter()
        .filter_map(|b| Some((b.channel, Biquad::from_band(b, sr)?)))
        .collect();
    for (i, &hz) in freqs.iter().enumerate() {
        let mut db = cfg.preamp_db;
        for (channel, f) in &filters {
            db += if *channel == ChannelTarget::Both {
                f.gain_db_at(hz, sr)
            } else {
                0.5 * f.gain_db_at(hz, sr)
            };
        }
        out[i] = db;
    }
}

#[no_mangle]
pub unsafe extern "C" fn spotieq_free_string(ptr: *mut c_char) {
    if !ptr.is_null() {
        let _ = CString::from_raw(ptr);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: f64 = 44_100.0;

    fn band(kind: FilterKind, freq_hz: f64, gain_db: f64, q: f64) -> EqBand {
        EqBand {
            enabled: true,
            kind,
            freq_hz,
            gain_db,
            q,
            channel: ChannelTarget::Both,
        }
    }

    /// An engine with its own mailbox, so tests do not share the global state.
    struct Rig {
        dsp: LiveDsp,
        mailbox: Mailbox,
        sample_rate: f64,
    }

    impl Rig {
        fn new(config: DspConfig) -> Self {
            let rig = Self {
                dsp: LiveDsp::new(),
                mailbox: Mailbox::new(),
                sample_rate: SR,
            };
            rig.set(config);
            rig
        }

        fn set(&self, config: DspConfig) {
            self.mailbox.post(Box::new(Chain::new(config, SR)));
        }

        fn run(&mut self, input: &[(f64, f64)]) -> Vec<(f64, f64)> {
            let mut out = Vec::with_capacity(input.len());
            for block in input.chunks(512) {
                self.dsp.begin_block(self.sample_rate, &self.mailbox);
                for &(l, r) in block {
                    out.push(self.dsp.process_frame(l, r, &self.mailbox));
                }
            }
            out
        }
    }

    fn sine(hz: f64, level: f64, start: usize, frames: usize) -> Vec<(f64, f64)> {
        (start..start + frames)
            .map(|i| {
                let x = level * (2.0 * PI * hz * i as f64 / SR).sin();
                (x, x)
            })
            .collect()
    }

    fn largest_step(samples: &[(f64, f64)]) -> f64 {
        samples
            .windows(2)
            .map(|w| (w[1].0 - w[0].0).abs())
            .fold(0.0, f64::max)
    }

    fn peak(samples: &[(f64, f64)]) -> f64 {
        samples
            .iter()
            .map(|s| s.0.abs().max(s.1.abs()))
            .fold(0.0, f64::max)
    }

    /// The only test that uses the global state: the exported functions, format by format,
    /// and then several streams at once.
    #[test]
    fn exported_functions_bypass_exactly_and_swap_every_format() {
        let i16_all: Vec<i16> = (i16::MIN..=i16::MAX).collect();
        let i24_values = [-8_388_608i32, -8_388_607, -4_000_001, -1, 0, 1, 4_000_001, 8_388_607];
        let frames24 = i24_values.len() / 2;
        let packed24 = |swapped: bool| -> Vec<u8> {
            i24_values
                .chunks(2)
                .flat_map(|f| if swapped { [f[1], f[0]] } else { [f[0], f[1]] })
                .flat_map(|v| v.to_le_bytes()[..3].to_vec())
                .collect()
        };
        let wide24 = |swapped: bool| -> Vec<u8> {
            i24_values
                .chunks(2)
                .flat_map(|f| if swapped { [f[1], f[0]] } else { [f[0], f[1]] })
                .flat_map(|v| v.to_le_bytes().to_vec())
                .collect()
        };
        let i32_in = [i32::MIN, i32::MAX, -123_456_789, 987_654_321];
        let f32_in = [0.25f32, -0.75, 1.0, -1.0];

        for swapped in [false, true] {
            // Swapping off is the Flat preset: EQ and limiter are on but have nothing to do.
            update_config(|c| {
                *c = DspConfig {
                    swap_channels: swapped,
                    ..DspConfig::default()
                }
            });
            // Play out the crossfade from the previous settings.
            let mut warm_up = vec![0.0f32; 2 * 4096];
            unsafe {
                spotieq_process_f32_interleaved(warm_up.as_mut_ptr(), 4096, SR, 7, 1);
                spotieq_process_f32_interleaved(warm_up.as_mut_ptr(), 4096, SR, 7, 1);
            }
            let pick = |i: usize| if swapped { i ^ 1 } else { i };

            let mut a = i16_all.clone();
            unsafe { spotieq_process_i16_interleaved(a.as_mut_ptr(), a.len() / 2, SR, 7, 1) };
            assert!((0..a.len()).all(|i| a[i] == i16_all[pick(i)]));

            let mut b = packed24(false);
            let p = b.as_mut_ptr();
            unsafe { spotieq_process_i24(p, p.add(3), 6, false, frames24, SR, 7, 1) };
            assert_eq!(b, packed24(swapped));

            let mut c = wide24(false);
            let p = c.as_mut_ptr();
            unsafe { spotieq_process_i24(p, p.add(4), 8, true, frames24, SR, 7, 1) };
            assert_eq!(c, wide24(swapped));

            let mut d = i32_in;
            unsafe { spotieq_process_i32_interleaved(d.as_mut_ptr(), 2, SR, 0, 7, 1) };
            assert!((0..4).all(|i| d[i] == i32_in[pick(i)]));

            let mut e = f32_in;
            unsafe { spotieq_process_f32_interleaved(e.as_mut_ptr(), 2, SR, 7, 1) };
            assert!((0..4).all(|i| e[i] == f32_in[pick(i)]));

            // The UI holding its lock must not make the audio thread skip a buffer.
            let guard = state().config.lock().unwrap();
            let (mut l, mut r) = ([0.5f32], [-0.25f32]);
            unsafe { spotieq_process_f32_planar(l.as_mut_ptr(), r.as_mut_ptr(), 1, SR, 7, 1) };
            drop(guard);
            assert_eq!((l[0], r[0]), if swapped { (-0.25, 0.5) } else { (0.5, -0.25) });
        }

        // A second stream, even a silent one, must not leak into the first.
        update_config(|c| {
            *c = DspConfig {
                preamp_db: -6.0,
                bands: vec![band(FilterKind::Peaking, 1_000.0, 6.0, 1.0)],
                ..DspConfig::default()
            }
        });
        let play = |id: usize, others: &[usize]| -> Vec<f32> {
            let mut out = Vec::new();
            for start in (0..20_480).step_by(512) {
                let mut block: Vec<f32> = sine(440.0, 0.4, start, 512)
                    .iter()
                    .flat_map(|s| [s.0 as f32, s.1 as f32])
                    .collect();
                unsafe { spotieq_process_f32_interleaved(block.as_mut_ptr(), 512, SR, id, 1) };
                out.extend(block);
                for &other in others {
                    let mut silence = vec![0.0f32; 1024];
                    unsafe {
                        spotieq_process_f32_interleaved(silence.as_mut_ptr(), 512, SR, other, 1)
                    };
                    assert!(silence.iter().all(|&x| x == 0.0));
                }
            }
            out
        };
        // Ids 101 to 104 are new, so the stream from above is pushed out and nothing fades.
        let alone = play(101, &[]);
        let together = play(102, &[103, 104]);
        assert!(alone == together);
    }

    #[test]
    fn changing_settings_does_not_click() {
        let eq = |gain| DspConfig {
            preamp_db: -6.0,
            bands: vec![band(FilterKind::LowShelf, 105.0, gain, 0.71)],
            ..DspConfig::default()
        };
        let swap = DspConfig {
            swap_channels: true,
            ..DspConfig::default()
        };
        let input = sine(50.0, 0.25, 0, 20_000);
        let normal = largest_step(&input);
        // Different gain, EQ off, a limiter that comes and goes, swap.
        for (from, to) in [
            (eq(6.0), eq(4.0)),
            (eq(6.0), DspConfig::default()),
            (DspConfig::default(), eq(6.0)),
            (eq(6.0), swap),
        ] {
            let mut rig = Rig::new(from);
            let mut out = rig.run(&input[..10_000]);
            rig.set(to);
            out.extend(rig.run(&input[10_000..]));
            let step = largest_step(&out[8_000..]);
            assert!(step < 1.5 * normal, "step {step} vs {normal}");
        }
    }

    #[test]
    fn unchanged_filters_keep_running() {
        let config = DspConfig {
            preamp_db: -6.0,
            bands: vec![band(FilterKind::LowShelf, 105.0, 6.0, 0.71)],
            ..DspConfig::default()
        };
        let input = sine(50.0, 0.25, 0, 20_000);
        let expected = Rig::new(config.clone()).run(&input);
        let mut rig = Rig::new(config.clone());
        let mut out = rig.run(&input[..10_000]);
        rig.set(config);
        out.extend(rig.run(&input[10_000..]));
        for (a, b) in out.iter().zip(&expected) {
            assert!((a.0 - b.0).abs() < 1e-9);
        }
    }

    #[test]
    fn newest_settings_win_after_rapid_changes() {
        let preamp = |db| DspConfig {
            preamp_db: db,
            ..DspConfig::default()
        };
        let mut rig = Rig::new(preamp(0.0));
        for i in 0..200 {
            rig.set(preamp(-f64::from(i % 24)));
            rig.run(&sine(100.0, 0.1, 0, 100));
        }
        rig.set(preamp(-6.0));
        let out = rig.run(&vec![(0.5, 0.5); 10_000]);
        assert!((out[9_999].0 - 0.5 * from_db(-6.0)).abs() < 1e-9);
    }

    #[test]
    fn limiter_holds_peaks_and_leaves_the_rest_alone() {
        let ceiling = from_db(CEILING_DB);
        // Noise bursts with sharp attacks, up to +12 dB over full scale.
        let mut seed = 1u32;
        let mut noise = || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            f64::from(seed) / f64::from(u32::MAX) * 2.0 - 1.0
        };
        let bursts: Vec<(f64, f64)> = (0..60_000)
            .map(|i| {
                let decay = (-f64::from(i % 8_000) / 300.0).exp();
                (4.0 * noise() * decay, 4.0 * noise() * decay)
            })
            .collect();
        let mut limiter = Limiter::new(SR);
        let out: Vec<_> = bursts.iter().map(|s| limiter.process_frame(s.0, s.1)).collect();
        assert!(peak(&bursts) > 3.0);
        assert!(peak(&out) <= ceiling + 1e-9, "peak {}", peak(&out));

        // Below the ceiling only the delay remains.
        let quiet = sine(997.0, 0.96, 0, 5_000);
        let mut limiter = Limiter::new(SR);
        let out: Vec<_> = quiet.iter().map(|s| limiter.process_frame(s.0, s.1)).collect();
        assert_eq!(out[limiter.latency()..], quiet[..quiet.len() - limiter.latency()]);
    }

    #[test]
    fn filters_follow_the_stream_sample_rate() {
        let mut rig = Rig::new(DspConfig {
            bands: vec![band(FilterKind::Peaking, 1_000.0, 9.0, 4.0)],
            ..DspConfig::default()
        });
        rig.run(&[(0.0, 0.0)]);
        rig.sample_rate = 48_000.0;
        rig.run(&[(0.0, 0.0)]);
        let chain = rig.dsp.current.as_ref().unwrap();
        assert!((chain.filters_l[0].gain_db_at(1_000.0, 48_000.0) - 9.0).abs() < 1e-6);
    }

    #[test]
    fn per_ear_band_is_heard_on_its_own_side_when_swapped() {
        let mut left_only = band(FilterKind::LowShelf, 200.0, -20.0, 0.71);
        left_only.channel = ChannelTarget::Left;
        let mut rig = Rig::new(DspConfig {
            swap_channels: true,
            bands: vec![left_only],
            ..DspConfig::default()
        });
        let out = rig.run(&vec![(0.1, 0.2); 20_000]);
        let (l, r) = out[19_999];
        assert!((l - 0.02).abs() < 1e-6, "left {l}");
        assert!((r - 0.1).abs() < 1e-6, "right {r}");
    }

    #[test]
    fn apo_copy_applies_in_file_order() {
        let before = parse_equalizer_apo(
            "Copy: L=R R=L\nChannel: L\nFilter 1: ON PK Fc 100 Hz Gain 4 dB Q 1\n",
        );
        assert_eq!(before.swap_channels_directive, Some(true));
        assert_eq!(before.bands[0].channel, ChannelTarget::Left);

        let after = parse_equalizer_apo(
            "Channel: L\nFilter 1: ON PK Fc 100 Hz Gain 4 dB Q 1\nCopy: L=R R=L\n",
        );
        assert_eq!(after.swap_channels_directive, Some(true));
        assert_eq!(after.bands[0].channel, ChannelTarget::Right);
    }

    #[test]
    fn graphic_eq_bands_add_up_to_the_curve() {
        let headphone = |f: f64| {
            let bump = |centre: f64, width: f64| (-(f / centre).log2().powi(2) / width).exp();
            -6.0 + 5.0 * bump(60.0, 3.0) + 3.0 * bump(3_000.0, 0.5) - 4.0 * bump(8_000.0, 0.2)
        };
        let curves: [&dyn Fn(f64) -> f64; 3] = [&|_| 6.0, &|_| -6.0, &headphone];
        for curve in curves {
            let points: Vec<String> = (0..127)
                .map(|i| 20.0 * 1000f64.powf(f64::from(i) / 126.0))
                .map(|f| format!("{f:.2} {:.2}", curve(f)))
                .collect();
            let parsed = parse_equalizer_apo(&format!("GraphicEQ: {}", points.join("; ")));
            assert!(parsed.bands.len() <= GRAPHIC_EQ_BANDS);
            let filters: Vec<Biquad> = parsed
                .bands
                .iter()
                .filter_map(|b| Biquad::from_band(b, SR))
                .collect();
            for i in 0..400 {
                let hz = 20.0 * 900f64.powf(f64::from(i) / 399.0);
                let db: f64 = filters.iter().map(|f| f.gain_db_at(hz, SR)).sum();
                assert!((db - curve(hz)).abs() < 0.5, "{hz:.0} Hz: {db:.2} vs {:.2}", curve(hz));
            }
        }
    }

    #[test]
    fn parses_apo_with_copy_directive() {
        let res = parse_equalizer_apo(
            "Preamp: -5.0 dB\nCopy: L=R R=L\nFilter 1: ON PK Fc 100 Hz Gain 4.0 dB Q 1.2\n",
        );
        assert_eq!(res.swap_channels_directive, Some(true));
        assert_eq!(res.bands.len(), 1);
        assert!((res.preamp_db - (-5.0)).abs() < 1e-6);
    }
}
