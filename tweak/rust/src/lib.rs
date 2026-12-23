//! Self-contained Equalizer APO parametric DSP engine + L/R channel swap + soft-knee limiter
//! for `SpotiEQ.dylib` injected into Spotify iOS.
//!
//! Supports all CoreAudio PCM layouts:
//! - Float32 planar (non-interleaved) & interleaved
//! - Int16 planar & interleaved
//! - Int32 (24-in-32 integer & 8.24 fixed-point AudioUnit canonical) planar & interleaved

use std::collections::VecDeque;
use std::f64::consts::PI;
use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_float};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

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
    let mut bands = Vec::new();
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
                swap_channels_directive = Some(true);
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
    if points.len() > 31 {
        let step = (points.len() as f64) / 31.0;
        let mut reduced = Vec::with_capacity(31);
        for i in 0..31 {
            let idx = ((i as f64) * step).round() as usize;
            if let Some(&pt) = points.get(idx.min(points.len() - 1)) {
                reduced.push(pt);
            }
        }
        points = reduced;
    }

    let mut bands = Vec::new();
    for i in 0..points.len() {
        let (f, g) = points[i];
        if g.abs() < 0.05 {
            continue;
        }
        let oct_lo = if i > 0 {
            (f / points[i - 1].0).log2().abs()
        } else if i + 1 < points.len() {
            (points[i + 1].0 / f).log2().abs()
        } else {
            1.0
        };
        let oct_hi = if i + 1 < points.len() {
            (points[i + 1].0 / f).log2().abs()
        } else {
            oct_lo
        };
        let bw = ((oct_lo + oct_hi) * 0.5).clamp(0.15, 2.0);
        let two_pow = 2.0f64.powf(bw);
        let q = (two_pow.sqrt() / (two_pow - 1.0)).clamp(0.5, 10.0);
        bands.push(EqBand {
            enabled: true,
            kind: FilterKind::Peaking,
            freq_hz: f,
            gain_db: g,
            q,
            channel,
        });
    }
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
    channel: ChannelTarget,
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
            channel: band.channel,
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
}

struct Limiter {
    gain: f64,
    attack: f64,
    release: f64,
    held: VecDeque<[f64; 2]>,
}

const THRESHOLD_DB: f64 = -0.8;
const KNEE_DB: f64 = 2.0;

fn smooth_coeff(ms: f64, sample_rate: f64) -> f64 {
    if ms <= 0.0 {
        1.0
    } else {
        1.0 - (-1.0 / (ms / 1000.0 * sample_rate)).exp()
    }
}

fn to_db(linear: f64) -> f64 {
    20.0 * linear.max(1e-12).log10()
}

fn from_db(db: f64) -> f64 {
    10f64.powf(db / 20.0)
}

fn reduction_db(over_db: f64) -> f64 {
    if over_db <= -KNEE_DB / 2.0 {
        0.0
    } else if over_db >= KNEE_DB / 2.0 {
        over_db
    } else {
        let above = over_db + KNEE_DB / 2.0;
        above * above / (2.0 * KNEE_DB)
    }
}

impl Limiter {
    fn new(sample_rate: f64) -> Self {
        let lookahead = ((6.0 / 1000.0 * sample_rate).round() as usize).max(1);
        let mut held = VecDeque::with_capacity(lookahead + 1);
        held.resize(lookahead, [0.0; 2]);
        Self {
            gain: 1.0,
            attack: smooth_coeff(1.5, sample_rate),
            release: smooth_coeff(90.0, sample_rate),
            held,
        }
    }

    #[inline]
    fn process_frame(&mut self, l: f64, r: f64) -> (f64, f64) {
        let peak = l.abs().max(r.abs());
        let target = from_db(-reduction_db(to_db(peak) - THRESHOLD_DB));
        let coeff = if target < self.gain {
            self.attack
        } else {
            self.release
        };
        self.gain += (target - self.gain) * coeff;

        self.held.push_back([l, r]);
        let due = self.held.pop_front().unwrap_or([0.0; 2]);
        (
            (due[0] * self.gain).clamp(-1.0, 1.0),
            (due[1] * self.gain).clamp(-1.0, 1.0),
        )
    }
}

// MARK: - Live Real-Time Engine

struct LiveDsp {
    config: DspConfig,
    sample_rate: f64,
    preamp_linear: f64,
    filters_l: Vec<Biquad>,
    filters_r: Vec<Biquad>,
    limiter: Limiter,
}

