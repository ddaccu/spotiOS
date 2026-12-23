//! Custom librespot audio sink feeding a bounded ring buffer pulled by iOS CoreAudio.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use librespot_playback::audio_backend::{Sink, SinkResult};
use librespot_playback::convert::Converter;
use librespot_playback::decoder::AudioPacket;
use librespot_playback::mixer::VolumeGetter;
use librespot_playback::SAMPLE_RATE;

use crate::dsp::{DspProcessor, SharedDsp};

/// ~300 ms of interleaved stereo f32 samples at 44.1 kHz.
const RING_CAPACITY_SAMPLES: usize = (SAMPLE_RATE as usize) * 2 * 300 / 1000;

/// Thread-safe bounded PCM buffer shared between the librespot decoder thread
/// and the iOS AVAudioSourceNode real-time render callback.
pub struct AudioRingBuffer {
    buf: Mutex<VecDeque<f32>>,
    space_available: Condvar,
    paused: AtomicBool,
    reset_dsp: AtomicBool,
}

impl AudioRingBuffer {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            buf: Mutex::new(VecDeque::with_capacity(RING_CAPACITY_SAMPLES + 4096)),
            space_available: Condvar::new(),
            paused: AtomicBool::new(false),
            reset_dsp: AtomicBool::new(false),
        })
    }

    pub fn set_paused(&self, paused: bool) {
        self.paused.store(paused, Ordering::Release);
        if !paused {
            self.space_available.notify_all();
        }
    }

    pub fn clear(&self) {
        {
            let mut guard = self.buf.lock().unwrap_or_else(|p| p.into_inner());
            guard.clear();
        }
        self.reset_dsp.store(true, Ordering::Release);
        self.space_available.notify_all();
    }

    pub fn take_reset_dsp(&self) -> bool {
        self.reset_dsp.swap(false, Ordering::AcqRel)
    }

    /// Producer side (librespot decoder thread): pushes interleaved stereo f32 samples,
    /// applying gentle back-pressure so decoding stays ~300 ms ahead of playback.
    pub fn push_blocking(&self, samples: &[f32]) {
        let mut offset = 0;
        while offset < samples.len() {
            let mut guard = self.buf.lock().unwrap_or_else(|p| p.into_inner());
            if guard.len() >= RING_CAPACITY_SAMPLES {
                let (g, _) = self
                    .space_available
                    .wait_timeout(guard, Duration::from_millis(25))
                    .unwrap_or_else(|p| p.into_inner());
                guard = g;
                // If still completely full (e.g. audio session paused/interrupted), keep waiting briefly
                if guard.len() >= RING_CAPACITY_SAMPLES * 2 {
                    continue;
                }
            }
            let avail = (RING_CAPACITY_SAMPLES * 2).saturating_sub(guard.len()).max(256);
            let to_copy = (samples.len() - offset).min(avail);
            guard.extend(&samples[offset..offset + to_copy]);
            offset += to_copy;
        }
    }

    /// Consumer side (iOS CoreAudio render thread): pulls `out.len()` interleaved stereo f32 samples.
    /// Never blocks; fills remaining frames with silence if paused or underrun.
    pub fn pull_nonblocking(&self, out: &mut [f32]) -> usize {
        if self.paused.load(Ordering::Acquire) {
            out.fill(0.0);
            return 0;
        }
        let Ok(mut guard) = self.buf.try_lock() else {
            out.fill(0.0);
            return 0;
        };
        let available = guard.len().min(out.len());
        for slot in &mut out[..available] {
            *slot = guard.pop_front().unwrap_or(0.0);
        }
        if available < out.len() {
            out[available..].fill(0.0);
        }
        let should_notify = guard.len() < RING_CAPACITY_SAMPLES / 2;
        drop(guard);
        if should_notify {
            self.space_available.notify_one();
        }
        available
    }

    /// Consumer side (iOS CoreAudio non-interleaved render thread):
    /// pulls `frame_count` stereo frames directly into separate Left & Right float buffers.
    /// Never blocks or allocates.
    pub fn pull_planar_nonblocking(&self, left: &mut [f32], right: &mut [f32]) -> usize {
        let frames = left.len().min(right.len());
        if self.paused.load(Ordering::Acquire) {
            left[..frames].fill(0.0);
            right[..frames].fill(0.0);
            return 0;
        }
        let Ok(mut guard) = self.buf.try_lock() else {
            left[..frames].fill(0.0);
            right[..frames].fill(0.0);
            return 0;
        };
        let avail_frames = (guard.len() / 2).min(frames);
        for i in 0..avail_frames {
            left[i] = guard.pop_front().unwrap_or(0.0);
            right[i] = guard.pop_front().unwrap_or(0.0);
        }
        if avail_frames < frames {
            left[avail_frames..frames].fill(0.0);
            right[avail_frames..frames].fill(0.0);
        }
        let should_notify = guard.len() < RING_CAPACITY_SAMPLES / 2;
        drop(guard);
        if should_notify {
            self.space_available.notify_one();
        }
        avail_frames
    }
}

/// Custom librespot `Sink` that runs Equalizer APO DSP + limiter + software volume,
/// then feeds `AudioRingBuffer`.
pub struct IosDspSink {
    ring: Arc<AudioRingBuffer>,
    dsp: DspProcessor,
    volume: Box<dyn VolumeGetter + Send>,
    scratch_f32: Vec<f32>,
}

impl IosDspSink {
    pub fn new(
        ring: Arc<AudioRingBuffer>,
        shared_dsp: SharedDsp,
        volume: Box<dyn VolumeGetter + Send>,
    ) -> Self {
        Self {
            ring,
            dsp: DspProcessor::new(shared_dsp, f64::from(SAMPLE_RATE)),
            volume,
            scratch_f32: Vec::with_capacity(4096),
        }
    }
}

impl Sink for IosDspSink {
    fn start(&mut self) -> SinkResult<()> {
        self.ring.set_paused(false);
        Ok(())
    }

    fn stop(&mut self) -> SinkResult<()> {
        self.ring.clear();
        self.dsp.reset();
        Ok(())
    }

    fn write(&mut self, packet: AudioPacket, _converter: &mut Converter) -> SinkResult<()> {
        if self.ring.take_reset_dsp() {
            self.dsp.reset();
        }
        if let AudioPacket::Samples(mut samples) = packet {
            // Apply Equalizer APO parametric filters + channel swap + limiter
            self.dsp.process(&mut samples);

            let attenuation = self.volume.attenuation_factor();
            self.scratch_f32.clear();
            self.scratch_f32.reserve(samples.len());
            for &s in &samples {
                self.scratch_f32.push((s * attenuation).clamp(-1.0, 1.0) as f32);
            }
            self.ring.push_blocking(&self.scratch_f32);
        }
        Ok(())
    }
}
