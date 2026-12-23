//! Parametric Equalizer (Equalizer APO compatible), L/R channel routing,
//! and look-ahead soft-knee limiter.

use std::collections::VecDeque;
use std::f64::consts::PI;
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};

pub const DEFAULT_SAMPLE_RATE: f64 = 44_100.0;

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

impl EqBand {
    pub fn peaking(freq_hz: f64, gain_db: f64, q: f64) -> Self {
        Self {
            enabled: true,
            kind: FilterKind::Peaking,
            freq_hz,
            gain_db,
            q,
            channel: ChannelTarget::Both,
        }
    }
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

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ApoParseResult {
    pub preamp_db: f64,
    pub swap_channels_directive: Option<bool>,
    pub bands: Vec<EqBand>,
    pub warnings: Vec<String>,
}

/// Parses an Equalizer APO / AutoEQ text preset into parametric bands, preamp, and channel swap.
///
/// Supported directives:
/// - `Preamp: -4.5 dB`
/// - `Filter [N]: ON|OFF PK|PEQ|LS|LSC|LSQ|HS|HSC|HSQ|LP|LPQ|HP|HPQ|NO|AP Fc <Hz> [Hz] [Gain <dB> [dB]] [Q <val> | BW Oct <val>]`
/// - `Channel: L | R | all | L R`
/// - `Copy: L=R R=L` (sets `swap_channels_directive = Some(true)`)
/// - `GraphicEQ: f1 g1; f2 g2; ...` (converts points into peaking bands)
pub fn parse_equalizer_apo(text: &str) -> ApoParseResult {
    let mut preamp_db = 0.0f64;
    let mut swap_channels_directive: Option<bool> = None;
    let mut current_channel = ChannelTarget::Both;
    let mut bands = Vec::new();
    let mut warnings = Vec::new();

    for (line_idx, raw_line) in text.lines().enumerate() {
        let line = raw_line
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
                warnings.push(format!("Line {}: could not parse Preamp '{}'", line_idx + 1, val));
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
            let normalized = val.to_ascii_uppercase().replace(' ', "");
            if (normalized.contains("L=R") && normalized.contains("R=L"))
                || (normalized.contains("1=2") && normalized.contains("2=1"))
            {
                swap_channels_directive = Some(true);
            } else if normalized.contains("L=L") && normalized.contains("R=R") {
                swap_channels_directive = Some(false);
            }
        } else if key.starts_with("filter") {
            match parse_apo_filter(val, current_channel) {
                Ok(Some(band)) => bands.push(band),
                Ok(None) => {}
                Err(msg) => warnings.push(format!("Line {}: {}", line_idx + 1, msg)),
            }
        } else if key == "graphiceq" {
            let parsed = parse_graphic_eq(val, current_channel);
            if parsed.is_empty() {
                warnings.push(format!("Line {}: empty GraphicEQ directive", line_idx + 1));
            } else {
                bands.extend(parsed);
            }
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

    let filter_type_raw = tokens[idx].to_ascii_uppercase();
    idx += 1;

    if filter_type_raw == "NONE" {
        return Ok(None);
    }

    let kind = match filter_type_raw.as_str() {
        "PK" | "PEQ" | "PEAKING" => FilterKind::Peaking,
        "LS" | "LSC" | "LSQ" | "LOWSHELF" => FilterKind::LowShelf,
        "HS" | "HSC" | "HSQ" | "HIGHSHELF" => FilterKind::HighShelf,
        "LP" | "LPQ" | "LOWPASS" => FilterKind::LowPass,
        "HP" | "HPQ" | "HIGHPASS" => FilterKind::HighPass,
        "NO" | "NOTCH" => FilterKind::Notch,
        "AP" | "ALLPASS" => FilterKind::AllPass,
        other => return Err(format!("unsupported filter type '{other}'")),
    };

    let mut freq_hz: Option<f64> = None;
    let mut gain_db: f64 = 0.0;
    let mut q: Option<f64> = None;
    let mut bw_oct: Option<f64> = None;

    while idx < tokens.len() {
        let tok = tokens[idx].to_ascii_uppercase();
        match tok.as_str() {
            "FC" => {
                if idx + 1 < tokens.len() {
                    freq_hz = parse_leading_f64(tokens[idx + 1]);
                    idx += 2;
                    if idx < tokens.len() && tokens[idx].eq_ignore_ascii_case("hz") {
                        idx += 1;
                    }
                    continue;
                }
            }
            "GAIN" => {
                if idx + 1 < tokens.len() {
                    if let Some(g) = parse_leading_f64(tokens[idx + 1]) {
                        gain_db = g;
                    }
                    idx += 2;
                    if idx < tokens.len() && tokens[idx].eq_ignore_ascii_case("db") {
                        idx += 1;
                    }
                    continue;
                }
            }
            "Q" => {
                if idx + 1 < tokens.len() {
                    q = parse_leading_f64(tokens[idx + 1]);
                    idx += 2;
                    continue;
                }
            }
            "BW" => {
                // `BW Oct <val>`
                if idx + 2 < tokens.len() && tokens[idx + 1].eq_ignore_ascii_case("oct") {
                    bw_oct = parse_leading_f64(tokens[idx + 2]);
                    idx += 3;
                    continue;
                } else if idx + 1 < tokens.len() {
                    bw_oct = parse_leading_f64(tokens[idx + 1]);
                    idx += 2;
                    continue;
                }
            }
            _ => {}
        }
        idx += 1;
    }

    let freq_hz = freq_hz
        .ok_or_else(|| format!("missing Fc frequency in filter '{val}'"))?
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
        if let (Some(f_str), Some(g_str)) = (nums.next(), nums.next()) {
            if let (Ok(f), Ok(g)) = (f_str.parse::<f64>(), g_str.parse::<f64>()) {
                if f.is_finite() && g.is_finite() && (10.0..=20_000.0).contains(&f) {
                    points.push((f, g.clamp(-24.0, 24.0)));
                }
            }
        }
    }
    points.sort_by(|a, b| a.0.total_cmp(&b.0));

    // Keep up to 31 points cleanly spaced so dense 127-band AutoEQ GraphicEQ files stay lightweight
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

/// Generates an Equalizer APO compatible text representation from a `DspConfig`.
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
        match band.kind {
            FilterKind::LowPass | FilterKind::HighPass | FilterKind::Notch | FilterKind::AllPass => {
                out.push_str(&format!(
                    "Filter {}: {} {} Fc {:.1} Hz Q {:.2}\n",
                    i + 1,
                    state,
                    kind,
                    band.freq_hz,
                    band.q
                ));
            }
            _ => {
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
        }
    }
    out
}

/// Second-order Direct Form II Transposed biquad filter (Audio EQ Cookbook / RBJ).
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
                let two_sqrt_a_alpha = 2.0 * a.sqrt() * alpha;
                (
                    a * ((a + 1.0) - (a - 1.0) * cos_w0 + two_sqrt_a_alpha),
                    2.0 * a * ((a - 1.0) - (a + 1.0) * cos_w0),
                    a * ((a + 1.0) - (a - 1.0) * cos_w0 - two_sqrt_a_alpha),
                    (a + 1.0) + (a - 1.0) * cos_w0 + two_sqrt_a_alpha,
                    -2.0 * ((a - 1.0) + (a + 1.0) * cos_w0),
                    (a + 1.0) + (a - 1.0) * cos_w0 - two_sqrt_a_alpha,
                )
            }
            FilterKind::HighShelf => {
                let two_sqrt_a_alpha = 2.0 * a.sqrt() * alpha;
                (
                    a * ((a + 1.0) + (a - 1.0) * cos_w0 + two_sqrt_a_alpha),
                    -2.0 * a * ((a - 1.0) + (a + 1.0) * cos_w0),
                    a * ((a + 1.0) + (a - 1.0) * cos_w0 - two_sqrt_a_alpha),
                    (a + 1.0) - (a - 1.0) * cos_w0 + two_sqrt_a_alpha,
                    2.0 * ((a - 1.0) - (a + 1.0) * cos_w0),
                    (a + 1.0) - (a - 1.0) * cos_w0 - two_sqrt_a_alpha,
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

    fn reset(&mut self) {
        self.z1 = 0.0;
        self.z2 = 0.0;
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

/// Evaluates the combined frequency response curve (dB) at the given frequencies in Hz.
pub fn evaluate_curve(config: &DspConfig, freqs_hz: &[f64], sample_rate: f64) -> Vec<f64> {
    if !config.enabled {
        return vec![0.0; freqs_hz.len()];
    }
    let filters: Vec<Biquad> = config
        .bands
        .iter()
        .filter_map(|b| Biquad::from_band(b, sample_rate))
        .collect();
    freqs_hz
        .iter()
        .map(|&hz| {
            let mut db = config.preamp_db;
            for f in &filters {
                if f.channel == ChannelTarget::Both {
                    db += f.gain_db_at(hz, sample_rate);
                } else {
                    db += 0.5 * f.gain_db_at(hz, sample_rate);
                }
            }
            db
        })
        .collect()
}

/// Look-ahead soft-knee stereo limiter to prevent clipping when boosting EQ bands.
pub struct Limiter {
    gain: f64,
    attack: f64,
    release: f64,
    held: VecDeque<[f64; 2]>,
}

const THRESHOLD_DB: f64 = -1.0;
const KNEE_DB: f64 = 2.0;
const ATTACK_MS: f64 = 1.5;
const RELEASE_MS: f64 = 100.0;
const LOOKAHEAD_MS: f64 = 8.0;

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
    pub fn new(sample_rate: f64) -> Self {
        let lookahead = ((LOOKAHEAD_MS / 1000.0 * sample_rate).round() as usize).max(1);
        let mut held = VecDeque::with_capacity(lookahead + 1);
        held.resize(lookahead, [0.0; 2]);
        Self {
            gain: 1.0,
            attack: smooth_coeff(ATTACK_MS, sample_rate),
            release: smooth_coeff(RELEASE_MS, sample_rate),
            held,
        }
    }

    pub fn reset(&mut self) {
        self.gain = 1.0;
        for frame in &mut self.held {
            *frame = [0.0; 2];
        }
    }

    pub fn process(&mut self, interleaved_stereo: &mut [f64]) {
        for frame in interleaved_stereo.chunks_mut(2) {
            let l = frame[0];
            let r = frame.get(1).copied().unwrap_or(l);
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
            frame[0] = (due[0] * self.gain).clamp(-1.0, 1.0);
            if let Some(slot) = frame.get_mut(1) {
                *slot = (due[1] * self.gain).clamp(-1.0, 1.0);
            }
        }
    }
}

/// Shared DSP config updated from UI and read lazily per audio packet.
#[derive(Clone)]
pub struct SharedDsp {
    inner: Arc<Mutex<(u64, DspConfig)>>,
}

impl SharedDsp {
    pub fn new(config: DspConfig) -> Self {
        Self {
            inner: Arc::new(Mutex::new((1, config))),
        }
    }

    pub fn get(&self) -> DspConfig {
        self.inner
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .1
            .clone()
    }

    pub fn set(&self, config: DspConfig) {
        let mut guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        guard.0 = guard.0.wrapping_add(1);
        guard.1 = config;
    }

    fn snapshot_if_changed(&self, last_gen: u64) -> Option<(u64, DspConfig)> {
        let guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        if guard.0 != last_gen {
            Some((guard.0, guard.1.clone()))
        } else {
            None
        }
    }
}

/// Stateful per-stream DSP processor executed on the playback decoder thread.
pub struct DspProcessor {
    shared: SharedDsp,
    last_gen: u64,
    sample_rate: f64,
    config: DspConfig,
    preamp_linear: f64,
    filters_l: Vec<Biquad>,
    filters_r: Vec<Biquad>,
    limiter: Limiter,
}

impl DspProcessor {
    pub fn new(shared: SharedDsp, sample_rate: f64) -> Self {
        let mut proc = Self {
            shared,
            last_gen: 0,
            sample_rate,
            config: DspConfig::default(),
            preamp_linear: 1.0,
            filters_l: Vec::new(),
            filters_r: Vec::new(),
            limiter: Limiter::new(sample_rate),
        };
        proc.sync_config();
        proc
    }

    fn sync_config(&mut self) {
        if let Some((gen, cfg)) = self.shared.snapshot_if_changed(self.last_gen) {
            self.last_gen = gen;
            self.preamp_linear = from_db(cfg.preamp_db.clamp(-24.0, 24.0));
            self.filters_l.clear();
            self.filters_r.clear();
            for band in &cfg.bands {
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
            self.config = cfg;
        }
    }

    pub fn reset(&mut self) {
        for f in &mut self.filters_l {
            f.reset();
        }
        for f in &mut self.filters_r {
            f.reset();
        }
        self.limiter.reset();
    }

    pub fn process(&mut self, interleaved_stereo: &mut [f64]) {
        self.sync_config();

        let eq_on = self.config.enabled;
        let swap = self.config.swap_channels;
        let mono = self.config.mono;
        let balance = self.config.balance.clamp(-1.0, 1.0);
        let gain_l = (1.0 - balance).min(1.0);
        let gain_r = (1.0 + balance).min(1.0);
        let preamp = if eq_on { self.preamp_linear } else { 1.0 };

        for frame in interleaved_stereo.chunks_mut(2) {
            let mut l = frame[0];
            let mut r = frame.get(1).copied().unwrap_or(l);

            if eq_on {
                l *= preamp;
                r *= preamp;
                for f in &mut self.filters_l {
                    l = f.process_sample(l);
                }
                for f in &mut self.filters_r {
                    r = f.process_sample(r);
                }
            }

            if swap {
                std::mem::swap(&mut l, &mut r);
            }

            if mono {
                let m = 0.5 * (l + r);
                l = m;
                r = m;
            } else if balance.abs() > 1e-4 {
                l *= gain_l;
                r *= gain_r;
            }

            frame[0] = l;
            if let Some(slot) = frame.get_mut(1) {
                *slot = r;
            }
        }

        if self.config.limiter_enabled {
            self.limiter.process(interleaved_stereo);
        } else {
            for sample in interleaved_stereo.iter_mut() {
                *sample = sample.clamp(-1.0, 1.0);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_equalizer_apo_text_with_swap_and_channels() {
        let txt = r#"
# AutoEQ headphone preset
Preamp: -6.2 dB
Copy: L=R R=L
Filter 1: ON LSC Fc 105 Hz Gain 5.5 dB Q 0.71
Filter 2: ON PK Fc 250 Hz Gain -2.1 dB Q 1.40
Filter 3: OFF PK Fc 1000 Hz Gain 3.0 dB Q 1.0
Channel: L
Filter 4: ON HSC Fc 8000 Hz Gain -3.0 dB Q 0.71
"#;
        let parsed = parse_equalizer_apo(txt);
        assert!((parsed.preamp_db - (-6.2)).abs() < 1e-6);
        assert_eq!(parsed.swap_channels_directive, Some(true));
        assert_eq!(parsed.bands.len(), 4);
        assert_eq!(parsed.bands[0].kind, FilterKind::LowShelf);
        assert!(parsed.bands[0].enabled);
        assert!(!parsed.bands[2].enabled);
        assert_eq!(parsed.bands[3].channel, ChannelTarget::Left);
        assert!(parsed.warnings.is_empty());
    }

    #[test]
    fn swaps_left_and_right_channels_cleanly() {
        let cfg = DspConfig {
            enabled: false,
            swap_channels: true,
            limiter_enabled: false,
            ..DspConfig::default()
        };
        let mut proc = DspProcessor::new(SharedDsp::new(cfg), DEFAULT_SAMPLE_RATE);
        let mut buf = [0.25, -0.75, 0.5, -0.1];
        proc.process(&mut buf);
        assert!((buf[0] - (-0.75)).abs() < 1e-9);
        assert!((buf[1] - 0.25).abs() < 1e-9);
        assert!((buf[2] - (-0.1)).abs() < 1e-9);
        assert!((buf[3] - 0.5).abs() < 1e-9);
    }
}