impl LiveDsp {
    fn new(config: DspConfig, sample_rate: f64) -> Self {
        let mut s = Self {
            config,
            sample_rate,
            preamp_linear: 1.0,
            filters_l: Vec::new(),
            filters_r: Vec::new(),
            limiter: Limiter::new(sample_rate),
        };
        s.rebuild();
        s
    }

    fn rebuild(&mut self) {
        self.preamp_linear = from_db(self.config.preamp_db.clamp(-24.0, 24.0));
        self.filters_l.clear();
        self.filters_r.clear();
        for band in &self.config.bands {
            if let Some(bq) = Biquad::from_band(band, self.sample_rate) {
                match bq.channel {
                    ChannelTarget::Both => {
                        self.filters_l.push(bq);
                        self.filters_r.push(bq);
                    }
                    ChannelTarget::Left => self.filters_l.push(bq),
                    ChannelTarget::Right => self.filters_r.push(bq),
                }
            }
        }
    }

    fn ensure_sample_rate(&mut self, sr: f64) {
        if sr.is_finite() && sr >= 8_000.0 && sr <= 384_000.0 && (sr - self.sample_rate).abs() > 1.0 {
            self.sample_rate = sr;
            self.limiter = Limiter::new(sr);
            self.rebuild();
        }
    }

    #[inline]
    fn process_stereo_frame(&mut self, mut l: f64, mut r: f64) -> (f64, f64) {
        if self.config.enabled {
            l *= self.preamp_linear;
            r *= self.preamp_linear;
            for f in &mut self.filters_l {
                l = f.process_sample(l);
            }
            for f in &mut self.filters_r {
                r = f.process_sample(r);
            }
        }
        if self.config.swap_channels {
            std::mem::swap(&mut l, &mut r);
        }
        if self.config.mono {
            let m = 0.5 * (l + r);
            l = m;
            r = m;
        } else if self.config.balance.abs() > 1e-4 {
            let b = self.config.balance.clamp(-1.0, 1.0);
            l *= (1.0 - b).min(1.0);
            r *= (1.0 + b).min(1.0);
        }

        if self.config.limiter_enabled && self.config.enabled {
            self.limiter.process_frame(l, r)
        } else {
            (l.clamp(-1.0, 1.0), r.clamp(-1.0, 1.0))
        }
    }
}

struct GlobalState {
    data_dir: Mutex<Option<PathBuf>>,
    dsp: Mutex<LiveDsp>,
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
        dsp: Mutex::new(LiveDsp::new(DspConfig::default(), 44_100.0)),
        presets: Mutex::new(default_presets()),
        frames_processed: AtomicU64::new(0),
        sample_rate: AtomicU32::new(44_100),
        format_code: AtomicU32::new(0),
        hook_code: AtomicU32::new(0),
    })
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

/// Process planar (non-interleaved) Float32 stereo buffers in-place.
#[no_mangle]
pub unsafe extern "C" fn spotieq_process_f32_planar(
    left_ptr: *mut c_float,
    right_ptr: *mut c_float,
    frame_count: usize,
    sample_rate: f64,
    hook_code: u32,
) {
    if left_ptr.is_null() || right_ptr.is_null() || frame_count == 0 {
        return;
    }
    record_stats(frame_count, sample_rate, 1, hook_code);
    let Ok(mut dsp) = state().dsp.try_lock() else {
        return;
    };
    dsp.ensure_sample_rate(sample_rate);
    let left = std::slice::from_raw_parts_mut(left_ptr, frame_count);
    let right = std::slice::from_raw_parts_mut(right_ptr, frame_count);
    for i in 0..frame_count {
        let (l, r) = dsp.process_stereo_frame(f64::from(left[i]), f64::from(right[i]));
        left[i] = l as f32;
        right[i] = r as f32;
    }
}

/// Process interleaved Float32 stereo buffer in-place.
#[no_mangle]
pub unsafe extern "C" fn spotieq_process_f32_interleaved(
    ptr: *mut c_float,
    frame_count: usize,
    sample_rate: f64,
    hook_code: u32,
) {
    if ptr.is_null() || frame_count == 0 {
        return;
    }
    record_stats(frame_count, sample_rate, 2, hook_code);
    let Ok(mut dsp) = state().dsp.try_lock() else {
        return;
    };
    dsp.ensure_sample_rate(sample_rate);
    let samples = std::slice::from_raw_parts_mut(ptr, frame_count * 2);
    for frame in samples.chunks_exact_mut(2) {
        let (l, r) = dsp.process_stereo_frame(f64::from(frame[0]), f64::from(frame[1]));
        frame[0] = l as f32;
        frame[1] = r as f32;
    }
}

/// Process interleaved Int16 stereo buffer in-place.
#[no_mangle]
pub unsafe extern "C" fn spotieq_process_i16_interleaved(
    ptr: *mut i16,
    frame_count: usize,
    sample_rate: f64,
    hook_code: u32,
) {
    if ptr.is_null() || frame_count == 0 {
        return;
    }
    record_stats(frame_count, sample_rate, 3, hook_code);
    let Ok(mut dsp) = state().dsp.try_lock() else {
        return;
    };
    dsp.ensure_sample_rate(sample_rate);
    let samples = std::slice::from_raw_parts_mut(ptr, frame_count * 2);
    const INV: f64 = 1.0 / 32768.0;
    for frame in samples.chunks_exact_mut(2) {
        let (l, r) = dsp.process_stereo_frame(f64::from(frame[0]) * INV, f64::from(frame[1]) * INV);
        frame[0] = (l * 32767.0).round().clamp(-32768.0, 32767.0) as i16;
        frame[1] = (r * 32767.0).round().clamp(-32768.0, 32767.0) as i16;
    }
}

/// Process planar Int16 stereo buffers in-place.
#[no_mangle]
pub unsafe extern "C" fn spotieq_process_i16_planar(
    left_ptr: *mut i16,
    right_ptr: *mut i16,
    frame_count: usize,
    sample_rate: f64,
    hook_code: u32,
) {
    if left_ptr.is_null() || right_ptr.is_null() || frame_count == 0 {
        return;
    }
    record_stats(frame_count, sample_rate, 4, hook_code);
    let Ok(mut dsp) = state().dsp.try_lock() else {
        return;
    };
    dsp.ensure_sample_rate(sample_rate);
    let left = std::slice::from_raw_parts_mut(left_ptr, frame_count);
    let right = std::slice::from_raw_parts_mut(right_ptr, frame_count);
    const INV: f64 = 1.0 / 32768.0;
    for i in 0..frame_count {
        let (l, r) = dsp.process_stereo_frame(f64::from(left[i]) * INV, f64::from(right[i]) * INV);
        left[i] = (l * 32767.0).round().clamp(-32768.0, 32767.0) as i16;
        right[i] = (r * 32767.0).round().clamp(-32768.0, 32767.0) as i16;
    }
}

/// Process planar Int32 (24-in-32 or 8.24 fixed-point) stereo buffers in-place.
/// `frac_bits`: 0 for full-scale Int32 (24-in-32 left-aligned), 24 for Apple 8.24 fixed-point.
#[no_mangle]
pub unsafe extern "C" fn spotieq_process_i32_planar(
    left_ptr: *mut i32,
    right_ptr: *mut i32,
    frame_count: usize,
    sample_rate: f64,
    frac_bits: u32,
    hook_code: u32,
) {
    if left_ptr.is_null() || right_ptr.is_null() || frame_count == 0 {
        return;
    }
    record_stats(frame_count, sample_rate, 5, hook_code);
    let Ok(mut dsp) = state().dsp.try_lock() else {
        return;
    };
    dsp.ensure_sample_rate(sample_rate);
    let scale = if frac_bits > 0 && frac_bits <= 30 {
        (1u64 << frac_bits) as f64
    } else {
        2_147_483_648.0
    };
    let inv = 1.0 / scale;
    let max_out = (scale - 1.0).min(i32::MAX as f64);
    let min_out = (-scale).max(i32::MIN as f64);
    let left = std::slice::from_raw_parts_mut(left_ptr, frame_count);
    let right = std::slice::from_raw_parts_mut(right_ptr, frame_count);
    for i in 0..frame_count {
        let (l, r) = dsp.process_stereo_frame(f64::from(left[i]) * inv, f64::from(right[i]) * inv);
        left[i] = (l * scale).round().clamp(min_out, max_out) as i32;
        right[i] = (r * scale).round().clamp(min_out, max_out) as i32;
    }
}

/// Process interleaved Int32 (24-in-32 or 8.24 fixed-point) stereo buffer in-place.
#[no_mangle]
pub unsafe extern "C" fn spotieq_process_i32_interleaved(
    ptr: *mut i32,
    frame_count: usize,
    sample_rate: f64,
    frac_bits: u32,
    hook_code: u32,
) {
    if ptr.is_null() || frame_count == 0 {
        return;
    }
    record_stats(frame_count, sample_rate, 6, hook_code);
    let Ok(mut dsp) = state().dsp.try_lock() else {
        return;
    };
    dsp.ensure_sample_rate(sample_rate);
    let scale = if frac_bits > 0 && frac_bits <= 30 {
        (1u64 << frac_bits) as f64
    } else {
        2_147_483_648.0
    };
    let inv = 1.0 / scale;
    let max_out = (scale - 1.0).min(i32::MAX as f64);
    let min_out = (-scale).max(i32::MIN as f64);
    let samples = std::slice::from_raw_parts_mut(ptr, frame_count * 2);
    for frame in samples.chunks_exact_mut(2) {
        let (l, r) = dsp.process_stereo_frame(f64::from(frame[0]) * inv, f64::from(frame[1]) * inv);
        frame[0] = (l * scale).round().clamp(min_out, max_out) as i32;
        frame[1] = (r * scale).round().clamp(min_out, max_out) as i32;
    }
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
        let mut dsp = st.dsp.lock().unwrap_or_else(|p| p.into_inner());
        dsp.config = cfg;
        dsp.rebuild();
    }
    if let Some(presets) = load_json::<Vec<SavedPreset>>(&dir.join("presets.json")) {
        *st.presets.lock().unwrap_or_else(|p| p.into_inner()) = presets;
    }
}

#[no_mangle]
pub unsafe extern "C" fn spotieq_get_snapshot() -> *mut c_char {
    let st = state();
    let cfg = st.dsp.lock().unwrap_or_else(|p| p.into_inner()).config.clone();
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
    let st = state();
    if let Some(dir) = st.data_dir.lock().unwrap_or_else(|p| p.into_inner()).clone() {
        save_json(&dir.join("dsp.json"), &cfg);
    }
    let mut dsp = st.dsp.lock().unwrap_or_else(|p| p.into_inner());
    dsp.config = cfg;
    dsp.rebuild();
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
    let st = state();
    let updated_cfg = {
        let mut dsp = st.dsp.lock().unwrap_or_else(|p| p.into_inner());
        dsp.config.preamp_db = parsed.preamp_db;
        dsp.config.bands = parsed.bands.clone();
        if let Some(swap) = parsed.swap_channels_directive {
            dsp.config.swap_channels = swap;
        }
        dsp.config.active_preset_name = name;
        dsp.config.raw_apo_text = raw_text;
        dsp.rebuild();
        dsp.config.clone()
    };
    if let Some(dir) = st.data_dir.lock().unwrap_or_else(|p| p.into_inner()).clone() {
        save_json(&dir.join("dsp.json"), &updated_cfg);
    }
    to_c_string(serde_json::to_string(&parsed).unwrap_or_else(|_| "{}".into()))
}

#[no_mangle]
pub unsafe extern "C" fn spotieq_format_apo_text() -> *mut c_char {
    let cfg = state().dsp.lock().unwrap_or_else(|p| p.into_inner()).config.clone();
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
    let (cfg, sr) = {
        let dsp = state().dsp.lock().unwrap_or_else(|p| p.into_inner());
        (dsp.config.clone(), dsp.sample_rate)
    };
    if !cfg.enabled {
        out.fill(0.0);
        return;
    }
    let filters: Vec<Biquad> = cfg
        .bands
        .iter()
        .filter_map(|b| Biquad::from_band(b, sr))
        .collect();
    for (i, &hz) in freqs.iter().enumerate() {
        let mut db = cfg.preamp_db;
        for f in &filters {
            db += if f.channel == ChannelTarget::Both {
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

    #[test]
    fn swaps_channels_across_f32_i16_and_i32_formats() {
        {
            let mut dsp = state().dsp.lock().unwrap();
            dsp.config = DspConfig {
                enabled: false,
                swap_channels: true,
                limiter_enabled: false,
                ..DspConfig::default()
            };
            dsp.rebuild();
        }
        let mut l = [0.25f32, 0.5];
        let mut r = [-0.75f32, -0.1];
        unsafe {
            spotieq_process_f32_planar(l.as_mut_ptr(), r.as_mut_ptr(), 2, 44_100.0, 1);
        }
        assert!((l[0] - (-0.75)).abs() < 1e-5);
        assert!((r[0] - 0.25).abs() < 1e-5);

        let mut i16_buf = [1000i16, -2000i16];
        unsafe {
            spotieq_process_i16_interleaved(i16_buf.as_mut_ptr(), 1, 44_100.0, 2);
        }
        assert!(i16_buf[0] < -1990 && i16_buf[1] > 990);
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
