use crate::account::extract_sapisid;
use crate::audio::airplay::{
    AirPlayCallbacks, AirPlayManager, AirPlayNowPlaying, AirPlayRemoteCommand, AirPlayState,
    AirPlayStatus, PcmPullFn, AIRPLAY_CHANNELS, AIRPLAY_SAMPLE_RATE, DEFAULT_AIRPLAY_LATENCY_MS,
};
use crate::audio::cipher;
use crate::audio::eq::{clamp_eq_band_db, loudness_gain, GraphicEq, EQ_BAND_COUNT};
use crate::audio::http_source::{HttpRangeMediaSource, SourceOpenError};
use crate::audio::lock_unpoison;
use crate::audio::opus_decoder;
use crate::audio::resolver::{
    self, ResolveSource, ResolvedAudio, ERR_NEED_ACCOUNT, ERR_OFFLINE, ERR_UNAVAILABLE,
};
#[cfg(windows)]
use crate::audio::smtc::SmtcButton;
use crate::audio::smtc::{SmtcController, SmtcStatus};
use crate::audio::tracking::PlaybackTracker;
use crate::models::{now_unix_ms, AudioQuality, PlaybackError, PlayerKey, PlayerState, PlayerStatus};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample};
use rtrb::RingBuffer;
use std::io;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};
use symphonia::core::audio::{AudioBuffer, AudioBufferRef, SampleBuffer, Signal};
use symphonia::core::codecs::{
    CodecParameters, Decoder, DecoderOptions, CODEC_TYPE_NULL, CODEC_TYPE_OPUS,
};
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::{FormatOptions, FormatReader, SeekMode, SeekTo};
use symphonia::core::io::{MediaSourceStream, MediaSourceStreamOptions};
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;
use symphonia::core::units::{Time, TimeBase};
use tokio::sync::watch;

const ERR_CRASHED: &str = "재생이 중단되었습니다. 다시 재생해 주세요.";
// UI interpolates position locally (`positionMs + (Date.now() - at)`), and all state transitions
// (load/play/pause/seek/volume/mute/ended/error) emit immediately. A 2s heartbeat keeps clock drift
// near zero while cutting routine WebView2 ExecuteScript IPC overhead by 8x during visible playback.
const EMIT_INTERVAL: Duration = Duration::from_secs(2);
const TRACKER_CHECK_INTERVAL: Duration = Duration::from_secs(1);
const SMTC_TIMELINE_INTERVAL: Duration = Duration::from_secs(5);
const RING_BUFFER_MS: usize = 2000;
const GAIN_RAMP_MS: f32 = 10.0;
const FADE_RAMP_MS: f32 = 10.0;
const PREBUFFER_MS: usize = 80;
const CROSSFADE_PREBUFFER_MS: usize = 1600;
const PRELOAD_LEAD_MS: u64 = 12_000;
const MIN_TRACK_HEADROOM_MS: u64 = 4_000;
const MAX_CROSSFADE_SECONDS: u8 = 12;
const DEFAULT_CROSSFADE_SECONDS: u8 = 4;
const IDLE_STREAM_TIMEOUT: Duration = Duration::from_secs(30);
const OPUS_SEEK_PREROLL_MS: u64 = 80;

const MODE_SILENT: u8 = 0;
const MODE_PLAYING: u8 = 1;
const MODE_PAUSING: u8 = 2;
const MODE_FLUSHING: u8 = 3;

const XFADE_IDLE: u8 = 0;
const XFADE_START: u8 = 1;
const XFADE_ACTIVE: u8 = 2;

pub struct AudioEngineCallbacks {
    pub read_cookie: Arc<dyn Fn() -> String + Send + Sync>,
    pub on_state: Arc<dyn Fn(PlayerState) + Send + Sync>,
    pub on_key: Arc<dyn Fn(PlayerKey) + Send + Sync>,
    pub on_crossfaded: Arc<dyn Fn(String) + Send + Sync>,
}

/// Computes equal-power crossfade gains `(gain_a, gain_b)` for progress `t` in `[0.0, 1.0]`.
/// Satisfies `gain_a^2 + gain_b^2 == 1.0` for constant perceived loudness with no center dip.
#[cfg_attr(not(test), allow(dead_code))]
#[inline]
fn equal_power_gains(t: f32) -> (f32, f32) {
    if !t.is_finite() || t <= 0.0 {
        return (1.0, 0.0);
    }
    if t >= 1.0 {
        return (0.0, 1.0);
    }
    let (sin_a, cos_a) = (t * std::f32::consts::FRAC_PI_2).sin_cos();
    (cos_a.max(0.0), sin_a.max(0.0))
}

/// Complex-rotation equal-power crossfade stepper (B2): replaces per-frame `sin_cos()` with
/// 4 scalar FLOPs, renormalizing exactly from `sin_cos()` every 4096 frames for zero drift.
#[derive(Debug, Clone, Copy)]
struct EqualPowerStepper {
    cos_a: f64,
    sin_a: f64,
    cos_d: f64,
    sin_d: f64,
    since_renorm: u32,
}

impl EqualPowerStepper {
    const IDLE: Self = Self {
        cos_a: 1.0,
        sin_a: 0.0,
        cos_d: 1.0,
        sin_d: 0.0,
        since_renorm: 0,
    };

    #[inline]
    fn start(total_frames: u64) -> Self {
        let total = total_frames.max(1) as f64;
        let (sin_d, cos_d) = (std::f64::consts::FRAC_PI_2 / total).sin_cos();
        Self {
            cos_a: 1.0,
            sin_a: 0.0,
            cos_d,
            sin_d,
            since_renorm: 0,
        }
    }

    #[inline(always)]
    fn current(&self, pos: u64, total: u64) -> (f32, f32) {
        if pos == 0 {
            (1.0, 0.0)
        } else if pos >= total {
            (0.0, 1.0)
        } else {
            ((self.cos_a as f32).max(0.0), (self.sin_a as f32).max(0.0))
        }
    }

    #[inline(always)]
    fn next_gains(&mut self, pos: u64, total: u64) -> (f32, f32) {
        let gains = self.current(pos, total);
        let next_pos = pos.saturating_add(1);
        if next_pos >= total {
            self.cos_a = 0.0;
            self.sin_a = 1.0;
            self.since_renorm = 0;
        } else {
            self.since_renorm += 1;
            if self.since_renorm >= 4096 {
                self.since_renorm = 0;
                let angle = (next_pos as f64 / total.max(1) as f64) * std::f64::consts::FRAC_PI_2;
                let (s, c) = angle.sin_cos();
                self.cos_a = c;
                self.sin_a = s;
            } else {
                let nc = self.cos_a * self.cos_d - self.sin_a * self.sin_d;
                let ns = self.sin_a * self.cos_d + self.cos_a * self.sin_d;
                self.cos_a = nc;
                self.sin_a = ns;
            }
        }
        gains
    }
}

/// Computes effective crossfade duration in milliseconds for `crossfade_seconds` against
/// Track A (and optionally Track B) duration. Returns `0` when crossfade is disabled or
/// either track is too short to crossfade cleanly without overlapping its own start/end.
fn effective_crossfade_ms(
    crossfade_seconds: u8,
    duration_a_ms: u64,
    duration_b_ms: Option<u64>,
) -> u64 {
    if crossfade_seconds == 0 || duration_a_ms == 0 {
        return 0;
    }
    let requested = (crossfade_seconds.min(MAX_CROSSFADE_SECONDS) as u64) * 1000;
    let max_a = duration_a_ms.saturating_sub(MIN_TRACK_HEADROOM_MS) / 2;
    let mut eff = requested.min(max_a);
    if let Some(dur_b) = duration_b_ms {
        if dur_b > 0 {
            let max_b = dur_b.saturating_sub(MIN_TRACK_HEADROOM_MS) / 2;
            eff = eff.min(max_b);
        }
    }
    if eff < 1_000 {
        0
    } else {
        eff
    }
}

/// Maps interleaved `f32` audio from `in_channels` to `out_channels`, appending to `out`.
fn map_channels(input: &[f32], in_channels: usize, out_channels: usize, out: &mut Vec<f32>) {
    if in_channels == 0 || out_channels == 0 || input.is_empty() {
        return;
    }
    let frames = input.len() / in_channels;
    if frames == 0 {
        return;
    }
    let slice = &input[..frames * in_channels];
    out.reserve(frames * out_channels);

    if in_channels == out_channels {
        for &s in slice {
            out.push(sanitize_sample(s));
        }
        return;
    }

    match (in_channels, out_channels) {
        (1, 2) => {
            for &raw in slice {
                let s = sanitize_sample(raw);
                out.push(s);
                out.push(s);
            }
        }
        (1, n) => {
            for &raw in slice {
                let s = sanitize_sample(raw);
                out.push(s);
                out.push(s);
                for _ in 2..n {
                    out.push(0.0);
                }
            }
        }
        (in_c, 1) => {
            let denom = in_c as f32;
            for frame in slice.chunks_exact(in_c) {
                let sum: f32 = frame.iter().map(|&s| sanitize_sample(s)).sum();
                out.push((sum / denom).clamp(-1.0, 1.0));
            }
        }
        (in_c, 2) if in_c >= 6 => {
            // Standard 5.1+ fold-down to stereo: L + 0.707*C + 0.707*SL, R + 0.707*C + 0.707*SR.
            const SQRT_HALF: f32 = std::f32::consts::FRAC_1_SQRT_2;
            for frame in slice.chunks_exact(in_c) {
                let l = sanitize_sample(frame[0]);
                let r = sanitize_sample(frame[1]);
                let c = sanitize_sample(frame[2]);
                let sl = sanitize_sample(frame[4]);
                let sr = sanitize_sample(frame[5]);
                let left = (l + SQRT_HALF * c + SQRT_HALF * sl) * 0.7;
                let right = (r + SQRT_HALF * c + SQRT_HALF * sr) * 0.7;
                out.push(left.clamp(-1.0, 1.0));
                out.push(right.clamp(-1.0, 1.0));
            }
        }
        (in_c, 2) => {
            for frame in slice.chunks_exact(in_c) {
                out.push(sanitize_sample(frame[0]));
                out.push(sanitize_sample(frame[1]));
            }
        }
        (in_c, out_c) => {
            let copy_ch = in_c.min(out_c);
            let pad_ch = out_c.saturating_sub(in_c);
            for frame in slice.chunks_exact(in_c) {
                for &s in &frame[..copy_ch] {
                    out.push(sanitize_sample(s));
                }
                for _ in 0..pad_ch {
                    out.push(0.0);
                }
            }
        }
    }
}

const MIN_DECODED_SAMPLE_RATE: u32 = 8_000;
const MAX_DECODED_SAMPLE_RATE: u32 = 384_000;
const MAX_RESAMPLER_OUT_FRAMES: usize = 1_048_576;

#[inline]
fn is_valid_decoded_spec(channels: usize, rate: u32) -> bool {
    channels > 0 && (MIN_DECODED_SAMPLE_RATE..=MAX_DECODED_SAMPLE_RATE).contains(&rate)
}

/// Directly maps planar `AudioBuffer<f32>` (e.g. Opus, AAC, MP3, Vorbis) into interleaved `out`,
/// bypassing `SampleBuffer<f32>` allocation and an extra full-packet copy.
fn map_planar_f32_channels(
    buf: &AudioBuffer<f32>,
    in_channels: usize,
    out_channels: usize,
    out: &mut Vec<f32>,
) {
    let frames = buf.frames();
    let spec_channels = buf.spec().channels.count();
    let in_channels = in_channels.min(spec_channels);
    if in_channels == 0 || out_channels == 0 || frames == 0 {
        return;
    }
    let actual_channels = buf.planes().planes().len();
    let in_channels = in_channels.min(actual_channels);
    if in_channels == 0 {
        return;
    }
    out.reserve(frames * out_channels);

    match (in_channels, out_channels) {
        (2, 2) => {
            let l = &buf.chan(0)[..frames];
            let r = &buf.chan(1)[..frames];
            let start = out.len();
            out.resize(start + frames * 2, 0.0);
            for ((dst, &sl), &sr) in out[start..].as_chunks_mut::<2>().0.iter_mut().zip(l).zip(r) {
                dst[0] = sanitize_sample(sl);
                dst[1] = sanitize_sample(sr);
            }
        }
        (1, 1) => {
            for &s in &buf.chan(0)[..frames] {
                out.push(sanitize_sample(s));
            }
        }
        (1, 2) => {
            for &raw in &buf.chan(0)[..frames] {
                let s = sanitize_sample(raw);
                out.push(s);
                out.push(s);
            }
        }
        (1, n) => {
            for &raw in &buf.chan(0)[..frames] {
                let s = sanitize_sample(raw);
                out.push(s);
                out.push(s);
                for _ in 2..n {
                    out.push(0.0);
                }
            }
        }
        (in_c, 1) => {
            let denom = in_c as f32;
            let planes = buf.planes();
            let chans = planes.planes();
            for i in 0..frames {
                let mut sum = 0.0f32;
                for ch in chans.iter().take(in_c) {
                    sum += sanitize_sample(ch[i]);
                }
                out.push((sum / denom).clamp(-1.0, 1.0));
            }
        }
        (in_c, 2) if in_c >= 6 => {
            const SQRT_HALF: f32 = std::f32::consts::FRAC_1_SQRT_2;
            let c0 = &buf.chan(0)[..frames];
            let c1 = &buf.chan(1)[..frames];
            let c2 = &buf.chan(2)[..frames];
            let c4 = &buf.chan(4)[..frames];
            let c5 = &buf.chan(5)[..frames];
            for i in 0..frames {
                let l = sanitize_sample(c0[i]);
                let r = sanitize_sample(c1[i]);
                let c = sanitize_sample(c2[i]);
                let sl = sanitize_sample(c4[i]);
                let sr = sanitize_sample(c5[i]);
                let left = (l + SQRT_HALF * c + SQRT_HALF * sl) * 0.7;
                let right = (r + SQRT_HALF * c + SQRT_HALF * sr) * 0.7;
                out.push(left.clamp(-1.0, 1.0));
                out.push(right.clamp(-1.0, 1.0));
            }
        }
        (_, 2) => {
            let l = &buf.chan(0)[..frames];
            let r = &buf.chan(1)[..frames];
            for (&sl, &sr) in l.iter().zip(r.iter()) {
                out.push(sanitize_sample(sl));
                out.push(sanitize_sample(sr));
            }
        }
        (in_c, out_c) => {
            let planes = buf.planes();
            let chans = planes.planes();
            let copy_ch = in_c.min(out_c);
            let pad_ch = out_c.saturating_sub(in_c);
            for i in 0..frames {
                for ch_plane in &chans[..copy_ch] {
                    out.push(sanitize_sample(ch_plane[i]));
                }
                for _ in 0..pad_ch {
                    out.push(0.0);
                }
            }
        }
    }
}

#[inline]
fn sanitize_sample(sample: f32) -> f32 {
    if sample.is_finite() {
        sample.clamp(-1.0, 1.0)
    } else {
        0.0
    }
}

/// Transparent soft-knee limiter for dual-deck crossfade sums (`|x| <= 0.9` is bit-exact linear;
/// peaks above `0.9` compress smoothly into `[-1.0, 1.0]`, and NaN/Inf sanitize to `0.0`).
#[inline]
fn soft_clamp_sample(sample: f32) -> f32 {
    if !sample.is_finite() {
        return 0.0;
    }
    const KNEE: f32 = 0.9;
    let abs = sample.abs();
    if abs <= KNEE {
        sample
    } else {
        let excess = (abs - KNEE) / (1.0 - KNEE);
        let limited = KNEE + (1.0 - KNEE) * excess.tanh();
        limited.min(1.0).copysign(sample)
    }
}

const RESAMPLER_FRAC_BITS: u32 = 32;
const RESAMPLER_ONE_FP: u64 = 1u64 << RESAMPLER_FRAC_BITS;
const RESAMPLER_FRAC_MASK: u64 = RESAMPLER_ONE_FP - 1;
const RESAMPLER_INV_SCALE: f32 = 1.0 / (RESAMPLER_ONE_FP as f32);

/// Streaming linear resampler operating on interleaved `f32` audio with seamless packet boundaries
/// using 32.32 fixed-point phase accumulation and direct slice writes (B3).
#[derive(Debug, Clone)]
struct LinearResampler {
    in_rate: u32,
    out_rate: u32,
    channels: usize,
    step_fp: u64,
    pos_fp: u64,
    prev_frame: Vec<f32>,
    has_prev: bool,
}

impl LinearResampler {
    pub fn new(in_rate: u32, out_rate: u32, channels: usize) -> Self {
        let in_rate = in_rate.max(1);
        let out_rate = out_rate.max(1);
        let channels = channels.max(1);
        let num = ((in_rate as u128) << RESAMPLER_FRAC_BITS) + (out_rate as u128 / 2);
        let step_fp = (num / out_rate as u128).clamp(1, u64::MAX as u128) as u64;
        Self {
            in_rate,
            out_rate,
            channels,
            step_fp,
            pos_fp: 0,
            prev_frame: vec![0.0; channels],
            has_prev: false,
        }
    }

    pub fn reconfigure(&mut self, in_rate: u32, out_rate: u32, channels: usize) {
        let in_rate = in_rate.max(1);
        let out_rate = out_rate.max(1);
        let channels = channels.max(1);
        if self.in_rate != in_rate || self.out_rate != out_rate || self.channels != channels {
            *self = Self::new(in_rate, out_rate, channels);
        }
    }

    pub fn reset(&mut self) {
        self.pos_fp = 0;
        self.has_prev = false;
        self.prev_frame.fill(0.0);
    }

    pub fn process(&mut self, input: &[f32], out: &mut Vec<f32>) {
        let ch = self.channels;
        let in_frames = input.len() / ch;
        if in_frames == 0 {
            return;
        }

        if self.in_rate == self.out_rate {
            out.extend_from_slice(&input[..in_frames * ch]);
            return;
        }

        let offset = usize::from(self.has_prev);
        let total_frames = offset + in_frames;
        let Some(limit_fp) = ((total_frames - 1) as u64).checked_shl(RESAMPLER_FRAC_BITS) else {
            return;
        };

        let mut pos_fp = self.pos_fp;
        let step_fp = self.step_fp;
        let total_out_frames = if pos_fp < limit_fp {
            (((limit_fp - pos_fp - 1) / step_fp) + 1) as usize
        } else {
            0
        };
        if total_out_frames > MAX_RESAMPLER_OUT_FRAMES {
            log::warn!(
                "Skipping resampler packet exceeding output frame cap (in_frames={in_frames}, in_rate={}, out_rate={})",
                self.in_rate,
                self.out_rate
            );
            return;
        }

        if total_out_frames > 0 {
            let out_start = out.len();
            out.resize(out_start + total_out_frames * ch, 0.0);
            let dst = &mut out[out_start..];
            let mut written_frames = 0usize;

            // Phase 1: Bridge across the previous packet's tail frame (`idx0 == 0, idx1 == 1`).
            if self.has_prev {
                let phase1_limit = RESAMPLER_ONE_FP.min(limit_fp);
                while pos_fp < phase1_limit {
                    let frac = (pos_fp & RESAMPLER_FRAC_MASK) as f32 * RESAMPLER_INV_SCALE;
                    let base = written_frames * ch;
                    for c in 0..ch {
                        let s0 = self.prev_frame[c];
                        dst[base + c] = s0 + (input[c] - s0) * frac;
                    }
                    pos_fp += step_fp;
                    written_frames += 1;
                }
            }

            // Phase 2: Interior frames read strictly from `input` with direct slice writes.
            let rem_dst = &mut dst[written_frames * ch..];
            match ch {
                2 => {
                    for out_frame in rem_dst.as_chunks_mut::<2>().0 {
                        let idx0 = (pos_fp >> RESAMPLER_FRAC_BITS) as usize;
                        let frac = (pos_fp & RESAMPLER_FRAC_MASK) as f32 * RESAMPLER_INV_SCALE;
                        let base = (idx0 - offset) * 2;
                        let s0_l = input[base];
                        let s0_r = input[base + 1];
                        out_frame[0] = s0_l + (input[base + 2] - s0_l) * frac;
                        out_frame[1] = s0_r + (input[base + 3] - s0_r) * frac;
                        pos_fp += step_fp;
                    }
                }
                1 => {
                    for slot in rem_dst.iter_mut() {
                        let idx0 = (pos_fp >> RESAMPLER_FRAC_BITS) as usize;
                        let frac = (pos_fp & RESAMPLER_FRAC_MASK) as f32 * RESAMPLER_INV_SCALE;
                        let base = idx0 - offset;
                        let s0 = input[base];
                        *slot = s0 + (input[base + 1] - s0) * frac;
                        pos_fp += step_fp;
                    }
                }
                _ => {
                    for out_frame in rem_dst.chunks_exact_mut(ch) {
                        let idx0 = (pos_fp >> RESAMPLER_FRAC_BITS) as usize;
                        let frac = (pos_fp & RESAMPLER_FRAC_MASK) as f32 * RESAMPLER_INV_SCALE;
                        let base = (idx0 - offset) * ch;
                        let next = base + ch;
                        for c in 0..ch {
                            let s0 = input[base + c];
                            out_frame[c] = s0 + (input[next + c] - s0) * frac;
                        }
                        pos_fp += step_fp;
                    }
                }
            }
        }

        // Preserve the last input frame as virtual index 0 for the next packet.
        let last_start = (in_frames - 1) * ch;
        self.prev_frame
            .copy_from_slice(&input[last_start..last_start + ch]);
        self.has_prev = true;
        self.pos_fp = pos_fp.saturating_sub(limit_fp);
    }
}

struct WorkerHandle {
    generation: u64,
    deck: AtomicU8,
    cancel: Arc<AtomicBool>,
    cancel_tx: watch::Sender<bool>,
    paused: AtomicBool,
    ready: AtomicBool,
    finished: AtomicBool,
    seek_request_ms: AtomicI64,
    base_position_ms: AtomicU64,
    frozen_played_frames: AtomicU64,
    frozen_latency_ms: AtomicU64,
    output_sample_rate: AtomicU64,
    output_shared: Mutex<Option<Arc<OutputSharedState>>>,
    wake_mu: Mutex<()>,
    wake_cv: Condvar,
}

impl WorkerHandle {
    fn new(generation: u64, initial_start_ms: u64, deck: usize) -> Arc<Self> {
        let (cancel_tx, _) = watch::channel(false);
        Arc::new(Self {
            generation,
            deck: AtomicU8::new((deck.min(1)) as u8),
            cancel: Arc::new(AtomicBool::new(false)),
            cancel_tx,
            paused: AtomicBool::new(false),
            ready: AtomicBool::new(false),
            finished: AtomicBool::new(false),
            seek_request_ms: AtomicI64::new(-1),
            base_position_ms: AtomicU64::new(initial_start_ms),
            frozen_played_frames: AtomicU64::new(0),
            frozen_latency_ms: AtomicU64::new(0),
            output_sample_rate: AtomicU64::new(0),
            output_shared: Mutex::new(None),
            wake_mu: Mutex::new(()),
            wake_cv: Condvar::new(),
        })
    }

    #[inline]
    fn notify(&self) {
        let _guard = lock_unpoison(&self.wake_mu);
        self.wake_cv.notify_all();
    }

    #[inline]
    fn cancel_and_wake(&self) {
        self.cancel.store(true, Ordering::SeqCst);
        let _ = self.cancel_tx.send(true);
        self.notify();
    }

    fn wait_while_paused(&self, timeout: Duration) {
        let guard = lock_unpoison(&self.wake_mu);
        if !self.paused.load(Ordering::Acquire)
            || self.cancel.load(Ordering::Relaxed)
            || self.seek_request_ms.load(Ordering::Acquire) >= 0
        {
            return;
        }
        let _ = self.wake_cv.wait_timeout(guard, timeout);
    }

    fn wait_cancellable(&self, timeout: Duration) {
        let guard = lock_unpoison(&self.wake_mu);
        if self.cancel.load(Ordering::Relaxed)
            || self.paused.load(Ordering::Acquire)
            || self.seek_request_ms.load(Ordering::Acquire) >= 0
        {
            return;
        }
        let _ = self.wake_cv.wait_timeout(guard, timeout);
    }

    fn attach_output(&self, shared: &Arc<OutputSharedState>, deck: usize) {
        self.deck.store((deck.min(1)) as u8, Ordering::Release);
        self.output_sample_rate
            .store(shared.out_rate as u64, Ordering::Release);
        *lock_unpoison(&self.output_shared) = Some(Arc::clone(shared));
    }

    fn freeze_position(&self) {
        let guard = lock_unpoison(&self.output_shared);
        if let Some(ref s) = *guard {
            let deck = (self.deck.load(Ordering::Acquire) as usize).min(1);
            if !s.closed.load(Ordering::Acquire)
                && s.decks[deck].owner_generation.load(Ordering::Acquire) == self.generation
            {
                let frames = s.decks[deck].played_frames.load(Ordering::Acquire);
                let latency = s.output_latency_ms.load(Ordering::Relaxed) as u64;
                self.frozen_played_frames.store(frames, Ordering::Release);
                self.frozen_latency_ms.store(latency, Ordering::Release);
            }
        }
    }

    fn position_ms_for_shared(
        &self,
        shared: Option<&OutputSharedState>,
        deck: usize,
        fallback_ms: u64,
        duration_ms: u64,
    ) -> u64 {
        let d = deck.min(1);
        let (frames, rate, latency_ms) = match shared {
            Some(s)
                if !s.closed.load(Ordering::Acquire)
                    && s.decks[d].owner_generation.load(Ordering::Acquire) == self.generation =>
            {
                (
                    s.decks[d].played_frames.load(Ordering::Acquire),
                    s.out_rate as u64,
                    s.output_latency_ms.load(Ordering::Relaxed) as u64,
                )
            }
            _ => (
                self.frozen_played_frames.load(Ordering::Acquire),
                self.output_sample_rate.load(Ordering::Acquire),
                self.frozen_latency_ms.load(Ordering::Acquire),
            ),
        };
        if rate == 0 {
            return fallback_ms;
        }
        let base = self.base_position_ms.load(Ordering::Acquire);
        let elapsed_ms = (frames.saturating_mul(1000) / rate).saturating_sub(latency_ms);
        let pos = base.saturating_add(elapsed_ms);
        if duration_ms > 0 {
            pos.min(duration_ms)
        } else {
            pos
        }
    }

    fn current_position_ms(&self, fallback_ms: u64, duration_ms: u64) -> u64 {
        if !self.ready.load(Ordering::Acquire) {
            return fallback_ms;
        }
        let deck = (self.deck.load(Ordering::Acquire) as usize).min(1);
        let guard = lock_unpoison(&self.output_shared);
        self.position_ms_for_shared(guard.as_deref(), deck, fallback_ms, duration_ms)
    }
}

#[derive(Debug, Clone)]
struct PreloadMetadata {
    duration_ms: u64,
    title: String,
    artist: String,
    thumbnail_url: Option<String>,
}

struct PreloadHandle {
    video_id: String,
    quality: AudioQuality,
    deck: usize,
    worker: Arc<WorkerHandle>,
    preload_ready: AtomicBool,
    promoted: AtomicBool,
    failed: AtomicBool,
    metadata: Mutex<Option<PreloadMetadata>>,
    wake_mu: Mutex<()>,
    wake_cv: Condvar,
}

impl PreloadHandle {
    #[inline]
    fn notify(&self) {
        let _guard = lock_unpoison(&self.wake_mu);
        self.wake_cv.notify_all();
    }

    fn wait_for_promotion(&self, timeout: Duration) {
        let guard = lock_unpoison(&self.wake_mu);
        if self.promoted.load(Ordering::Acquire) || self.worker.cancel.load(Ordering::Relaxed) {
            return;
        }
        let _ = self.wake_cv.wait_timeout(guard, timeout);
    }
}

struct EngineState {
    gen_alloc: u64,
    generation: u64,
    player: PlayerState,
    start_ms: u64,
    pausing: bool,
    worker: Option<Arc<WorkerHandle>>,
    draining_worker: Option<Arc<WorkerHandle>>,
    next_video_id: Option<String>,
    preload: Option<Arc<PreloadHandle>>,
    now_playing_title: String,
    now_playing_artist: String,
    saved_local_sound: Option<(u8, bool)>,
}

impl EngineState {
    fn alloc_generation(&mut self) -> u64 {
        self.gen_alloc = self.gen_alloc.wrapping_add(1);
        if self.gen_alloc == 0 {
            self.gen_alloc = 1;
        }
        self.gen_alloc
    }

    fn cancel_preload(&mut self) -> Option<(usize, u64)> {
        self.preload.take().map(|p| {
            p.worker.cancel_and_wake();
            p.notify();
            (p.deck, p.worker.generation)
        })
    }

    fn cancel_draining(&mut self) {
        if let Some(old) = self.draining_worker.take() {
            old.cancel_and_wake();
        }
    }
}

pub type MetadataListener = Arc<dyn Fn(String, String, Option<String>) + Send + Sync>;

struct EngineInner {
    http: reqwest::Client,
    runtime: tokio::runtime::Handle,
    callbacks: AudioEngineCallbacks,
    state: Mutex<EngineState>,
    volume: Arc<AtomicU8>,
    muted: Arc<AtomicBool>,
    quality: Arc<AtomicU8>,
    crossfade_seconds: Arc<AtomicU8>,
    normalize: Arc<AtomicBool>,
    eq_gains_bits: Arc<[AtomicU32; EQ_BAND_COUNT]>,
    eq_generation: Arc<AtomicU64>,
    smtc: Mutex<Option<SmtcController>>,
    metadata_listener: Mutex<Option<MetadataListener>>,
    airplay: Mutex<Option<Arc<AirPlayManager>>>,
    output: Arc<AudioOutputHost>,
}

fn same_except_clock(a: &PlayerState, b: &PlayerState) -> bool {
    a.video_id == b.video_id
        && a.status == b.status
        && a.position_ms == b.position_ms
        && a.duration_ms == b.duration_ms
        && a.volume == b.volume
        && a.muted == b.muted
        && a.error == b.error
        && a.ad == b.ad
}

impl EngineInner {
    fn publish_with<F>(&self, mutate: F) -> PlayerState
    where
        F: FnOnce(&mut EngineState),
    {
        let (next, should_emit) = {
            let mut guard = lock_unpoison(&self.state);
            let prev = guard.player.clone();
            mutate(&mut guard);
            let changed = !same_except_clock(&prev, &guard.player)
                || guard.player.status == PlayerStatus::Playing;
            (guard.player.clone(), changed)
        };
        if should_emit {
            (self.callbacks.on_state)(next.clone());
        }
        next
    }

    fn publish_for_generation<F>(&self, generation: u64, mutate: F)
    where
        F: FnOnce(&mut EngineState),
    {
        let next = {
            let mut guard = lock_unpoison(&self.state);
            if guard.generation != generation {
                return;
            }
            let prev = guard.player.clone();
            mutate(&mut guard);
            let changed = !same_except_clock(&prev, &guard.player)
                || guard.player.status == PlayerStatus::Playing;
            if changed {
                Some(guard.player.clone())
            } else {
                None
            }
        };
        if let Some(next) = next {
            (self.callbacks.on_state)(next);
        }
    }

    fn update_smtc_status(&self, status: SmtcStatus) {
        if let Some(smtc) = lock_unpoison(&self.smtc).as_ref() {
            smtc.set_status(status);
        }
        self.notify_airplay_media();
    }

    fn update_smtc_metadata(&self, title: &str, artist: &str, thumbnail_url: Option<&str>) {
        {
            let mut guard = lock_unpoison(&self.state);
            guard.now_playing_title = title.to_string();
            guard.now_playing_artist = artist.to_string();
        }
        if let Some(smtc) = lock_unpoison(&self.smtc).as_ref() {
            smtc.set_metadata(title, artist, thumbnail_url);
        }
        if let Some(cb) = lock_unpoison(&self.metadata_listener).clone() {
            cb(
                title.to_string(),
                artist.to_string(),
                thumbnail_url.map(ToString::to_string),
            );
        }
        self.notify_airplay_media();
    }

    #[inline]
    fn airplay_manager(&self) -> Option<Arc<AirPlayManager>> {
        lock_unpoison(&self.airplay).clone()
    }

    fn freeze_active_worker_position(&self) {
        let guard = lock_unpoison(&self.state);
        if let Some(worker) = guard.worker.as_ref().filter(|w| w.generation == guard.generation) {
            worker.freeze_position();
        }
    }

    fn notify_airplay_media(&self) {
        if let Some(ap) = self.airplay_manager() {
            ap.notify_media_changed();
        }
    }

    fn read_airplay_now_playing(&self) -> AirPlayNowPlaying {
        let guard = lock_unpoison(&self.state);
        let playing = guard.player.status.is_playing() && !guard.pausing;
        let position_ms = if guard.player.status == PlayerStatus::Playing {
            guard
                .worker
                .as_ref()
                .filter(|w| {
                    w.generation == guard.generation
                        && w.ready.load(Ordering::Acquire)
                        && !w.cancel.load(Ordering::Relaxed)
                })
                .map(|w| w.current_position_ms(guard.player.position_ms, guard.player.duration_ms))
                .unwrap_or(guard.player.position_ms)
        } else {
            guard.player.position_ms
        };
        AirPlayNowPlaying {
            video_id: guard.player.video_id.clone(),
            title: guard.now_playing_title.clone(),
            artist: guard.now_playing_artist.clone(),
            position_ms,
            duration_ms: guard.player.duration_ms,
            playing,
        }
    }

    fn update_smtc_timeline(&self, position_ms: u64, duration_ms: u64) {
        if let Some(smtc) = lock_unpoison(&self.smtc).as_ref() {
            smtc.set_timeline(position_ms, duration_ms);
        }
    }

    fn state_snapshot(&self) -> PlayerState {
        let guard = lock_unpoison(&self.state);
        let mut st = guard.player.clone();
        if st.status == PlayerStatus::Playing {
            if let Some(worker) = guard.worker.as_ref().filter(|w| {
                w.generation == guard.generation
                    && w.ready.load(Ordering::Acquire)
                    && !w.cancel.load(Ordering::Relaxed)
            }) {
                st.position_ms = worker.current_position_ms(st.position_ms, st.duration_ms);
                st.at = now_unix_ms();
            }
        }
        st
    }

    fn schedule_idle_stream_release(self: &Arc<Self>) {
        let seq = self.output.bump_idle_seq();
        let engine = Arc::clone(self);
        self.runtime.spawn(async move {
            tokio::time::sleep(IDLE_STREAM_TIMEOUT).await;
            if engine.output.current_idle_seq() != seq {
                return;
            }
            {
                let guard = lock_unpoison(&engine.state);
                if guard.player.status.is_playing() {
                    return;
                }
                if let Some(worker) = guard.worker.as_ref() {
                    worker.freeze_position();
                }
            }
            engine.output.close_if_idle(seq);
            cipher::evict_idle_vm();
        });
    }

    fn load(
        self: &Arc<Self>,
        video_id: String,
        autoplay: bool,
        start_ms: u64,
        duration_hint_ms: u64,
    ) {
        self.output.bump_idle_seq();
        let bounded_start = start_ms.min(i64::MAX as u64);
        let initial_pos = if duration_hint_ms > 0 {
            bounded_start.min(duration_hint_ms)
        } else {
            bounded_start
        };
        let generation = {
            let mut guard = lock_unpoison(&self.state);
            let generation = guard.alloc_generation();
            guard.generation = generation;
            if let Some(old) = guard.worker.take() {
                old.cancel_and_wake();
            }
            guard.cancel_draining();
            guard.cancel_preload();
            guard.start_ms = initial_pos;
            guard.pausing = false;
            generation
        };

        // Immediately begin a smooth 10ms ramp-out + lock-free ring drain on the persistent
        // WASAPI stream (cancelling any active crossfade and draining BOTH decks) so Track A
        // decays cleanly to 0.0 without ever stopping or recreating IAudioClient.
        self.output.request_flush();

        self.publish_with(|st| {
            st.player.video_id = Some(video_id.clone());
            st.player.status = if autoplay {
                PlayerStatus::Loading
            } else {
                PlayerStatus::Paused
            };
            st.player.position_ms = initial_pos;
            st.player.at = now_unix_ms();
            st.player.duration_ms = duration_hint_ms;
            st.player.error = None;
            st.player.ad = false;
        });

        self.update_smtc_status(if autoplay {
            SmtcStatus::Changing
        } else {
            SmtcStatus::Paused
        });
        if duration_hint_ms > 0 {
            self.update_smtc_timeline(initial_pos, duration_hint_ms);
        }

        if autoplay {
            self.spawn_worker(generation, video_id, initial_pos);
        } else {
            self.schedule_idle_stream_release();
        }
    }

    fn play(self: &Arc<Self>) {
        self.output.bump_idle_seq();
        enum PlayAction {
            None,
            ResumeReady(u64),
            ResumeLoading,
            StartNew {
                generation: u64,
                video_id: String,
                start_ms: u64,
            },
        }

        let action = {
            let mut guard = lock_unpoison(&self.state);
            let Some(video_id) = guard.player.video_id.clone() else {
                return;
            };
            guard.pausing = false;

            let active = guard
                .worker
                .as_ref()
                .filter(|w| {
                    w.generation == guard.generation
                        && !w.finished.load(Ordering::Acquire)
                        && !w.cancel.load(Ordering::Acquire)
                })
                .cloned();

            if let Some(worker) = active {
                worker.paused.store(false, Ordering::SeqCst);
                worker.notify();
                if let Some(draining) = guard.draining_worker.as_ref() {
                    draining.paused.store(false, Ordering::SeqCst);
                    draining.notify();
                }
                if worker.ready.load(Ordering::Acquire) {
                    if guard.player.status == PlayerStatus::Paused {
                        let pos = worker.current_position_ms(
                            guard.player.position_ms,
                            guard.player.duration_ms,
                        );
                        PlayAction::ResumeReady(pos)
                    } else {
                        PlayAction::None
                    }
                } else if guard.player.status == PlayerStatus::Paused {
                    PlayAction::ResumeLoading
                } else {
                    PlayAction::None
                }
            } else {
                if matches!(
                    guard.player.status,
                    PlayerStatus::Ended | PlayerStatus::Error
                ) {
                    guard.start_ms = 0;
                }
                let generation = guard.alloc_generation();
                guard.generation = generation;
                if let Some(old) = guard.worker.take() {
                    old.cancel_and_wake();
                }
                guard.cancel_draining();
                guard.cancel_preload();
                PlayAction::StartNew {
                    generation,
                    video_id,
                    start_ms: guard.start_ms,
                }
            }
        };

        match action {
            PlayAction::None => {}
            PlayAction::ResumeReady(pos) => {
                self.publish_with(|st| {
                    st.player.status = PlayerStatus::Playing;
                    st.player.position_ms = pos;
                    st.player.at = now_unix_ms();
                    st.player.error = None;
                    st.player.ad = false;
                });
                self.update_smtc_status(SmtcStatus::Playing);
            }
            PlayAction::ResumeLoading => {
                self.publish_with(|st| {
                    st.player.status = PlayerStatus::Loading;
                    st.player.at = now_unix_ms();
                    st.player.error = None;
                    st.player.ad = false;
                });
                self.update_smtc_status(SmtcStatus::Changing);
            }
            PlayAction::StartNew {
                generation,
                video_id,
                start_ms,
            } => {
                self.output.request_flush();
                self.publish_with(|st| {
                    st.player.status = PlayerStatus::Loading;
                    st.player.position_ms = start_ms;
                    st.player.at = now_unix_ms();
                    st.player.error = None;
                    st.player.ad = false;
                });
                self.update_smtc_status(SmtcStatus::Changing);
                self.spawn_worker(generation, video_id, start_ms);
            }
        }
    }

    fn pause(self: &Arc<Self>) {
        let mut paused_now = false;
        let next = self.publish_with(|st| {
            if st.player.video_id.is_none() {
                return;
            }
            // A stop from SMTC/AirPlay cancels a pending playlist continuation even after EOF.
            if st.player.status == PlayerStatus::Ended {
                st.player.status = PlayerStatus::Paused;
                st.player.position_ms = 0;
                st.start_ms = 0;
                st.player.at = now_unix_ms();
                paused_now = true;
                return;
            }
            if matches!(
                st.player.status,
                PlayerStatus::Loading | PlayerStatus::Playing | PlayerStatus::Buffering
            ) {
                st.pausing = true;
                if let Some(worker) = st.worker.as_ref() {
                    worker.paused.store(true, Ordering::SeqCst);
                    worker.notify();
                    if worker.ready.load(Ordering::Acquire) {
                        st.player.position_ms = worker.current_position_ms(
                            st.player.position_ms,
                            st.player.duration_ms,
                        );
                    }
                }
                if let Some(draining) = st.draining_worker.as_ref() {
                    draining.paused.store(true, Ordering::SeqCst);
                    draining.notify();
                }
                st.player.status = PlayerStatus::Paused;
                st.player.at = now_unix_ms();
                paused_now = true;
            }
        });

        if paused_now {
            // Smooth 10ms ramp-out to silence without closing WASAPI or discarding buffered audio.
            self.output.request_pause();
            self.update_smtc_status(SmtcStatus::Paused);
            self.update_smtc_timeline(next.position_ms, next.duration_ms);
            self.schedule_idle_stream_release();
        }
    }

    fn seek(&self, ms: u64) {
        let mut transitioned_from_ended = false;
        let mut preload_to_drain: Option<(usize, u64)> = None;
        let next = self.publish_with(|st| {
            // AD-10: Clamp to i64::MAX so casting to AtomicI64 never wraps negative (which would
            // match the -1 sentinel and silently drop the seek).
            let bounded = ms.min(i64::MAX as u64);
            let clamped = if st.player.duration_ms > 0 {
                bounded.min(st.player.duration_ms)
            } else {
                bounded
            };
            st.player.position_ms = clamped;
            st.player.at = now_unix_ms();

            // Manual seek aborts any in-flight crossfade tail or preloaded standby track.
            st.cancel_draining();
            preload_to_drain = st.cancel_preload();

            let active = st.worker.as_ref().filter(|w| {
                w.generation == st.generation
                    && !w.finished.load(Ordering::Acquire)
                    && !w.cancel.load(Ordering::Acquire)
            });

            if let Some(worker) = active {
                if worker.ready.load(Ordering::Acquire) {
                    worker.seek_request_ms.store(clamped as i64, Ordering::SeqCst);
                } else {
                    st.start_ms = clamped;
                    worker.seek_request_ms.store(clamped as i64, Ordering::SeqCst);
                }
                worker.notify();
            } else {
                st.start_ms = clamped;
                if st.player.status == PlayerStatus::Ended {
                    st.player.status = PlayerStatus::Paused;
                    transitioned_from_ended = true;
                }
            }
        });

        if let Some((deck, gen)) = preload_to_drain {
            self.output.request_deck_drain(deck, gen);
        }
        if transitioned_from_ended {
            self.update_smtc_status(SmtcStatus::Paused);
        }
        self.update_smtc_timeline(next.position_ms, next.duration_ms);
        self.notify_airplay_media();
    }

    fn set_volume(&self, volume: u8) {
        let vol = volume.min(100);
        self.volume.store(vol, Ordering::Relaxed);
        let next = self.publish_with(|st| {
            let next_muted = if vol > 0 { false } else { st.player.muted };
            self.muted.store(next_muted, Ordering::Relaxed);
            st.player.volume = vol;
            st.player.muted = next_muted;
        });
        if self.output.is_airplay_mode() {
            if let Some(ap) = self.airplay_manager() {
                ap.set_volume(if next.muted { 0 } else { next.volume });
            }
        }
    }

    fn set_muted(&self, muted: bool) {
        self.muted.store(muted, Ordering::Relaxed);
        let next = self.publish_with(|st| {
            st.player.muted = muted;
        });
        if self.output.is_airplay_mode() {
            if let Some(ap) = self.airplay_manager() {
                ap.set_volume(if next.muted { 0 } else { next.volume });
            }
        }
    }

    fn apply_airplay_device_volume(&self, percent: u8) {
        if !self.output.is_airplay_mode() {
            return;
        }
        let vol = percent.min(100);
        if vol == 0 && self.muted.load(Ordering::Relaxed) {
            return;
        }
        self.volume.store(vol, Ordering::Relaxed);
        self.publish_with(|st| {
            let next_muted = if vol > 0 { false } else { st.player.muted };
            self.muted.store(next_muted, Ordering::Relaxed);
            st.player.volume = vol;
            st.player.muted = next_muted;
        });
    }

    fn on_airplay_session_ready(self: &Arc<Self>, lead_ms: u32, initial_volume: u8) -> PcmPullFn {
        // Freeze live playback frames BEFORE closing the previous WASAPI/AirPlay sink so
        // `reload_active_track()` resumes at the exact playback position instead of resetting to 0.
        self.freeze_active_worker_position();

        let vol = initial_volume.min(100);
        self.publish_with(|st| {
            if st.saved_local_sound.is_none() {
                st.saved_local_sound = Some((st.player.volume, st.player.muted));
            }
            self.volume.store(vol, Ordering::Relaxed);
            self.muted.store(false, Ordering::Relaxed);
            st.player.volume = vol;
            st.player.muted = false;
        });

        let pull = self.output.activate_airplay_sink(lead_ms);
        // AD-08: Do NOT call request_flush() on the brand-new empty AirPlay handle before its
        // PcmPullFn starts pulling (otherwise acquire_for_generation can time out).
        self.reload_active_track(false, false);
        pull
    }

    fn on_airplay_session_disconnected(self: &Arc<Self>, pause_instead: bool) {
        let was_airplay = self.output.is_airplay_mode();
        if was_airplay {
            self.freeze_active_worker_position();
        }
        self.output.deactivate_airplay_sink();
        if !was_airplay {
            return;
        }
        self.publish_with(|st| {
            if let Some((local_vol, local_muted)) = st.saved_local_sound.take() {
                self.volume.store(local_vol, Ordering::Relaxed);
                self.muted.store(local_muted, Ordering::Relaxed);
                st.player.volume = local_vol;
                st.player.muted = local_muted;
            }
        });
        self.reload_active_track(pause_instead, true);
    }

    fn reload_active_track(self: &Arc<Self>, pause_instead: bool, flush_output: bool) {
        let (preload_to_drain, reload, paused_state) = {
            let mut guard = lock_unpoison(&self.state);
            let preload_to_drain = guard.cancel_preload();
            guard.cancel_draining();
            let Some(video_id) = guard.player.video_id.clone() else {
                drop(guard);
                if let Some((deck, generation)) = preload_to_drain {
                    self.output.request_deck_drain(deck, generation);
                }
                return;
            };
            let live_pos = guard
                .worker
                .as_ref()
                .filter(|w| w.generation == guard.generation && w.ready.load(Ordering::Acquire))
                .map(|w| w.current_position_ms(guard.player.position_ms, guard.player.duration_ms));
            let resume_ms = match guard.player.status {
                PlayerStatus::Ended | PlayerStatus::Error | PlayerStatus::Idle => {
                    drop(guard);
                    if let Some((deck, generation)) = preload_to_drain {
                        self.output.request_deck_drain(deck, generation);
                    }
                    return;
                }
                _ => {
                    let raw = live_pos.unwrap_or(guard.player.position_ms);
                    if guard.player.duration_ms > 0 {
                        raw.min(guard.player.duration_ms)
                    } else {
                        raw
                    }
                }
            };

            let generation = guard.alloc_generation();
            guard.generation = generation;
            if let Some(old) = guard.worker.take() {
                old.cancel_and_wake();
            }
            guard.start_ms = resume_ms;
            guard.player.position_ms = resume_ms;
            guard.player.at = now_unix_ms();

            if guard.player.status.is_playing() && !pause_instead {
                guard.pausing = false;
                guard.player.status = PlayerStatus::Loading;
                guard.player.error = None;
                guard.player.ad = false;
                (
                    preload_to_drain,
                    Some((generation, video_id, resume_ms, guard.player.clone())),
                    None,
                )
            } else if guard.player.status.is_playing() && pause_instead {
                guard.pausing = true;
                guard.player.status = PlayerStatus::Paused;
                (preload_to_drain, None, Some(guard.player.clone()))
            } else {
                (preload_to_drain, None, None)
            }
        };

        if let Some((deck, generation)) = preload_to_drain {
            self.output.request_deck_drain(deck, generation);
        }
        if flush_output {
            self.output.request_flush();
        }

        if let Some((generation, video_id, resume_ms, next_state)) = reload {
            self.output.bump_idle_seq();
            (self.callbacks.on_state)(next_state);
            self.update_smtc_status(SmtcStatus::Changing);
            self.spawn_worker(generation, video_id, resume_ms);
        } else if let Some(paused) = paused_state {
            (self.callbacks.on_state)(paused);
            self.update_smtc_status(SmtcStatus::Paused);
            self.schedule_idle_stream_release();
        } else {
            self.schedule_idle_stream_release();
        }
    }

    fn quality(&self) -> AudioQuality {
        AudioQuality::from_u8(self.quality.load(Ordering::Acquire))
    }

    fn set_quality(self: &Arc<Self>, quality: AudioQuality) {
        let prev = AudioQuality::from_u8(self.quality.swap(quality.to_u8(), Ordering::SeqCst));
        if prev == quality {
            return;
        }
        // Cancel any active worker so paused tracks resolve the new quality on next play,
        // and playing tracks seamlessly reload at the exact current position.
        self.reload_active_track(false, true);
    }

    #[cfg(test)]
    fn crossfade_seconds(&self) -> u8 {
        self.crossfade_seconds.load(Ordering::Acquire)
    }

    fn set_crossfade(&self, seconds: u8) {
        let clamped = seconds.min(MAX_CROSSFADE_SECONDS);
        self.crossfade_seconds.store(clamped, Ordering::SeqCst);
        if clamped == 0 {
            let drain = lock_unpoison(&self.state).cancel_preload();
            if let Some((deck, generation)) = drain {
                self.output.request_deck_drain(deck, generation);
            }
        }
    }

    fn set_next(&self, next_video_id: Option<String>) {
        let drain = {
            let mut guard = lock_unpoison(&self.state);
            if guard.next_video_id == next_video_id {
                return;
            }
            guard.next_video_id = next_video_id.clone();
            let mismatch = guard.preload.as_ref().is_some_and(|p| {
                next_video_id.as_deref() != Some(p.video_id.as_str())
            });
            if mismatch {
                guard.cancel_preload()
            } else {
                None
            }
        };
        if let Some((deck, generation)) = drain {
            self.output.request_deck_drain(deck, generation);
        }
    }

    fn set_normalize(&self, enabled: bool) {
        self.normalize.store(enabled, Ordering::Release);
    }

    fn set_eq(&self, bands: [f32; EQ_BAND_COUNT]) {
        for (slot, db) in self.eq_gains_bits.iter().zip(bands.iter()) {
            slot.store(clamp_eq_band_db(*db).to_bits(), Ordering::Relaxed);
        }
        self.eq_generation.fetch_add(1, Ordering::Release);
    }

    fn dispose(&self) {
        self.output.bump_idle_seq();
        let next = self.publish_with(|st| {
            let generation = st.alloc_generation();
            st.generation = generation;
            let now = now_unix_ms();

            let live_pos = st
                .worker
                .as_ref()
                .filter(|w| w.ready.load(Ordering::Acquire))
                .map(|w| w.current_position_ms(st.player.position_ms, st.player.duration_ms));

            if let Some(old) = st.worker.take() {
                old.cancel_and_wake();
            }
            st.cancel_draining();
            st.cancel_preload();

            let heard = if let Some(p) = live_pos {
                p
            } else if st.player.status == PlayerStatus::Playing {
                st.player
                    .position_ms
                    .saturating_add(now.saturating_sub(st.player.at))
            } else {
                st.player.position_ms
            };

            let resume_ms = match st.player.status {
                PlayerStatus::Ended | PlayerStatus::Error | PlayerStatus::Idle => 0,
                _ => {
                    if st.player.duration_ms > 0 {
                        heard.min(st.player.duration_ms)
                    } else {
                        heard
                    }
                }
            };

            st.start_ms = resume_ms;
            st.pausing = false;
            st.player.status = if st.player.video_id.is_some() {
                PlayerStatus::Paused
            } else {
                PlayerStatus::Idle
            };
            st.player.position_ms = resume_ms;
            st.player.at = now;
            st.player.error = None;
            st.player.ad = false;
        });

        // Smoothly ramp to 0.0 and close the persistent WASAPI stream on dispose.
        self.output.fade_out_and_close();
        cipher::evict_idle_vm();

        self.update_smtc_status(if next.video_id.is_some() {
            SmtcStatus::Paused
        } else {
            SmtcStatus::Closed
        });
        if next.video_id.is_none() {
            if let Some(cb) = lock_unpoison(&self.metadata_listener).clone() {
                cb(String::new(), String::new(), None);
            }
        }
    }

    fn fail_generation(self: &Arc<Self>, generation: u64, message: String) {
        let mut did_fail = false;
        self.publish_with(|st| {
            if st.generation != generation {
                return;
            }
            if let Some(w) = st.worker.as_ref() {
                w.finished.store(true, Ordering::SeqCst);
            }
            st.cancel_draining();
            st.cancel_preload();
            st.player.status = PlayerStatus::Error;
            // Keep backend diagnostics out of the UI and give both windows the same recovery action.
            st.player.error = Some(match message.as_str() {
                ERR_NEED_ACCOUNT => PlaybackError::Account,
                ERR_OFFLINE => PlaybackError::Offline,
                ERR_CRASHED => PlaybackError::Interrupted,
                _ => PlaybackError::Unavailable,
            });
            st.player.ad = false;
            st.player.at = now_unix_ms();
            did_fail = true;
        });
        if did_fail {
            self.output.request_flush();
            self.update_smtc_status(SmtcStatus::Stopped);
            self.schedule_idle_stream_release();
        }
    }

    fn is_current_generation(&self, generation: u64, cancel: &AtomicBool) -> bool {
        if cancel.load(Ordering::Relaxed) {
            return false;
        }
        lock_unpoison(&self.state).generation == generation
    }

    fn spawn_worker(self: &Arc<Self>, generation: u64, video_id: String, initial_start_ms: u64) {
        let worker = WorkerHandle::new(generation, initial_start_ms, 0);

        {
            let mut guard = lock_unpoison(&self.state);
            if guard.generation != generation {
                return;
            }
            worker.paused.store(guard.pausing, Ordering::SeqCst);
            guard.worker = Some(Arc::clone(&worker));
        }

        let engine = Arc::clone(self);
        let thread_name = format!("ytm-audio-{generation}");
        let spawn_res = std::thread::Builder::new().name(thread_name).spawn(move || {
            engine.run_playback_worker(generation, video_id, initial_start_ms, worker);
        });

        if let Err(err) = spawn_res {
            log::error!("Failed to spawn audio worker thread: {err}");
            self.fail_generation(generation, ERR_CRASHED.to_string());
        }
    }

    /// Opens (or reuses) the output sink and acquires Deck 0 for `generation`, retrying once
    /// if the sink errored mid-acquire and calling `fail_generation` if acquisition still fails
    /// while `generation` is current (AD-08: prevents permanent `Loading` deadlock).
    fn open_and_acquire_output(
        self: &Arc<Self>,
        generation: u64,
        cancel: &AtomicBool,
        context: &str,
    ) -> Option<Arc<OutputHandle>> {
        for attempt in 0..2 {
            let output = match self.output.ensure_open() {
                Ok(out) => out,
                Err(err) => {
                    log::error!("Failed to open audio output ({context}): {err}");
                    if self.is_current_generation(generation, cancel) {
                        self.fail_generation(generation, ERR_CRASHED.to_string());
                    }
                    return None;
                }
            };
            if output.acquire_for_generation(generation, cancel, || {
                self.is_current_generation(generation, cancel)
            }) {
                return Some(output);
            }
            if !self.is_current_generation(generation, cancel) {
                return None;
            }
            if attempt == 0 && output.needs_reopen() {
                log::warn!("Audio output invalidated during acquire ({context}); retrying once");
                continue;
            }
            log::error!("Failed to acquire audio output for generation {generation} ({context})");
            self.fail_generation(generation, ERR_CRASHED.to_string());
            return None;
        }
        None
    }

    fn run_playback_worker(
        self: &Arc<Self>,
        generation: u64,
        video_id: String,
        initial_start_ms: u64,
        worker: Arc<WorkerHandle>,
    ) {
        let cancel = Arc::clone(&worker.cancel);

        // 1. Check account cookie (require a signed-in YouTube Music session).
        let cookie = (self.callbacks.read_cookie)();
        if !self.is_current_generation(generation, &cancel) {
            return;
        }
        let quality = self.quality();
        #[cfg(all(debug_assertions, feature = "e2e"))]
        let fixture = (crate::e2e::enabled() && video_id.starts_with("MDE") && video_id != "MDE00000002")
            .then(|| fixture_audio(&video_id));
        #[cfg(not(all(debug_assertions, feature = "e2e")))]
        let fixture: Option<ResolvedAudio> = None;
        let mut resolved = if let Some(fixture) = fixture {
            fixture
        } else {
            if extract_sapisid(&cookie).is_none() {
                self.fail_generation(generation, ERR_NEED_ACCOUNT.to_string());
                return;
            }

            // 2. Resolve audio stream URL + metadata + playbackTracking for the selected audio quality.
            match self.runtime.block_on(resolver::resolve_audio_stream(
                &self.http,
                &video_id,
                &cookie,
                quality,
                &cancel,
            )) {
                Ok(r) => r,
                Err(resolver::ResolveError::Cancelled) => return,
                Err(err) => {
                    if self.is_current_generation(generation, &cancel) {
                        self.fail_generation(generation, err.user_message());
                    }
                    return;
                }
            }
        };

        if !self.is_current_generation(generation, &cancel) {
            return;
        }

        // 3 & 4. Open HTTP Range MediaSource, probe container, and instantiate Symphonia decoder.
        let mut opened = match self.open_and_probe_with_fallback(
            &mut resolved,
            &cookie,
            quality,
            &cancel,
            Some(worker.cancel_tx.subscribe()),
        ) {
            Ok(p) => p,
            Err(OpenProbeError::Cancelled) => return,
            Err(OpenProbeError::Unavailable) => {
                if self.is_current_generation(generation, &cancel) {
                    self.fail_generation(generation, ERR_UNAVAILABLE.to_string());
                }
                return;
            }
            Err(OpenProbeError::Offline) => {
                if self.is_current_generation(generation, &cancel) {
                    self.fail_generation(generation, ERR_OFFLINE.to_string());
                }
                return;
            }
        };

        if !self.is_current_generation(generation, &cancel) {
            return;
        }

        let duration_ms = resolve_track_duration_ms(&resolved, &opened);

        if !self.is_current_generation(generation, &cancel) {
            return;
        }

        // 5. Update SMTC metadata now that we have title/artist/thumbnail.
        if !resolved.title.is_empty() || !resolved.artist.is_empty() {
            self.update_smtc_metadata(
                &resolved.title,
                &resolved.artist,
                resolved.thumbnail_url.as_deref(),
            );
        }

        // 6. Apply initial start_ms or any seek queued while loading before starting audio output.
        let pending_seek_while_loading = worker.seek_request_ms.swap(-1, Ordering::AcqRel);
        let mut effective_start_ms = if pending_seek_while_loading >= 0 {
            pending_seek_while_loading as u64
        } else {
            initial_start_ms
        };
        if duration_ms > 0 {
            effective_start_ms = effective_start_ms.min(duration_ms);
        }

        if effective_start_ms > 0 {
            if let Some(actual) = seek_with_preroll(
                opened.format.as_mut(),
                opened.decoder.as_mut(),
                opened.track_id,
                opened.codec_params.codec,
                opened.time_base,
                effective_start_ms,
            ) {
                effective_start_ms = actual;
            }
        }
        worker
            .base_position_ms
            .store(effective_start_ms, Ordering::Release);
        worker.frozen_played_frames.store(0, Ordering::Release);
        worker.frozen_latency_ms.store(0, Ordering::Release);

        // 7. Acquire the SINGLE persistent WASAPI/AirPlay output stream.
        let Some(output) = self.open_and_acquire_output(generation, &cancel, "track start") else {
            return;
        };
        let my_deck = 0usize;
        output.set_deck_loudness(my_deck, resolved.loudness_db);
        worker.attach_output(&output.shared, my_deck);

        // 8. Decode / resample / prebuffer ~80 ms while the callback holds MODE_SILENT.
        let mut pipe = DecodePipeline::new(
            opened,
            output.shared.out_rate,
            output.shared.out_channels,
        );
        let prebuffer_samples = prebuffer_target_samples(
            output.shared.out_rate,
            output.shared.out_channels,
            output.shared.ring_capacity,
        );
        match pipe.prebuffer_into(
            &output,
            my_deck,
            generation,
            prebuffer_samples,
            0,
            &cancel,
            Some(&worker.paused),
        ) {
            PrebufferOutcome::Ready(_) => {}
            PrebufferOutcome::Superseded | PrebufferOutcome::Cancelled => return,
            PrebufferOutcome::Fatal(msg) => {
                log::warn!("Audio decode error during prebuffer on {video_id}: {msg}");
                self.fail_generation(generation, ERR_CRASHED.to_string());
                return;
            }
        }

        if !self.is_current_generation(generation, &cancel) {
            return;
        }

        self.run_active_playback_loop(
            generation,
            video_id,
            worker,
            output,
            my_deck,
            pipe,
            resolved,
            duration_ms,
            effective_start_ms,
            false,
        );
    }

    fn maybe_start_preload(
        self: &Arc<Self>,
        active_generation: u64,
        active_video_id: &str,
        active_deck: usize,
        duration_ms: u64,
        pos_ms: u64,
        output: &Arc<OutputHandle>,
    ) {
        let xfade_sec = self.crossfade_seconds.load(Ordering::Acquire);
        let eff_xfade_ms = effective_crossfade_ms(xfade_sec, duration_ms, None);
        if eff_xfade_ms == 0 || output.is_crossfade_active() || output.needs_reopen() {
            return;
        }
        let remaining_ms = duration_ms.saturating_sub(pos_ms);
        if remaining_ms > eff_xfade_ms.saturating_add(PRELOAD_LEAD_MS) {
            return;
        }

        let quality = self.quality();
        let mut old_drain: Option<(usize, u64)> = None;
        let preload = {
            let mut guard = lock_unpoison(&self.state);
            if guard.generation != active_generation
                || guard.pausing
                || guard.player.status != PlayerStatus::Playing
            {
                return;
            }
            let Some(next_id) = guard.next_video_id.clone() else {
                return;
            };
            if next_id == active_video_id {
                return;
            }
            if let Some(existing) = guard.preload.as_ref() {
                if existing.video_id == next_id
                    && existing.quality == quality
                    && !existing.worker.cancel.load(Ordering::Acquire)
                {
                    // Already preloading, ready, or failed for this exact next track.
                    return;
                }
                old_drain = guard.cancel_preload();
            }

            let preload_gen = guard.alloc_generation();
            let standby_deck = 1 - active_deck.min(1);
            let preload_worker = WorkerHandle::new(preload_gen, 0, standby_deck);
            let handle = Arc::new(PreloadHandle {
                video_id: next_id,
                quality,
                deck: standby_deck,
                worker: preload_worker,
                preload_ready: AtomicBool::new(false),
                promoted: AtomicBool::new(false),
                failed: AtomicBool::new(false),
                metadata: Mutex::new(None),
                wake_mu: Mutex::new(()),
                wake_cv: Condvar::new(),
            });
            guard.preload = Some(Arc::clone(&handle));
            handle
        };

        if let Some((deck, gen)) = old_drain {
            output.request_deck_drain(deck, gen);
        }

        let engine = Arc::clone(self);
        let output_clone = Arc::clone(output);
        let preload_gen = preload.worker.generation;
        let thread_name = format!("ytm-preload-{preload_gen}");
        if let Err(err) = std::thread::Builder::new().name(thread_name).spawn(move || {
            engine.run_preload_worker(preload, output_clone);
        }) {
            log::warn!("Failed to spawn crossfade preload thread: {err}");
            let guard = lock_unpoison(&self.state);
            if let Some(p) = guard.preload.as_ref() {
                if p.worker.generation == preload_gen {
                    p.failed.store(true, Ordering::Release);
                }
            }
        }
    }

    fn run_preload_worker(
        self: &Arc<Self>,
        preload: Arc<PreloadHandle>,
        output: Arc<OutputHandle>,
    ) {
        let worker = Arc::clone(&preload.worker);
        let generation = worker.generation;
        let cancel = Arc::clone(&worker.cancel);
        let standby_deck = preload.deck;
        let video_id = preload.video_id.clone();

        let mark_failed = || {
            preload.failed.store(true, Ordering::Release);
            output.request_deck_drain(standby_deck, generation);
        };

        if cancel.load(Ordering::Relaxed) || output.needs_reopen() {
            mark_failed();
            return;
        }

        let cookie = (self.callbacks.read_cookie)();
        if cancel.load(Ordering::Relaxed) || extract_sapisid(&cookie).is_none() {
            mark_failed();
            return;
        }

        let mut resolved = match self.runtime.block_on(resolver::resolve_audio_stream(
            &self.http,
            &video_id,
            &cookie,
            preload.quality,
            &cancel,
        )) {
            Ok(r) => r,
            Err(resolver::ResolveError::Cancelled) => return,
            Err(err) => {
                log::warn!("Crossfade preload resolve failed for {video_id}: {err:?}");
                mark_failed();
                return;
            }
        };

        if cancel.load(Ordering::Relaxed) || output.needs_reopen() {
            return;
        }

        let opened = match self.open_and_probe_with_fallback(
            &mut resolved,
            &cookie,
            preload.quality,
            &cancel,
            Some(worker.cancel_tx.subscribe()),
        ) {
            Ok(p) => p,
            Err(OpenProbeError::Cancelled) => return,
            Err(err) => {
                log::warn!("Crossfade preload open/probe failed for {video_id}: {err:?}");
                mark_failed();
                return;
            }
        };

        if cancel.load(Ordering::Relaxed) || output.needs_reopen() {
            return;
        }

        let duration_ms = resolve_track_duration_ms(&resolved, &opened);

        if !output.acquire_standby_deck(standby_deck, generation, &cancel) {
            if !cancel.load(Ordering::Relaxed) {
                log::debug!("Crossfade preload could not acquire standby deck {standby_deck} for {video_id}");
                mark_failed();
            }
            return;
        }
        output.set_deck_loudness(standby_deck, resolved.loudness_db);
        worker.attach_output(&output.shared, standby_deck);

        let out_channels = output.shared.out_channels;
        let out_rate = output.shared.out_rate;
        let mut pipe = DecodePipeline::new(opened, out_rate, out_channels);
        let target_prebuf =
            crossfade_prebuffer_target_samples(out_rate, out_channels, output.shared.ring_capacity);
        let prebuffered = match pipe.prebuffer_into(
            &output,
            standby_deck,
            generation,
            target_prebuf,
            0,
            &cancel,
            None,
        ) {
            PrebufferOutcome::Ready(n) => n,
            PrebufferOutcome::Superseded | PrebufferOutcome::Cancelled => return,
            PrebufferOutcome::Fatal(msg) => {
                log::warn!("Crossfade preload decode error on {video_id}: {msg}");
                mark_failed();
                return;
            }
        };

        if cancel.load(Ordering::Relaxed) || output.needs_reopen() {
            output.request_deck_drain(standby_deck, generation);
            return;
        }
        if prebuffered < out_channels {
            log::warn!("Crossfade preload produced empty audio for {video_id}");
            mark_failed();
            return;
        }

        *lock_unpoison(&preload.metadata) = Some(PreloadMetadata {
            duration_ms,
            title: resolved.title.clone(),
            artist: resolved.artist.clone(),
            thumbnail_url: resolved.thumbnail_url.clone(),
        });
        preload.preload_ready.store(true, Ordering::Release);
        log::info!(
            "Crossfade Deck {standby_deck} READY for {video_id} ({}ms pre-buffered, dur={}ms)",
            (prebuffered / out_channels).saturating_mul(1000) / (out_rate as usize),
            duration_ms
        );

        // Wait cleanly at ~0% CPU until Track A promotes us into the active crossfade or cancels us.
        while !preload.promoted.load(Ordering::Acquire) {
            if cancel.load(Ordering::Relaxed)
                || output.needs_reopen()
                || output.shared.decks[standby_deck]
                    .owner_generation
                    .load(Ordering::Acquire)
                    != generation
            {
                output.request_deck_drain(standby_deck, generation);
                return;
            }
            preload.wait_for_promotion(Duration::from_millis(500));
        }

        if cancel.load(Ordering::Relaxed) {
            return;
        }

        // Seamless promotion: this preload thread immediately becomes Track B's active playback worker
        // on `standby_deck` with zero buffer copy, zero gap, and zero WASAPI stream reopen!
        self.run_active_playback_loop(
            generation,
            video_id,
            worker,
            output,
            standby_deck,
            pipe,
            resolved,
            duration_ms,
            0,
            true,
        );
    }

    fn try_trigger_crossfade(
        self: &Arc<Self>,
        active_generation: u64,
        active_deck: usize,
        duration_ms: u64,
        pos_ms: u64,
        eof_reached: bool,
        output: &Arc<OutputHandle>,
    ) -> bool {
        let xfade_sec = self.crossfade_seconds.load(Ordering::Acquire);
        let base_eff_ms = effective_crossfade_ms(xfade_sec, duration_ms, None);
        if base_eff_ms == 0 || output.is_crossfade_active() || output.needs_reopen() {
            return false;
        }
        let remaining_ms = duration_ms.saturating_sub(pos_ms);
        if remaining_ms > base_eff_ms && !eof_reached {
            return false;
        }
        let buffered_a_ms = output.buffered_ms(active_deck);
        if remaining_ms > base_eff_ms && buffered_a_ms > base_eff_ms {
            return false;
        }

        let mut drain_rejected: Option<(usize, u64)> = None;
        let promoted = {
            let mut guard = lock_unpoison(&self.state);
            if guard.generation != active_generation
                || guard.pausing
                || guard.player.status != PlayerStatus::Playing
            {
                return false;
            }
            let standby_deck = 1 - active_deck.min(1);
            let ready_match = guard.preload.as_ref().is_some_and(|p| {
                p.preload_ready.load(Ordering::Acquire)
                    && !p.worker.cancel.load(Ordering::Acquire)
                    && p.deck == standby_deck
                    && guard.next_video_id.as_deref() == Some(p.video_id.as_str())
            });
            if !ready_match {
                return false;
            }
            if output.buffered_samples(standby_deck) < output.shared.out_channels {
                return false;
            }

            let meta = guard
                .preload
                .as_ref()
                .and_then(|p| lock_unpoison(&p.metadata).clone());
            let Some(meta) = meta else {
                return false;
            };

            let eff_ms = effective_crossfade_ms(xfade_sec, duration_ms, Some(meta.duration_ms));
            if eff_ms == 0 {
                drain_rejected = guard.cancel_preload();
                None
            } else if remaining_ms > eff_ms && !(eof_reached && buffered_a_ms <= eff_ms) {
                return false;
            } else {
                // Match crossfade duration cleanly to available tail if preload completed slightly late.
                let actual_xfade_ms = if eof_reached {
                    eff_ms.min(buffered_a_ms.max(800))
                } else if remaining_ms > 0 && remaining_ms < eff_ms {
                    remaining_ms.max(800)
                } else {
                    eff_ms
                };
                let total_xfade_frames = ((actual_xfade_ms as u128
                    * output.shared.out_rate as u128)
                    / 1000)
                    .max(1) as u64;

                if !output.start_crossfade(active_deck, standby_deck, total_xfade_frames) {
                    return false;
                }

                let Some(preload) = guard.preload.take() else {
                    return false;
                };
                let next_vid = preload.video_id.clone();
                let next_gen = preload.worker.generation;

                preload.worker.ready.store(true, Ordering::Release);
                preload.promoted.store(true, Ordering::Release);
                preload.notify();

                guard.generation = next_gen;
                guard.cancel_draining();
                guard.draining_worker = guard.worker.take();
                guard.worker = Some(Arc::clone(&preload.worker));
                guard.start_ms = 0;
                if guard.next_video_id.as_deref() == Some(next_vid.as_str()) {
                    guard.next_video_id = None;
                }

                guard.player.video_id = Some(next_vid.clone());
                guard.player.status = PlayerStatus::Playing;
                guard.player.position_ms = 0;
                guard.player.at = now_unix_ms();
                guard.player.duration_ms = meta.duration_ms;
                guard.player.error = None;
                guard.player.ad = false;

                Some((
                    next_vid,
                    meta,
                    guard.player.clone(),
                    standby_deck,
                    actual_xfade_ms,
                    total_xfade_frames,
                ))
            }
        };

        if let Some((deck, gen)) = drain_rejected {
            output.request_deck_drain(deck, gen);
            return false;
        }

        let Some((next_vid, meta, new_state, standby_deck, actual_xfade_ms, total_xfade_frames)) =
            promoted
        else {
            return false;
        };

        log::info!(
            "Crossfading Deck {active_deck} -> Deck {standby_deck} ({actual_xfade_ms}ms, {total_xfade_frames} frames) into {next_vid}"
        );

        if !meta.title.is_empty() || !meta.artist.is_empty() {
            self.update_smtc_metadata(&meta.title, &meta.artist, meta.thumbnail_url.as_deref());
        }
        self.update_smtc_status(SmtcStatus::Playing);
        self.update_smtc_timeline(0, meta.duration_ms);

        // Notify React FIRST so it marks `next_vid` as crossfaded and advances the queue
        // without calling `api.loadTrack`, then emit live Deck B `PlayerState`.
        (self.callbacks.on_crossfaded)(next_vid);
        (self.callbacks.on_state)(new_state);
        true
    }

    fn run_crossfade_tail(
        &self,
        generation: u64,
        my_deck: usize,
        worker: &Arc<WorkerHandle>,
        output: &Arc<OutputHandle>,
        pipe: &mut DecodePipeline,
    ) {
        let cancel = &worker.cancel;
        while !cancel.load(Ordering::Relaxed)
            && !output.needs_reopen()
            && output.is_crossfade_in_progress_from(my_deck, generation)
        {
            if worker.paused.load(Ordering::Acquire) {
                worker.wait_while_paused(Duration::from_millis(100));
                continue;
            }

            match pipe.flush_pending(output, my_deck, generation) {
                PendingPush::Cleared(_) => {}
                PendingPush::RingFull(_) => {
                    worker.wait_cancellable(Duration::from_millis(40));
                    continue;
                }
                PendingPush::Superseded => break,
            }

            if pipe.eof_reached {
                worker.wait_cancellable(Duration::from_millis(25));
                continue;
            }

            match pipe.decode_and_push_one(output, my_deck, generation, cancel) {
                DecodePush::Pushed(_) | DecodePush::Skip => {}
                DecodePush::Eof | DecodePush::Fatal(_) => pipe.eof_reached = true,
                DecodePush::Superseded | DecodePush::Cancelled => break,
            }
        }

        // Cleanly release our outgoing generation & draining_worker slot without disturbing Deck B.
        output.revoke_deck_if_generation(my_deck, generation);
        let mut guard = lock_unpoison(&self.state);
        if guard
            .draining_worker
            .as_ref()
            .is_some_and(|w| w.generation == generation)
        {
            guard.draining_worker = None;
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn reopen_output_for_worker(
        self: &Arc<Self>,
        generation: u64,
        worker: &Arc<WorkerHandle>,
        pipe: &mut DecodePipeline,
        loudness_db: Option<f32>,
        resume_pos: u64,
        reseek: bool,
        context: &str,
    ) -> Option<Arc<OutputHandle>> {
        {
            let mut guard = lock_unpoison(&self.state);
            if guard.generation == generation {
                guard.cancel_draining();
                guard.cancel_preload();
            }
        }
        let output = self.open_and_acquire_output(generation, &worker.cancel, context)?;
        output.set_deck_loudness(0, loudness_db);
        worker.attach_output(&output.shared, 0);
        pipe.reconfigure_output(output.shared.out_rate, output.shared.out_channels);

        let base_ms = if reseek {
            let actual = pipe.seek_with_preroll(resume_pos).unwrap_or(resume_pos);
            pipe.reset_after_seek();
            actual
        } else {
            pipe.clear_pending();
            resume_pos
        };
        worker.base_position_ms.store(base_ms, Ordering::Release);
        worker.frozen_played_frames.store(0, Ordering::Release);
        worker.frozen_latency_ms.store(0, Ordering::Release);
        output.shared.decks[0].played_frames.store(0, Ordering::Release);
        Some(output)
    }

    #[allow(clippy::too_many_arguments)]
    fn run_active_playback_loop(
        self: &Arc<Self>,
        generation: u64,
        video_id: String,
        worker: Arc<WorkerHandle>,
        mut output: Arc<OutputHandle>,
        mut my_deck: usize,
        mut pipe: DecodePipeline,
        resolved: ResolvedAudio,
        duration_ms: u64,
        effective_start_ms: u64,
        already_playing_from_crossfade: bool,
    ) {
        let cancel = Arc::clone(&worker.cancel);

        // Prepare playback tracker for YouTube Music history / watchtime, then drop `resolved`
        // immediately so URL/header/metadata strings are not held for the entire song duration.
        let (loudness_db, playback_tracking) = {
            let ResolvedAudio {
                loudness_db,
                playback_tracking,
                ..
            } = resolved;
            (loudness_db, playback_tracking.unwrap_or_default())
        };
        let mut tracker = PlaybackTracker::new(
            video_id.clone(),
            playback_tracking,
            duration_ms,
            self.http.clone(),
            self.runtime.clone(),
            Arc::clone(&self.callbacks.read_cookie),
        );
        tracker.set_duration_ms(duration_ms);

        // Mark worker ready before transitioning to Playing/Paused.
        worker.ready.store(true, Ordering::Release);

        let mut stream_playing = false;
        let mut started_once = false;
        if already_playing_from_crossfade {
            stream_playing = true;
            started_once = true;
            tracker.on_playback_started(
                0,
                self.volume.load(Ordering::Relaxed),
                self.muted.load(Ordering::Relaxed),
            );
        } else if worker.paused.load(Ordering::Acquire) {
            output.set_silent();
            self.publish_for_generation(generation, |st| {
                st.player.status = PlayerStatus::Paused;
                st.player.position_ms = effective_start_ms;
                st.player.duration_ms = duration_ms;
                st.player.at = now_unix_ms();
                st.player.error = None;
                st.player.ad = false;
            });
            self.update_smtc_status(SmtcStatus::Paused);
            self.update_smtc_timeline(effective_start_ms, duration_ms);
            self.schedule_idle_stream_release();
        } else {
            output.set_playing();
            stream_playing = true;
            started_once = true;
            tracker.on_playback_started(
                effective_start_ms,
                self.volume.load(Ordering::Relaxed),
                self.muted.load(Ordering::Relaxed),
            );
            self.publish_for_generation(generation, |st| {
                st.player.status = PlayerStatus::Playing;
                st.player.position_ms = effective_start_ms;
                st.player.duration_ms = duration_ms;
                st.player.at = now_unix_ms();
                st.player.error = None;
                st.player.ad = false;
            });
            self.update_smtc_status(SmtcStatus::Playing);
            self.update_smtc_timeline(effective_start_ms, duration_ms);
        }

        let mut last_emit = Instant::now();
        let mut last_tracker_check = Instant::now();
        let mut last_smtc_timeline = Instant::now();
        let mut last_preload_check = Instant::now() - Duration::from_secs(1);

        let calc_pos = |out: &OutputHandle, deck: usize| -> u64 {
            worker.position_ms_for_shared(Some(&out.shared), deck, effective_start_ms, duration_ms)
        };

        while !cancel.load(Ordering::Relaxed) {
            // (a) Handle pause/resume transitions with smooth 10ms micro-fades on the persistent stream.
            let want_paused = worker.paused.load(Ordering::Acquire);
            if want_paused && stream_playing {
                output.request_pause();
                output.wait_fade_complete(&cancel, Duration::from_millis(60));
                worker.freeze_position();
                stream_playing = false;
                let pos = calc_pos(&output, my_deck);
                tracker.on_pause(pos);
                self.publish_for_generation(generation, |st| {
                    st.player.status = PlayerStatus::Paused;
                    st.player.position_ms = pos;
                    st.player.at = now_unix_ms();
                });
                self.update_smtc_status(SmtcStatus::Paused);
                self.update_smtc_timeline(pos, duration_ms);
                self.schedule_idle_stream_release();
            } else if !want_paused && !stream_playing {
                self.output.bump_idle_seq();
                // If the persistent WASAPI stream was released during a >30s idle pause
                // (or encountered a device error), seamlessly reopen & re-seek to exact position.
                if output.needs_reopen() {
                    let resume_pos = calc_pos(&output, my_deck);
                    let Some(reopened) = self.reopen_output_for_worker(
                        generation,
                        &worker,
                        &mut pipe,
                        loudness_db,
                        resume_pos,
                        true,
                        "resume reopen",
                    ) else {
                        return;
                    };
                    output = reopened;
                    my_deck = 0;
                }

                // Pre-buffer up to ~80 ms while still in MODE_SILENT if ring buffer is low.
                let target_prebuf = prebuffer_target_samples(
                    output.shared.out_rate,
                    output.shared.out_channels,
                    output.shared.ring_capacity,
                );
                let buffered = output.buffered_samples(my_deck);
                match pipe.prebuffer_into(
                    &output,
                    my_deck,
                    generation,
                    target_prebuf,
                    buffered,
                    &cancel,
                    None,
                ) {
                    PrebufferOutcome::Ready(_) => {}
                    PrebufferOutcome::Superseded | PrebufferOutcome::Cancelled => return,
                    PrebufferOutcome::Fatal(msg) => {
                        log::warn!("Audio decode error during resume prebuffer on {video_id}: {msg}");
                        self.fail_generation(generation, ERR_CRASHED.to_string());
                        return;
                    }
                }

                if cancel.load(Ordering::Relaxed) || !self.is_current_generation(generation, &cancel) {
                    return;
                }

                output.set_playing();
                stream_playing = true;
                let pos = calc_pos(&output, my_deck);
                if !started_once {
                    started_once = true;
                    tracker.on_playback_started(
                        pos,
                        self.volume.load(Ordering::Relaxed),
                        self.muted.load(Ordering::Relaxed),
                    );
                } else {
                    tracker.on_resume(pos);
                }
                self.publish_for_generation(generation, |st| {
                    st.player.status = PlayerStatus::Playing;
                    st.player.position_ms = pos;
                    st.player.at = now_unix_ms();
                });
                self.update_smtc_status(SmtcStatus::Playing);
                self.update_smtc_timeline(pos, duration_ms);
                last_emit = Instant::now();
            }

            // (b) Handle seek requests (works whether playing or paused; 10ms fade-out -> drain both decks -> seek -> prebuffer -> 10ms fade-in).
            let seek_req = worker.seek_request_ms.swap(-1, Ordering::AcqRel);
            if seek_req >= 0 {
                let old_pos = calc_pos(&output, my_deck);
                let target_ms = if duration_ms > 0 {
                    (seek_req as u64).min(duration_ms)
                } else {
                    seek_req as u64
                };

                if !output.needs_reopen()
                    && !output.flush_and_hold_silent(my_deck, generation, &cancel)
                {
                    if !self.is_current_generation(generation, &cancel) {
                        return;
                    }
                    if !output.needs_reopen() {
                        log::warn!("Seek flush timed out on {video_id}; failing generation cleanly");
                        self.fail_generation(generation, ERR_CRASHED.to_string());
                        return;
                    }
                }

                let actual_ms = pipe.seek_with_preroll(target_ms).unwrap_or(target_ms);
                pipe.reset_after_seek();

                worker.base_position_ms.store(actual_ms, Ordering::Release);
                worker.frozen_played_frames.store(0, Ordering::Release);
                worker.frozen_latency_ms.store(0, Ordering::Release);
                output.shared.decks[my_deck]
                    .played_frames
                    .store(0, Ordering::Release);

                if stream_playing && !output.needs_reopen() {
                    // Pre-buffer ~80 ms of post-seek audio while callback holds silence, then fade in smoothly!
                    let target_prebuf = prebuffer_target_samples(
                        output.shared.out_rate,
                        output.shared.out_channels,
                        output.shared.ring_capacity,
                    );
                    match pipe.prebuffer_into(
                        &output,
                        my_deck,
                        generation,
                        target_prebuf,
                        0,
                        &cancel,
                        None,
                    ) {
                        PrebufferOutcome::Ready(_) => {}
                        PrebufferOutcome::Superseded | PrebufferOutcome::Cancelled => return,
                        PrebufferOutcome::Fatal(msg) => {
                            log::warn!("Audio decode error after seek on {video_id}: {msg}");
                            self.fail_generation(generation, ERR_CRASHED.to_string());
                            return;
                        }
                    }
                    if !cancel.load(Ordering::Relaxed)
                        && self.is_current_generation(generation, &cancel)
                    {
                        output.set_playing();
                    }
                }

                tracker.on_seek(old_pos, actual_ms, stream_playing);
                self.publish_for_generation(generation, |st| {
                    st.player.position_ms = actual_ms;
                    st.player.at = now_unix_ms();
                });
                self.update_smtc_timeline(actual_ms, duration_ms);
                let now = Instant::now();
                last_emit = now;
                last_smtc_timeline = now;
                last_preload_check = now - Duration::from_secs(1);
            }

            // (c) Recover seamlessly if the audio output device was disconnected/invalidated mid-track.
            if stream_playing && output.shared.stream_errored.load(Ordering::Acquire) {
                let pos = calc_pos(&output, my_deck);
                log::warn!("WASAPI device invalidated mid-playback on {video_id}; attempting seamless reopen");
                let Some(reopened) = self.reopen_output_for_worker(
                    generation,
                    &worker,
                    &mut pipe,
                    loudness_db,
                    pos,
                    false,
                    "device recovery",
                ) else {
                    return;
                };
                output = reopened;
                my_deck = 0;
                output.set_playing();
            }

            // (d) Periodic UI clock heartbeat, 30s watchtime reporting, and SMTC timeline sync.
            let mut loop_now: Option<Instant> = None;
            let mut loop_pos: Option<u64> = None;
            if stream_playing {
                let now = Instant::now();
                loop_now = Some(now);
                let emit_due = now.saturating_duration_since(last_emit) >= EMIT_INTERVAL;
                let tracker_due =
                    now.saturating_duration_since(last_tracker_check) >= TRACKER_CHECK_INTERVAL;
                let smtc_due =
                    now.saturating_duration_since(last_smtc_timeline) >= SMTC_TIMELINE_INTERVAL;
                if emit_due || tracker_due || smtc_due {
                    let pos = calc_pos(&output, my_deck);
                    loop_pos = Some(pos);
                    if emit_due {
                        self.publish_for_generation(generation, |st| {
                            st.player.status = PlayerStatus::Playing;
                            st.player.position_ms = pos;
                            st.player.duration_ms = duration_ms;
                            st.player.at = now_unix_ms();
                        });
                        last_emit = now;
                    }
                    if tracker_due {
                        tracker.maybe_report_periodic(pos);
                        last_tracker_check = now;
                    }
                    if smtc_due {
                        self.update_smtc_timeline(pos, duration_ms);
                        last_smtc_timeline = now;
                    }
                }
            }

            // (e) Park cleanly while paused (~0% CPU, instant wake on play/seek/cancel via Condvar).
            if !stream_playing {
                worker.wait_while_paused(Duration::from_millis(250));
                continue;
            }

            // (e2) Dual-deck natural-end crossfade preload & trigger check.
            // Runs BEFORE ring-full sleep so crossfade fires on exact schedule even when the 2s ring is full!
            if duration_ms > 0 {
                let pos = loop_pos.unwrap_or_else(|| calc_pos(&output, my_deck));
                let now = loop_now.unwrap_or_else(Instant::now);
                if now.saturating_duration_since(last_preload_check) >= Duration::from_millis(150) {
                    self.maybe_start_preload(
                        generation,
                        &video_id,
                        my_deck,
                        duration_ms,
                        pos,
                        &output,
                    );
                    last_preload_check = now;
                }
                if self.try_trigger_crossfade(
                    generation,
                    my_deck,
                    duration_ms,
                    pos,
                    pipe.eof_reached,
                    &output,
                ) {
                    // Finalize YouTube playbackTracking watchtime ping for Deck A immediately at crossfade start!
                    tracker.on_ended(pos);
                    self.run_crossfade_tail(generation, my_deck, &worker, &output, &mut pipe);
                    return;
                }
            }

            // (f) Push any buffered resampled audio into the lock-free ring buffer (whole frames only).
            match pipe.flush_pending(&output, my_deck, generation) {
                PendingPush::Cleared(_) => {}
                PendingPush::RingFull(_) => {
                    // Ring buffer is full (2000 ms buffered) — park on Condvar so pause/seek/cancel
                    // wake in <1 ms while steady playback wakes at ~12 Hz instead of 125 Hz.
                    // Tighten to 16 ms only when approaching the crossfade trigger window.
                    let mut wait_ms = 80u64;
                    if duration_ms > 0 {
                        let xfade_sec = self.crossfade_seconds.load(Ordering::Relaxed);
                        let eff_ms = effective_crossfade_ms(xfade_sec, duration_ms, None);
                        if eff_ms > 0 {
                            let pos = loop_pos.unwrap_or_else(|| calc_pos(&output, my_deck));
                            if duration_ms.saturating_sub(pos) <= eff_ms.saturating_add(500) {
                                wait_ms = 16;
                            }
                        }
                    }
                    worker.wait_cancellable(Duration::from_millis(wait_ms));
                    continue;
                }
                PendingPush::Superseded => return,
            }

            // (g) If demuxer hit EOF, wait until the ring buffer drains completely, then emit Ended
            // while keeping the persistent WASAPI stream warm & silent for gapless next-track start!
            if pipe.eof_reached {
                let rem_ring_ms = output.buffered_ms(my_deck);
                if rem_ring_ms == 0 && output.is_ring_empty(my_deck) {
                    // Small tail grace period for WASAPI hardware output buffer to finish playing.
                    sleep_thread_cancellable(Duration::from_millis(40), &cancel);
                    if cancel.load(Ordering::Relaxed)
                        || worker.seek_request_ms.load(Ordering::Acquire) >= 0
                    {
                        continue;
                    }
                    output.set_silent();
                    let final_pos = if duration_ms > 0 {
                        duration_ms
                    } else {
                        calc_pos(&output, my_deck)
                    };
                    tracker.on_ended(final_pos);
                    worker.finished.store(true, Ordering::SeqCst);
                    let mut drain_preload: Option<(usize, u64)> = None;
                    self.publish_for_generation(generation, |st| {
                        drain_preload = st.cancel_preload();
                        st.player.status = PlayerStatus::Ended;
                        st.player.position_ms = final_pos;
                        st.player.duration_ms = duration_ms.max(final_pos);
                        st.player.at = now_unix_ms();
                        st.player.error = None;
                        st.player.ad = false;
                    });
                    if let Some((deck, gen)) = drain_preload {
                        output.request_deck_drain(deck, gen);
                    }
                    self.update_smtc_status(SmtcStatus::Stopped);
                    self.update_smtc_timeline(final_pos, duration_ms.max(final_pos));
                    self.schedule_idle_stream_release();
                    return;
                }
                let drain_wait = (rem_ring_ms / 2).clamp(12, 80);
                worker.wait_cancellable(Duration::from_millis(drain_wait));
                continue;
            }

            // (h) Decode next audio packet from Symphonia.
            match pipe.decode_and_push_one(&output, my_deck, generation, &cancel) {
                DecodePush::Pushed(_) | DecodePush::Skip => {}
                DecodePush::Eof => pipe.eof_reached = true,
                DecodePush::Superseded => return,
                DecodePush::Cancelled => break,
                DecodePush::Fatal(msg) => {
                    log::warn!("Fatal audio decode error on {video_id}: {msg}");
                    self.fail_generation(generation, ERR_CRASHED.to_string());
                    return;
                }
            }
        }

        // Clean worker exit on cancel/dispose/track switch — NEVER stop or drop the persistent
        // WASAPI stream here; `load()`/`dispose()` already initiated the smooth 10ms ramp-out!
        tracker.on_stop(calc_pos(&output, my_deck));
    }

    fn open_and_probe_with_fallback(
        &self,
        resolved: &mut ResolvedAudio,
        cookie: &str,
        quality: AudioQuality,
        cancel: &Arc<AtomicBool>,
        cancel_rx: Option<watch::Receiver<bool>>,
    ) -> Result<OpenedStream, OpenProbeError> {
        #[cfg(all(debug_assertions, feature = "e2e"))]
        if crate::e2e::enabled() && resolved.url.is_empty() {
            let path = std::path::PathBuf::from(std::env::var_os("APPDATA").unwrap()).join("silent.m4a");
            let source = std::fs::File::open(path).map_err(|_| OpenProbeError::Unavailable)?;
            return probe_source(resolved, MediaSourceStream::new(Box::new(source), Default::default()));
        }
        let first = open_and_probe_stream(
            resolved,
            &self.http,
            &self.runtime,
            cancel,
            cancel_rx.clone(),
        );
        match first {
            Ok(opened) => Ok(opened),
            Err(OpenProbeError::Cancelled) => Err(OpenProbeError::Cancelled),
            Err(first_err) if resolved.source != ResolveSource::YtDlp => {
                log::info!(
                    "Direct stream open/probe failed ({first_err:?}) for {}; retrying via yt-dlp",
                    resolved.video_id
                );
                let fallback = self
                    .runtime
                    .block_on(resolver::resolve_via_yt_dlp_only(
                        &self.http,
                        &resolved.video_id,
                        cookie,
                        quality,
                        cancel,
                    ))
                    .map_err(|err| match err {
                        resolver::ResolveError::Cancelled => OpenProbeError::Cancelled,
                        resolver::ResolveError::Offline(_) => OpenProbeError::Offline,
                        _ => first_err,
                    })?;
                *resolved = fallback;
                open_and_probe_stream(resolved, &self.http, &self.runtime, cancel, cancel_rx)
            }
            Err(err) => Err(err),
        }
    }
}

struct OpenedStream {
    format: Box<dyn FormatReader>,
    track_id: u32,
    codec_params: CodecParameters,
    time_base: Option<TimeBase>,
    decoder: Box<dyn Decoder>,
}

enum PendingPush {
    Cleared(usize),
    RingFull(usize),
    Superseded,
}

enum DecodePush {
    Pushed(usize),
    Skip,
    Eof,
    Cancelled,
    Superseded,
    Fatal(String),
}

enum PrebufferOutcome {
    Ready(usize),
    Superseded,
    Cancelled,
    Fatal(String),
}

/// Encapsulates per-track Symphonia decode, channel mapping, resampling, and ring-buffer pushing
/// (replaces 5 duplicated decode/prebuffer/tail loops across `EngineInner`).
struct DecodePipeline {
    opened: OpenedStream,
    sample_buf: Option<SampleBuffer<f32>>,
    mapped_buf: Vec<f32>,
    resampler: LinearResampler,
    resampled_buf: Vec<f32>,
    pending_offset: usize,
    eof_reached: bool,
    consecutive_decode_errors: u32,
    out_rate: u32,
    out_channels: usize,
}

impl DecodePipeline {
    fn new(opened: OpenedStream, out_rate: u32, out_channels: usize) -> Self {
        let init_in_rate = opened.codec_params.sample_rate.unwrap_or(out_rate);
        Self {
            opened,
            sample_buf: None,
            mapped_buf: Vec::with_capacity(8192),
            resampler: LinearResampler::new(init_in_rate, out_rate, out_channels),
            resampled_buf: Vec::with_capacity(8192),
            pending_offset: 0,
            eof_reached: false,
            consecutive_decode_errors: 0,
            out_rate,
            out_channels,
        }
    }

    fn reconfigure_output(&mut self, out_rate: u32, out_channels: usize) {
        self.out_rate = out_rate;
        self.out_channels = out_channels;
        self.resampler = LinearResampler::new(
            self.opened.codec_params.sample_rate.unwrap_or(out_rate),
            out_rate,
            out_channels,
        );
    }

    fn clear_pending(&mut self) {
        self.resampled_buf.clear();
        self.pending_offset = 0;
    }

    fn reset_after_seek(&mut self) {
        self.resampler.reset();
        self.clear_pending();
        self.eof_reached = false;
        self.consecutive_decode_errors = 0;
    }

    fn seek_with_preroll(&mut self, target_ms: u64) -> Option<u64> {
        seek_with_preroll(
            self.opened.format.as_mut(),
            self.opened.decoder.as_mut(),
            self.opened.track_id,
            self.opened.codec_params.codec,
            self.opened.time_base,
            target_ms,
        )
    }

    fn flush_pending(&mut self, output: &OutputHandle, deck: usize, generation: u64) -> PendingPush {
        if self.pending_offset + self.out_channels <= self.resampled_buf.len() {
            let Some(pushed) = output.try_push_for_generation(
                deck,
                generation,
                &self.resampled_buf[self.pending_offset..],
                self.out_channels,
            ) else {
                return PendingPush::Superseded;
            };
            self.pending_offset += pushed;
            if self.pending_offset + self.out_channels <= self.resampled_buf.len() {
                return PendingPush::RingFull(pushed);
            }
            self.clear_pending();
            PendingPush::Cleared(pushed)
        } else {
            if !self.resampled_buf.is_empty() {
                self.clear_pending();
            }
            PendingPush::Cleared(0)
        }
    }

    fn decode_and_push_one(
        &mut self,
        output: &OutputHandle,
        deck: usize,
        generation: u64,
        cancel: &AtomicBool,
    ) -> DecodePush {
        match decode_next_packet_to_resampled(
            self.opened.format.as_mut(),
            self.opened.decoder.as_mut(),
            self.opened.track_id,
            self.out_rate,
            self.out_channels,
            cancel,
            &mut self.sample_buf,
            &mut self.mapped_buf,
            &mut self.resampler,
            &mut self.resampled_buf,
            &mut self.consecutive_decode_errors,
        ) {
            DecodeStep::Samples => {
                let Some(pushed) = output.try_push_for_generation(
                    deck,
                    generation,
                    &self.resampled_buf,
                    self.out_channels,
                ) else {
                    return DecodePush::Superseded;
                };
                self.pending_offset = pushed;
                if self.pending_offset >= self.resampled_buf.len() {
                    self.clear_pending();
                }
                DecodePush::Pushed(pushed)
            }
            DecodeStep::Skip => DecodePush::Skip,
            DecodeStep::Eof => DecodePush::Eof,
            DecodeStep::Cancelled => DecodePush::Cancelled,
            DecodeStep::Fatal(msg) => DecodePush::Fatal(msg),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn prebuffer_into(
        &mut self,
        output: &OutputHandle,
        deck: usize,
        generation: u64,
        target_samples: usize,
        initial_buffered: usize,
        cancel: &AtomicBool,
        stop_if_paused: Option<&AtomicBool>,
    ) -> PrebufferOutcome {
        let mut buffered = initial_buffered;
        while buffered < target_samples
            && !self.eof_reached
            && !cancel.load(Ordering::Relaxed)
            && !stop_if_paused.is_some_and(|p| p.load(Ordering::Acquire))
        {
            if self.pending_offset + self.out_channels <= self.resampled_buf.len() {
                match self.flush_pending(output, deck, generation) {
                    PendingPush::Cleared(n) => buffered += n,
                    PendingPush::RingFull(n) => {
                        buffered += n;
                        if n == 0 {
                            break;
                        }
                    }
                    PendingPush::Superseded => return PrebufferOutcome::Superseded,
                }
                continue;
            }
            match self.decode_and_push_one(output, deck, generation, cancel) {
                DecodePush::Pushed(n) => {
                    buffered += n;
                    if !self.resampled_buf.is_empty() {
                        break;
                    }
                }
                DecodePush::Skip => continue,
                DecodePush::Eof => {
                    self.eof_reached = true;
                    break;
                }
                DecodePush::Superseded => return PrebufferOutcome::Superseded,
                DecodePush::Cancelled => return PrebufferOutcome::Cancelled,
                DecodePush::Fatal(msg) => return PrebufferOutcome::Fatal(msg),
            }
        }
        PrebufferOutcome::Ready(buffered)
    }
}

fn calc_time_to_ms(t: Time) -> u64 {
    let frac_ms = if t.frac.is_finite() && t.frac > 0.0 {
        (t.frac * 1000.0).round() as u64
    } else {
        0
    };
    t.seconds.saturating_mul(1000).saturating_add(frac_ms)
}

fn resolve_track_duration_ms(resolved: &ResolvedAudio, opened: &OpenedStream) -> u64 {
    if resolved.duration_ms > 0 {
        return resolved.duration_ms;
    }
    opened
        .codec_params
        .n_frames
        .and_then(|n_frames| {
            if let Some(tb) = opened.time_base {
                Some(calc_time_to_ms(tb.calc_time(n_frames)))
            } else {
                opened
                    .codec_params
                    .sample_rate
                    .filter(|&sr| sr > 0)
                    .map(|sr| n_frames.saturating_mul(1000) / sr as u64)
            }
        })
        .unwrap_or(0)
}

#[derive(Debug, Clone, Copy)]
enum OpenProbeError {
    Cancelled,
    Unavailable,
    Offline,
}

#[cfg(all(debug_assertions, feature = "e2e"))]
fn fixture_audio(video_id: &str) -> ResolvedAudio {
    ResolvedAudio {
        video_id: video_id.to_string(), url: String::new(), headers: Vec::new(),
        title: String::new(), artist: String::new(), duration_ms: 12_000,
        thumbnail_url: None, itag: None, bitrate: 0, mime_type: Some("audio/mp4".into()),
        content_length: None, initial_chunk: None, loudness_db: None,
        playback_tracking: None, source: ResolveSource::InnerTube("local-test"),
    }
}

fn open_and_probe_stream(
    resolved: &ResolvedAudio,
    http: &reqwest::Client,
    runtime: &tokio::runtime::Handle,
    cancel: &Arc<AtomicBool>,
    cancel_rx: Option<watch::Receiver<bool>>,
) -> Result<OpenedStream, OpenProbeError> {
    let source = HttpRangeMediaSource::open_with_initial_chunk(
        resolved.url.clone(),
        resolved.headers.clone(),
        resolved.content_length,
        resolved.initial_chunk.clone(),
        http.clone(),
        runtime.clone(),
        Arc::clone(cancel),
        cancel_rx,
    )
    .map_err(|err| match err {
        SourceOpenError::Cancelled => OpenProbeError::Cancelled,
        SourceOpenError::Forbidden(_) | SourceOpenError::HttpStatus(_) => {
            OpenProbeError::Unavailable
        }
        SourceOpenError::Network(_) => OpenProbeError::Offline,
    })?;

    let mss = MediaSourceStream::new(Box::new(source), MediaSourceStreamOptions::default());
    probe_source(resolved, mss)
}

fn probe_source(resolved: &ResolvedAudio, mss: MediaSourceStream) -> Result<OpenedStream, OpenProbeError> {
    let mut hint = Hint::new();
    if let Some(ext) = resolved.hint_extension() {
        hint.with_extension(ext);
    }

    let probed = symphonia::default::get_probe()
        .format(
            &hint,
            mss,
            &FormatOptions {
                enable_gapless: true,
                ..Default::default()
            },
            &MetadataOptions::default(),
        )
        .map_err(|err| {
            log::warn!("Symphonia probe failed for {}: {err}", resolved.video_id);
            OpenProbeError::Unavailable
        })?;

    let format = probed.format;
    let track = format
        .tracks()
        .iter()
        .find(|t| {
            t.codec_params.codec != CODEC_TYPE_NULL
                && (t.codec_params.codec == CODEC_TYPE_OPUS
                    || t.codec_params.sample_rate.is_some()
                    || t.codec_params.channels.is_some())
        })
        .or_else(|| {
            format
                .default_track()
                .filter(|t| t.codec_params.codec != CODEC_TYPE_NULL)
        });

    let Some(track) = track else {
        log::warn!("No decodable audio track found for {}", resolved.video_id);
        return Err(OpenProbeError::Unavailable);
    };

    let track_id = track.id;
    let codec_params = track.codec_params.clone();
    let time_base = codec_params.time_base;

    let decoder = opus_decoder::codec_registry()
        .make(&codec_params, &DecoderOptions::default())
        .map_err(|err| {
            log::warn!(
                "Symphonia decoder init failed for {} (codec={:?}): {err}",
                resolved.video_id,
                codec_params.codec
            );
            OpenProbeError::Unavailable
        })?;

    log::info!(
        "Opened audio stream for {} via {:?}: itag={:?} bitrate={}kbps mime={:?} codec={:?} rate={:?}Hz",
        resolved.video_id,
        resolved.source,
        resolved.itag,
        resolved.bitrate / 1000,
        resolved.mime_type,
        codec_params.codec,
        codec_params.sample_rate
    );

    Ok(OpenedStream {
        format,
        track_id,
        codec_params,
        time_base,
        decoder,
    })
}

impl Drop for EngineInner {
    fn drop(&mut self) {
        let ap = lock_unpoison(&self.airplay).take();
        if let Some(ap) = ap {
            ap.shutdown();
        }
        {
            let mut guard = lock_unpoison(&self.state);
            let next_gen = guard.alloc_generation();
            guard.generation = next_gen;
            if let Some(worker) = guard.worker.take() {
                worker.cancel_and_wake();
            }
            guard.cancel_draining();
            guard.cancel_preload();
        }
        self.output.shutdown();
    }
}

enum DecodeStep {
    Samples,
    Skip,
    Eof,
    Cancelled,
    Fatal(String),
}

#[allow(clippy::too_many_arguments)]
fn decode_next_packet_to_resampled(
    format: &mut dyn FormatReader,
    decoder: &mut dyn Decoder,
    track_id: u32,
    out_rate: u32,
    out_channels: usize,
    cancel: &AtomicBool,
    sample_buf: &mut Option<SampleBuffer<f32>>,
    mapped_buf: &mut Vec<f32>,
    resampler: &mut LinearResampler,
    resampled_buf: &mut Vec<f32>,
    consecutive_decode_errors: &mut u32,
) -> DecodeStep {
    let packet = match format.next_packet() {
        Ok(pkt) => pkt,
        Err(SymphoniaError::IoError(ref err)) if err.kind() == io::ErrorKind::UnexpectedEof => {
            return DecodeStep::Eof;
        }
        Err(SymphoniaError::IoError(ref err))
            if err.kind() == io::ErrorKind::Interrupted && cancel.load(Ordering::Relaxed) =>
        {
            return DecodeStep::Cancelled;
        }
        Err(SymphoniaError::ResetRequired) => {
            decoder.reset();
            return DecodeStep::Skip;
        }
        Err(err) => {
            if cancel.load(Ordering::Relaxed) {
                return DecodeStep::Cancelled;
            }
            return DecodeStep::Fatal(format!("demux error: {err}"));
        }
    };

    if packet.track_id() != track_id {
        return DecodeStep::Skip;
    }

    match decoder.decode(&packet) {
        Ok(audio_buf) => {
            *consecutive_decode_errors = 0;
            let spec = *audio_buf.spec();
            let raw_channels = spec.channels.count();
            let raw_rate = spec.rate;
            let frames = audio_buf.frames();
            if frames == 0 || !is_valid_decoded_spec(raw_channels, raw_rate) {
                log::debug!(
                    "Skipping invalid decoded audio packet (channels={raw_channels}, rate={raw_rate}, frames={frames})"
                );
                return DecodeStep::Skip;
            }
            let in_channels = raw_channels;
            let in_rate = raw_rate;

            resampler.reconfigure(in_rate, out_rate, out_channels);
            // Fast path when sample rates match (e.g. Opus 48 kHz -> WASAPI 48 kHz): map directly
            // into `resampled_buf`, bypassing both `mapped_buf` and the passthrough resampler copy.
            let passthrough = in_rate == out_rate;
            let dst = if passthrough {
                resampled_buf.clear();
                &mut *resampled_buf
            } else {
                mapped_buf.clear();
                &mut *mapped_buf
            };
            match audio_buf {
                AudioBufferRef::F32(buf) => {
                    map_planar_f32_channels(&buf, in_channels, out_channels, dst);
                }
                other => {
                    let capacity = (other.capacity() as u64).max(frames as u64);
                    let needed_samples = frames * in_channels;
                    if sample_buf
                        .as_ref()
                        .is_none_or(|b| b.capacity() < needed_samples)
                    {
                        *sample_buf = None;
                    }
                    let sbuf = sample_buf
                        .get_or_insert_with(|| SampleBuffer::<f32>::new(capacity, spec));
                    sbuf.copy_interleaved_ref(other);
                    map_channels(sbuf.samples(), in_channels, out_channels, dst);
                }
            }
            if !passthrough {
                resampled_buf.clear();
                resampler.process(mapped_buf, resampled_buf);
            }
            if resampled_buf.is_empty() {
                DecodeStep::Skip
            } else {
                DecodeStep::Samples
            }
        }
        Err(SymphoniaError::DecodeError(msg)) => {
            *consecutive_decode_errors += 1;
            log::debug!(
                "Skipping corrupt audio packet ({}): {msg}",
                *consecutive_decode_errors
            );
            if *consecutive_decode_errors >= 16 {
                DecodeStep::Fatal(format!("too many decode errors: {msg}"))
            } else {
                DecodeStep::Skip
            }
        }
        Err(SymphoniaError::ResetRequired) => {
            decoder.reset();
            DecodeStep::Skip
        }
        Err(SymphoniaError::IoError(ref err))
            if err.kind() == io::ErrorKind::Interrupted && cancel.load(Ordering::Relaxed) =>
        {
            DecodeStep::Cancelled
        }
        Err(err) => {
            if cancel.load(Ordering::Relaxed) {
                DecodeStep::Cancelled
            } else {
                DecodeStep::Fatal(format!("decode error: {err}"))
            }
        }
    }
}

struct DeckShared {
    owner_generation: AtomicU64,
    played_frames: AtomicU64,
    drain_requested: AtomicBool,
    loudness_db_bits: AtomicU32,
}

impl DeckShared {
    fn new() -> Self {
        Self {
            owner_generation: AtomicU64::new(0),
            played_frames: AtomicU64::new(0),
            drain_requested: AtomicBool::new(false),
            loudness_db_bits: AtomicU32::new(f32::NAN.to_bits()),
        }
    }

    fn loudness_db(&self) -> Option<f32> {
        let val = f32::from_bits(self.loudness_db_bits.load(Ordering::Relaxed));
        if val.is_finite() {
            Some(val)
        } else {
            None
        }
    }
}

struct OutputSharedState {
    mode: AtomicU8,
    fade_complete: AtomicBool,
    active_deck: AtomicU8,
    decks: [DeckShared; 2],
    xfade_state: AtomicU8,
    xfade_from_deck: AtomicU8,
    xfade_to_deck: AtomicU8,
    xfade_total_frames: AtomicU64,
    volume: Arc<AtomicU8>,
    muted: Arc<AtomicBool>,
    hardware_volume: AtomicBool,
    output_latency_ms: AtomicU32,
    normalize: Arc<AtomicBool>,
    eq_gains_bits: Arc<[AtomicU32; EQ_BAND_COUNT]>,
    eq_generation: Arc<AtomicU64>,
    stream_errored: AtomicBool,
    closed: AtomicBool,
    out_rate: u32,
    out_channels: usize,
    ring_capacity: usize,
}

fn default_eq_gains_bits() -> Arc<[AtomicU32; EQ_BAND_COUNT]> {
    Arc::new(std::array::from_fn(|_| AtomicU32::new(0.0_f32.to_bits())))
}

impl OutputSharedState {
    #[cfg(test)]
    fn new(
        out_rate: u32,
        out_channels: usize,
        ring_capacity: usize,
        volume: Arc<AtomicU8>,
        muted: Arc<AtomicBool>,
    ) -> Self {
        Self::new_with_dsp(
            out_rate,
            out_channels,
            ring_capacity,
            volume,
            muted,
            Arc::new(AtomicBool::new(false)),
            default_eq_gains_bits(),
            Arc::new(AtomicU64::new(0)),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn new_with_dsp(
        out_rate: u32,
        out_channels: usize,
        ring_capacity: usize,
        volume: Arc<AtomicU8>,
        muted: Arc<AtomicBool>,
        normalize: Arc<AtomicBool>,
        eq_gains_bits: Arc<[AtomicU32; EQ_BAND_COUNT]>,
        eq_generation: Arc<AtomicU64>,
    ) -> Self {
        Self {
            mode: AtomicU8::new(MODE_SILENT),
            fade_complete: AtomicBool::new(true),
            active_deck: AtomicU8::new(0),
            decks: [DeckShared::new(), DeckShared::new()],
            xfade_state: AtomicU8::new(XFADE_IDLE),
            xfade_from_deck: AtomicU8::new(0),
            xfade_to_deck: AtomicU8::new(1),
            xfade_total_frames: AtomicU64::new(0),
            volume,
            muted,
            hardware_volume: AtomicBool::new(false),
            output_latency_ms: AtomicU32::new(0),
            normalize,
            eq_gains_bits,
            eq_generation,
            stream_errored: AtomicBool::new(false),
            closed: AtomicBool::new(false),
            out_rate: out_rate.max(1),
            out_channels: out_channels.max(1),
            ring_capacity,
        }
    }
}

struct OutputHandle {
    producers: [Mutex<rtrb::Producer<f32>>; 2],
    shared: Arc<OutputSharedState>,
}

impl OutputHandle {
    fn set_deck_loudness(&self, deck: usize, loudness_db: Option<f32>) {
        let bits = loudness_db
            .filter(|v| v.is_finite())
            .unwrap_or(f32::NAN)
            .to_bits();
        self.shared.decks[deck.min(1)]
            .loudness_db_bits
            .store(bits, Ordering::Release);
    }
    fn request_flush(&self) {
        // Immediately revoke producer ownership on BOTH decks so neither primary nor preload
        // workers can push any more frames, then ask the WASAPI callback to perform a 10ms
        // fade-out, cancel any active crossfade, and drain both ring buffers lock-free.
        self.shared.decks[0].owner_generation.store(0, Ordering::Release);
        self.shared.decks[1].owner_generation.store(0, Ordering::Release);
        self.shared.fade_complete.store(false, Ordering::Release);
        self.shared.mode.store(MODE_FLUSHING, Ordering::Release);
    }

    fn request_deck_drain(&self, deck: usize, expected_gen: u64) {
        let idx = deck.min(1);
        if expected_gen == 0 {
            self.shared.decks[idx]
                .owner_generation
                .store(0, Ordering::Release);
            self.shared.decks[idx]
                .drain_requested
                .store(true, Ordering::Release);
        } else if self.shared.decks[idx]
            .owner_generation
            .compare_exchange(expected_gen, 0, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            self.shared.decks[idx]
                .drain_requested
                .store(true, Ordering::Release);
        }
    }

    fn revoke_deck_if_generation(&self, deck: usize, expected_gen: u64) {
        let idx = deck.min(1);
        let _ = self.shared.decks[idx].owner_generation.compare_exchange(
            expected_gen,
            0,
            Ordering::AcqRel,
            Ordering::Acquire,
        );
    }

    fn request_pause(&self) {
        self.shared.fade_complete.store(false, Ordering::Release);
        self.shared.mode.store(MODE_PAUSING, Ordering::Release);
    }

    fn set_playing(&self) {
        self.shared.mode.store(MODE_PLAYING, Ordering::Release);
    }

    fn set_silent(&self) {
        self.shared.mode.store(MODE_SILENT, Ordering::Release);
    }

    fn needs_reopen(&self) -> bool {
        self.shared.closed.load(Ordering::Acquire)
            || self.shared.stream_errored.load(Ordering::Acquire)
    }

    fn is_ring_empty(&self, deck: usize) -> bool {
        let guard = lock_unpoison(&self.producers[deck.min(1)]);
        guard.slots() >= self.shared.ring_capacity
    }

    fn buffered_samples(&self, deck: usize) -> usize {
        let guard = lock_unpoison(&self.producers[deck.min(1)]);
        self.shared.ring_capacity.saturating_sub(guard.slots())
    }

    fn buffered_ms(&self, deck: usize) -> u64 {
        let samples = self.buffered_samples(deck);
        let frames = (samples / self.shared.out_channels.max(1)) as u64;
        frames.saturating_mul(1000) / (self.shared.out_rate as u64).max(1)
    }

    fn is_crossfade_active(&self) -> bool {
        self.shared.xfade_state.load(Ordering::Acquire) != XFADE_IDLE
    }

    fn is_crossfade_in_progress_from(&self, from_deck: usize, generation: u64) -> bool {
        let idx = from_deck.min(1);
        self.shared.xfade_state.load(Ordering::Acquire) != XFADE_IDLE
            && self.shared.xfade_from_deck.load(Ordering::Acquire) == idx as u8
            && self.shared.decks[idx].owner_generation.load(Ordering::Acquire) == generation
    }

    fn start_crossfade(&self, from_deck: usize, to_deck: usize, total_frames: u64) -> bool {
        let from = from_deck.min(1);
        let to = to_deck.min(1);
        if from == to || total_frames == 0 || self.needs_reopen() {
            return false;
        }
        if self.shared.xfade_state.load(Ordering::Acquire) != XFADE_IDLE {
            return false;
        }
        self.shared.decks[to]
            .played_frames
            .store(0, Ordering::Release);
        self.shared.decks[to]
            .drain_requested
            .store(false, Ordering::Release);
        self.shared
            .xfade_from_deck
            .store(from as u8, Ordering::Release);
        self.shared
            .xfade_to_deck
            .store(to as u8, Ordering::Release);
        self.shared
            .xfade_total_frames
            .store(total_frames, Ordering::Release);
        self.shared
            .xfade_state
            .store(XFADE_START, Ordering::Release);
        true
    }

    fn wait_fade_complete(&self, cancel: &AtomicBool, timeout: Duration) {
        let start = Instant::now();
        while !self.shared.fade_complete.load(Ordering::Acquire) && start.elapsed() < timeout {
            if cancel.load(Ordering::Relaxed)
                || self.shared.closed.load(Ordering::Acquire)
                || self.shared.stream_errored.load(Ordering::Acquire)
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// Generation barrier for primary Deck 0 acquisition: ensures the previous track's 10ms fade-out
    /// AND complete drain of BOTH ring buffers have finished BEFORE assigning `owner_generation`
    /// and entering `MODE_SILENT` for clean pre-buffering. Prevents old/new track sample interleaving.
    fn acquire_for_generation<F>(&self, generation: u64, cancel: &AtomicBool, is_current: F) -> bool
    where
        F: Fn() -> bool,
    {
        for _ in 0..3 {
            if !is_current() || self.needs_reopen() {
                return false;
            }
            // Wait for any in-flight flush/fade-out to complete before locking producers.
            if self.shared.mode.load(Ordering::Acquire) == MODE_FLUSHING {
                self.wait_fade_complete(cancel, Duration::from_millis(120));
            }
            if !is_current() || self.needs_reopen() {
                return false;
            }

            // Always lock deck 0 then deck 1 to preserve a strict lock ordering.
            let g0 = lock_unpoison(&self.producers[0]);
            let g1 = lock_unpoison(&self.producers[1]);
            if !is_current() || self.needs_reopen() {
                return false;
            }
            let rings_empty =
                g0.slots() >= self.shared.ring_capacity && g1.slots() >= self.shared.ring_capacity;
            let mode = self.shared.mode.load(Ordering::Acquire);
            let faded = mode == MODE_SILENT || self.shared.fade_complete.load(Ordering::Acquire);
            if rings_empty && faded && self.shared.xfade_state.load(Ordering::Acquire) == XFADE_IDLE
            {
                self.shared.mode.store(MODE_SILENT, Ordering::Release);
                self.shared.active_deck.store(0, Ordering::Release);
                self.shared.decks[0]
                    .drain_requested
                    .store(false, Ordering::Release);
                self.shared.decks[1]
                    .drain_requested
                    .store(false, Ordering::Release);
                self.shared.decks[0]
                    .played_frames
                    .store(0, Ordering::Release);
                self.shared.decks[1]
                    .played_frames
                    .store(0, Ordering::Release);
                self.shared.decks[1]
                    .owner_generation
                    .store(0, Ordering::Release);
                self.shared.decks[0]
                    .owner_generation
                    .store(generation, Ordering::Release);
                return true;
            }
            // Stray frames or non-zero envelope still present: re-trigger flush and wait.
            self.shared.decks[0]
                .owner_generation
                .store(0, Ordering::Release);
            self.shared.decks[1]
                .owner_generation
                .store(0, Ordering::Release);
            self.shared.fade_complete.store(false, Ordering::Release);
            self.shared.mode.store(MODE_FLUSHING, Ordering::Release);
            drop(g1);
            drop(g0);
            self.wait_fade_complete(cancel, Duration::from_millis(120));
        }
        false
    }

    /// Acquires the non-active standby deck for background crossfade preloading WITHOUT
    /// pausing, flushing, or interrupting the currently playing primary deck!
    fn acquire_standby_deck(&self, deck: usize, generation: u64, cancel: &AtomicBool) -> bool {
        let idx = deck.min(1);
        let deadline = Instant::now() + Duration::from_millis(300);
        while !cancel.load(Ordering::Relaxed) && !self.needs_reopen() && Instant::now() < deadline {
            if self.shared.xfade_state.load(Ordering::Acquire) != XFADE_IDLE
                || self.shared.active_deck.load(Ordering::Acquire) == idx as u8
            {
                std::thread::sleep(Duration::from_millis(5));
                continue;
            }

            let guard = lock_unpoison(&self.producers[idx]);
            if cancel.load(Ordering::Relaxed) || self.needs_reopen() {
                return false;
            }
            if self.shared.xfade_state.load(Ordering::Acquire) != XFADE_IDLE
                || self.shared.active_deck.load(Ordering::Acquire) == idx as u8
            {
                drop(guard);
                std::thread::sleep(Duration::from_millis(5));
                continue;
            }

            if guard.slots() >= self.shared.ring_capacity
                && !self.shared.decks[idx]
                    .drain_requested
                    .load(Ordering::Acquire)
            {
                self.shared.decks[idx]
                    .played_frames
                    .store(0, Ordering::Release);
                self.shared.decks[idx]
                    .owner_generation
                    .store(generation, Ordering::Release);
                return true;
            }

            // Leftover frames from a previous track or cancelled preload: ask the running
            // WASAPI callback to drain this standby deck lock-free without touching active_deck.
            self.shared.decks[idx]
                .owner_generation
                .store(0, Ordering::Release);
            self.shared.decks[idx]
                .drain_requested
                .store(true, Ordering::Release);
            drop(guard);
            std::thread::sleep(Duration::from_millis(4));
        }
        false
    }

    /// Smoothly fades out the current playback/crossfade (10ms), drains ALL frames from BOTH
    /// ring buffers, and transitions to `MODE_SILENT` with `deck` active while keeping `generation`
    /// as owner of `deck`. Returns `true` ONLY once both rings are verified empty and `fade_complete`
    /// has cleared callback crossfade state (AD-09).
    fn flush_and_hold_silent(&self, deck: usize, generation: u64, cancel: &AtomicBool) -> bool {
        let idx = deck.min(1);
        let other = 1 - idx;
        for _ in 0..3 {
            if cancel.load(Ordering::Relaxed)
                || self.needs_reopen()
                || self.shared.decks[idx]
                    .owner_generation
                    .load(Ordering::Acquire)
                    != generation
            {
                return false;
            }
            self.shared.decks[other]
                .owner_generation
                .store(0, Ordering::Release);
            self.shared.fade_complete.store(false, Ordering::Release);
            self.shared.mode.store(MODE_FLUSHING, Ordering::Release);
            self.wait_fade_complete(cancel, Duration::from_millis(120));
            if cancel.load(Ordering::Relaxed)
                || self.needs_reopen()
                || self.shared.decks[idx]
                    .owner_generation
                    .load(Ordering::Acquire)
                    != generation
            {
                return false;
            }
            let g0 = lock_unpoison(&self.producers[0]);
            let g1 = lock_unpoison(&self.producers[1]);
            if self.shared.decks[idx]
                .owner_generation
                .load(Ordering::Acquire)
                != generation
                || self.needs_reopen()
            {
                return false;
            }
            let rings_empty =
                g0.slots() >= self.shared.ring_capacity && g1.slots() >= self.shared.ring_capacity;
            let fade_done = self.shared.fade_complete.load(Ordering::Acquire)
                && self.shared.xfade_state.load(Ordering::Acquire) == XFADE_IDLE;
            if rings_empty && fade_done {
                self.shared.active_deck.store(idx as u8, Ordering::Release);
                self.shared.decks[0]
                    .drain_requested
                    .store(false, Ordering::Release);
                self.shared.decks[1]
                    .drain_requested
                    .store(false, Ordering::Release);
                self.shared.mode.store(MODE_SILENT, Ordering::Release);
                return true;
            }
            drop(g1);
            drop(g0);
        }
        false
    }

    /// Pushes whole frames into `deck`'s ring buffer ONLY if `generation` is still its exclusive
    /// owner. Returns `None` if a newer generation has superseded this worker.
    fn try_push_for_generation(
        &self,
        deck: usize,
        generation: u64,
        samples: &[f32],
        channels: usize,
    ) -> Option<usize> {
        let idx = deck.min(1);
        let mut guard = lock_unpoison(&self.producers[idx]);
        if self.shared.decks[idx]
            .owner_generation
            .load(Ordering::Acquire)
            != generation
            || self.shared.closed.load(Ordering::Acquire)
        {
            return None;
        }
        Some(push_frames(&mut guard, samples, channels))
    }
}

enum OutputHostCmd {
    Open {
        volume: Arc<AtomicU8>,
        muted: Arc<AtomicBool>,
        normalize: Arc<AtomicBool>,
        eq_gains_bits: Arc<[AtomicU32; EQ_BAND_COUNT]>,
        eq_generation: Arc<AtomicU64>,
        reply: std::sync::mpsc::Sender<Result<Arc<OutputHandle>, String>>,
    },
    Close {
        ack: std::sync::mpsc::Sender<()>,
    },
    Shutdown,
}

/// Manages a SINGLE persistent `cpal::Stream` on a dedicated owner thread (keeping `cpal::Stream`
/// thread-local and avoiding Windows WASAPI teardown/recreation clicks across track switches
/// and dual-deck crossfades).
struct AudioOutputHost {
    volume: Arc<AtomicU8>,
    muted: Arc<AtomicBool>,
    normalize: Arc<AtomicBool>,
    eq_gains_bits: Arc<[AtomicU32; EQ_BAND_COUNT]>,
    eq_generation: Arc<AtomicU64>,
    active: Mutex<Option<Arc<OutputHandle>>>,
    cmd_tx: Mutex<Option<std::sync::mpsc::Sender<OutputHostCmd>>>,
    airplay_mode: AtomicBool,
    open_count: AtomicU64,
    idle_seq: AtomicU64,
}

impl AudioOutputHost {
    fn new(
        volume: Arc<AtomicU8>,
        muted: Arc<AtomicBool>,
        normalize: Arc<AtomicBool>,
        eq_gains_bits: Arc<[AtomicU32; EQ_BAND_COUNT]>,
        eq_generation: Arc<AtomicU64>,
    ) -> Self {
        Self {
            volume,
            muted,
            normalize,
            eq_gains_bits,
            eq_generation,
            active: Mutex::new(None),
            cmd_tx: Mutex::new(None),
            airplay_mode: AtomicBool::new(false),
            open_count: AtomicU64::new(0),
            idle_seq: AtomicU64::new(0),
        }
    }

    fn is_airplay_mode(&self) -> bool {
        self.airplay_mode.load(Ordering::Acquire)
    }

    fn activate_airplay_sink(&self, lead_ms: u32) -> PcmPullFn {
        // Close any existing WASAPI or previous AirPlay handle cleanly first so local audio stops completely.
        self.fade_out_and_close();

        let out_rate = AIRPLAY_SAMPLE_RATE;
        let out_channels = AIRPLAY_CHANNELS;
        let ring_capacity = aligned_ring_capacity(out_rate, out_channels);
        let (prod_a, cons_a) = RingBuffer::<f32>::new(ring_capacity);
        let (prod_b, cons_b) = RingBuffer::<f32>::new(ring_capacity);

        let shared = Arc::new(OutputSharedState::new_with_dsp(
            out_rate,
            out_channels,
            ring_capacity,
            Arc::clone(&self.volume),
            Arc::clone(&self.muted),
            Arc::clone(&self.normalize),
            Arc::clone(&self.eq_gains_bits),
            Arc::clone(&self.eq_generation),
        ));
        shared.hardware_volume.store(true, Ordering::Release);
        shared.output_latency_ms.store(lead_ms, Ordering::Release);

        let init_vol = if shared.muted.load(Ordering::Relaxed) {
            0.0
        } else {
            1.0
        };
        let mut ctx =
            AudioCallbackContext::new([cons_a, cons_b], Arc::clone(&shared), init_vol, 0.0);
        let gain_step = 1.0 / ((out_rate as f32 * GAIN_RAMP_MS / 1000.0).max(1.0));
        let env_step = 1.0 / ((out_rate as f32 * FADE_RAMP_MS / 1000.0).max(1.0));

        let handle = Arc::new(OutputHandle {
            producers: [Mutex::new(prod_a), Mutex::new(prod_b)],
            shared,
        });

        self.airplay_mode.store(true, Ordering::Release);
        {
            let mut active_guard = lock_unpoison(&self.active);
            *active_guard = Some(handle);
        }
        self.open_count.fetch_add(1, Ordering::Release);

        Box::new(move |out: &mut [f32]| {
            render_audio_callback(&mut ctx, out, gain_step, env_step);
        })
    }

    fn deactivate_airplay_sink(&self) {
        self.airplay_mode.store(false, Ordering::Release);
        self.fade_out_and_close();
    }

    fn bump_idle_seq(&self) -> u64 {
        self.idle_seq.fetch_add(1, Ordering::SeqCst).wrapping_add(1)
    }

    fn current_idle_seq(&self) -> u64 {
        self.idle_seq.load(Ordering::SeqCst)
    }

    #[cfg(test)]
    fn stream_open_count(&self) -> u64 {
        self.open_count.load(Ordering::Acquire)
    }

    fn ensure_thread(&self) -> Result<std::sync::mpsc::Sender<OutputHostCmd>, String> {
        let mut guard = lock_unpoison(&self.cmd_tx);
        if let Some(tx) = guard.as_ref() {
            return Ok(tx.clone());
        }
        let (tx, rx) = std::sync::mpsc::channel::<OutputHostCmd>();
        std::thread::Builder::new()
            .name("ytm-wasapi-owner".to_string())
            .spawn(move || {
                let mut stream: Option<cpal::Stream> = None;
                while let Ok(cmd) = rx.recv() {
                    match cmd {
                        OutputHostCmd::Open {
                            volume,
                            muted,
                            normalize,
                            eq_gains_bits,
                            eq_generation,
                            reply,
                        } => {
                            // Drop any previous errored/stale stream before opening a fresh one.
                            stream.take();
                            let res = open_persistent_wasapi_stream(
                                volume,
                                muted,
                                normalize,
                                eq_gains_bits,
                                eq_generation,
                            );
                            match res {
                                Ok((s, handle)) => {
                                    stream = Some(s);
                                    let _ = reply.send(Ok(handle));
                                }
                                Err(err) => {
                                    let _ = reply.send(Err(err));
                                }
                            }
                        }
                        OutputHostCmd::Close { ack } => {
                            stream.take();
                            let _ = ack.send(());
                        }
                        OutputHostCmd::Shutdown => {
                            stream.take();
                            break;
                        }
                    }
                }
            })
            .map_err(|e| format!("failed to spawn WASAPI owner thread: {e}"))?;
        *guard = Some(tx.clone());
        Ok(tx)
    }

    fn ensure_open(&self) -> Result<Arc<OutputHandle>, String> {
        let mut active_guard = lock_unpoison(&self.active);
        if let Some(existing) = active_guard.as_ref() {
            if !existing.needs_reopen() {
                return Ok(Arc::clone(existing));
            }
            existing.shared.closed.store(true, Ordering::Release);
            active_guard.take();
        }

        if self.airplay_mode.load(Ordering::Acquire) {
            return Err("AirPlay 출력 스트림이 아직 준비되지 않았습니다.".to_string());
        }

        let tx = self.ensure_thread()?;
        let (reply_tx, reply_rx) = std::sync::mpsc::channel();
        tx.send(OutputHostCmd::Open {
            volume: Arc::clone(&self.volume),
            muted: Arc::clone(&self.muted),
            normalize: Arc::clone(&self.normalize),
            eq_gains_bits: Arc::clone(&self.eq_gains_bits),
            eq_generation: Arc::clone(&self.eq_generation),
            reply: reply_tx,
        })
        .map_err(|_| "WASAPI owner thread stopped".to_string())?;

        let handle = reply_rx
            .recv()
            .map_err(|_| "WASAPI owner thread dropped reply".to_string())??;
        self.open_count.fetch_add(1, Ordering::Release);
        *active_guard = Some(Arc::clone(&handle));
        Ok(handle)
    }

    fn request_flush(&self) {
        if let Some(handle) = lock_unpoison(&self.active).as_ref() {
            handle.request_flush();
        }
    }

    fn request_deck_drain(&self, deck: usize, expected_gen: u64) {
        if let Some(handle) = lock_unpoison(&self.active).as_ref() {
            handle.request_deck_drain(deck, expected_gen);
        }
    }

    fn request_pause(&self) {
        if let Some(handle) = lock_unpoison(&self.active).as_ref() {
            handle.request_pause();
        }
    }

    fn close_if_idle(&self, expected_idle_seq: u64) {
        if self.airplay_mode.load(Ordering::Acquire) {
            return;
        }
        if self.idle_seq.load(Ordering::SeqCst) != expected_idle_seq {
            return;
        }
        let handle = {
            let mut guard = lock_unpoison(&self.active);
            if self.idle_seq.load(Ordering::SeqCst) != expected_idle_seq {
                return;
            }
            guard.take()
        };
        if let Some(h) = handle {
            self.finish_close_handle(h);
        }
    }

    fn fade_out_and_close(&self) {
        let handle = lock_unpoison(&self.active).take();
        if let Some(h) = handle {
            self.finish_close_handle(h);
        }
    }

    fn finish_close_handle(&self, handle: Arc<OutputHandle>) {
        // If not already silent, smoothly fade out over 10ms before tearing down IAudioClient.
        if handle.shared.mode.load(Ordering::Acquire) != MODE_SILENT {
            handle.request_flush();
            let start = Instant::now();
            while !handle.shared.fade_complete.load(Ordering::Acquire)
                && !handle.shared.stream_errored.load(Ordering::Acquire)
                && start.elapsed() < Duration::from_millis(50)
            {
                std::thread::sleep(Duration::from_millis(2));
            }
        }
        handle.shared.closed.store(true, Ordering::Release);
        let tx = lock_unpoison(&self.cmd_tx).clone();
        if let Some(tx) = tx {
            let (ack_tx, ack_rx) = std::sync::mpsc::channel();
            if tx.send(OutputHostCmd::Close { ack: ack_tx }).is_ok() {
                let _ = ack_rx.recv_timeout(Duration::from_millis(500));
            }
        }
    }

    fn shutdown(&self) {
        self.fade_out_and_close();
        let tx = lock_unpoison(&self.cmd_tx).take();
        if let Some(tx) = tx {
            let _ = tx.send(OutputHostCmd::Shutdown);
        }
    }
}

fn open_persistent_wasapi_stream(
    volume: Arc<AtomicU8>,
    muted: Arc<AtomicBool>,
    normalize: Arc<AtomicBool>,
    eq_gains_bits: Arc<[AtomicU32; EQ_BAND_COUNT]>,
    eq_generation: Arc<AtomicU64>,
) -> Result<(cpal::Stream, Arc<OutputHandle>), String> {
    let host = cpal::default_host();
    let device = host
        .default_output_device()
        .ok_or_else(|| "No default audio output device available".to_string())?;
    let supported_config = device
        .default_output_config()
        .map_err(|err| format!("Failed to query default audio output config: {err}"))?;

    let sample_format = supported_config.sample_format();
    let out_channels = supported_config.channels().max(1) as usize;
    let out_rate = supported_config.sample_rate().0.max(1);
    let stream_config: cpal::StreamConfig = supported_config.into();

    let ring_capacity = aligned_ring_capacity(out_rate, out_channels);
    let (prod_a, cons_a) = RingBuffer::<f32>::new(ring_capacity);
    let (prod_b, cons_b) = RingBuffer::<f32>::new(ring_capacity);
    let shared = Arc::new(OutputSharedState::new_with_dsp(
        out_rate,
        out_channels,
        ring_capacity,
        volume,
        muted,
        normalize,
        eq_gains_bits,
        eq_generation,
    ));

    let init_vol = if shared.muted.load(Ordering::Relaxed) {
        0.0
    } else {
        (shared.volume.load(Ordering::Relaxed).min(100) as f32) / 100.0
    };

    let ctx = AudioCallbackContext::new([cons_a, cons_b], Arc::clone(&shared), init_vol, 0.0);

    let stream = build_output_stream(&device, &stream_config, sample_format, ctx)?;
    stream
        .play()
        .map_err(|err| format!("Persistent WASAPI stream.play() failed: {err}"))?;

    let handle = Arc::new(OutputHandle {
        producers: [Mutex::new(prod_a), Mutex::new(prod_b)],
        shared,
    });
    Ok((stream, handle))
}

const CALLBACK_BLOCK_SAMPLES: usize = 512;

struct AudioCallbackContext {
    consumers: [rtrb::Consumer<f32>; 2],
    shared: Arc<OutputSharedState>,
    volume_gain: f32,
    transport_env: f32,
    last_frames: [Vec<f32>; 2],
    last_mixed_frame: Vec<f32>,
    work_frame: Vec<f32>,
    deck_norm_gain: [f32; 2],
    last_normalize_enabled: bool,
    last_loudness_bits: [u32; 2],
    cached_target_norm: [f32; 2],
    eq: GraphicEq,
    eq_gen: u64,
    xfade_active: bool,
    xfade_from: usize,
    xfade_to: usize,
    xfade_pos: u64,
    xfade_total: u64,
    xfade_stepper: EqualPowerStepper,
    deck_a_env: f32,
    deck_b_env: f32,
}

impl AudioCallbackContext {
    fn new(
        consumers: [rtrb::Consumer<f32>; 2],
        shared: Arc<OutputSharedState>,
        volume_gain: f32,
        transport_env: f32,
    ) -> Self {
        let channels = shared.out_channels.max(1);
        let mut eq = GraphicEq::new(shared.out_rate, channels);
        let eq_gen = shared.eq_generation.load(Ordering::Acquire);
        let gains = std::array::from_fn(|i| {
            f32::from_bits(shared.eq_gains_bits[i].load(Ordering::Relaxed))
        });
        eq.set_gains(gains);
        let normalize = shared.normalize.load(Ordering::Relaxed);
        let bits0 = shared.decks[0].loudness_db_bits.load(Ordering::Relaxed);
        let bits1 = shared.decks[1].loudness_db_bits.load(Ordering::Relaxed);
        let init_norm = [
            loudness_gain(shared.decks[0].loudness_db(), normalize),
            loudness_gain(shared.decks[1].loudness_db(), normalize),
        ];
        Self {
            consumers,
            shared,
            volume_gain,
            transport_env,
            last_frames: [vec![0.0; channels], vec![0.0; channels]],
            last_mixed_frame: vec![0.0; channels],
            work_frame: vec![0.0; channels],
            deck_norm_gain: init_norm,
            last_normalize_enabled: normalize,
            last_loudness_bits: [bits0, bits1],
            cached_target_norm: init_norm,
            eq,
            eq_gen,
            xfade_active: false,
            xfade_from: 0,
            xfade_to: 1,
            xfade_pos: 0,
            xfade_total: 0,
            xfade_stepper: EqualPowerStepper::IDLE,
            deck_a_env: 1.0,
            deck_b_env: 1.0,
        }
    }

    #[inline(always)]
    fn step_gains(&mut self, target_vol: f32, target_norm: [f32; 2], step: f32) {
        step_gains_into(
            &mut self.volume_gain,
            &mut self.deck_norm_gain,
            target_vol,
            target_norm,
            step,
        );
    }

    #[inline(always)]
    fn reset_fade_state(&mut self, clear_both_decks: bool, active_deck: usize) {
        if clear_both_decks {
            self.last_frames[0].fill(0.0);
            self.last_frames[1].fill(0.0);
        } else {
            self.last_frames[active_deck].fill(0.0);
        }
        self.last_mixed_frame.fill(0.0);
        self.eq.reset_state();
    }

    #[inline(always)]
    fn finish_crossfade(&mut self, active_deck: &mut usize, sync_mixed: bool) {
        let from = self.xfade_from;
        let to = self.xfade_to;
        self.xfade_active = false;
        self.shared.active_deck.store(to as u8, Ordering::Release);
        self.shared.decks[from]
            .drain_requested
            .store(true, Ordering::Release);
        self.shared.xfade_state.store(XFADE_IDLE, Ordering::Release);
        if sync_mixed {
            let norm_to = self.deck_norm_gain[to];
            for (lm, &lf) in self
                .last_mixed_frame
                .iter_mut()
                .zip(self.last_frames[to].iter())
            {
                *lm = lf * norm_to;
            }
        }
        *active_deck = to;
    }

    #[inline(always)]
    fn render_single_deck_frame<T>(
        &mut self,
        active_deck: usize,
        frame: &mut [T],
        total_gain: f32,
        channels: usize,
    ) where
        T: SizedSample + FromSample<f32>,
    {
        render_single_deck_frame_into(
            self.deck_norm_gain[active_deck],
            &self.last_frames[active_deck],
            &mut self.last_mixed_frame,
            &mut self.work_frame,
            &mut self.eq,
            frame,
            total_gain,
            channels,
        );
    }

    #[inline(always)]
    fn render_xfade_frame<T>(
        &mut self,
        frame: &mut [T],
        gain_a: f32,
        gain_b: f32,
        master: f32,
        channels: usize,
    ) where
        T: SizedSample + FromSample<f32>,
    {
        let from = self.xfade_from;
        let to = self.xfade_to;
        let eff_a = gain_a * smoothstep(self.deck_a_env) * self.deck_norm_gain[from];
        let eff_b = gain_b * smoothstep(self.deck_b_env) * self.deck_norm_gain[to];
        for c in 0..channels {
            let mixed = self.last_frames[from][c] * eff_a + self.last_frames[to][c] * eff_b;
            self.last_mixed_frame[c] = mixed;
            self.work_frame[c] = mixed;
        }
        self.eq.process_frame(&mut self.work_frame);
        for (slot, &w) in frame.iter_mut().zip(&self.work_frame[..channels]) {
            *slot = T::from_sample(soft_clamp_sample(w * master));
        }
    }

    #[inline]
    fn sync_eq_if_changed(&mut self) {
        let gen = self.shared.eq_generation.load(Ordering::Acquire);
        if gen != self.eq_gen {
            self.eq_gen = gen;
            let gains = std::array::from_fn(|i| {
                f32::from_bits(self.shared.eq_gains_bits[i].load(Ordering::Relaxed))
            });
            self.eq.set_gains(gains);
        }
    }

    #[inline]
    fn target_norm_cached(&mut self) -> [f32; 2] {
        let normalize = self.shared.normalize.load(Ordering::Relaxed);
        let bits0 = self.shared.decks[0].loudness_db_bits.load(Ordering::Relaxed);
        let bits1 = self.shared.decks[1].loudness_db_bits.load(Ordering::Relaxed);
        if normalize != self.last_normalize_enabled
            || bits0 != self.last_loudness_bits[0]
            || bits1 != self.last_loudness_bits[1]
        {
            self.last_normalize_enabled = normalize;
            self.last_loudness_bits = [bits0, bits1];
            let db0 = {
                let v = f32::from_bits(bits0);
                if v.is_finite() { Some(v) } else { None }
            };
            let db1 = {
                let v = f32::from_bits(bits1);
                if v.is_finite() { Some(v) } else { None }
            };
            self.cached_target_norm = [
                loudness_gain(db0, normalize),
                loudness_gain(db1, normalize),
            ];
        }
        self.cached_target_norm
    }
}

fn build_output_stream(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    sample_format: SampleFormat,
    ctx: AudioCallbackContext,
) -> Result<cpal::Stream, String> {
    match sample_format {
        SampleFormat::F32 => build_typed_stream::<f32>(device, config, ctx),
        SampleFormat::F64 => build_typed_stream::<f64>(device, config, ctx),
        SampleFormat::I16 => build_typed_stream::<i16>(device, config, ctx),
        SampleFormat::U16 => build_typed_stream::<u16>(device, config, ctx),
        SampleFormat::I32 => build_typed_stream::<i32>(device, config, ctx),
        SampleFormat::U32 => build_typed_stream::<u32>(device, config, ctx),
        SampleFormat::I8 => build_typed_stream::<i8>(device, config, ctx),
        SampleFormat::U8 => build_typed_stream::<u8>(device, config, ctx),
        SampleFormat::I64 => build_typed_stream::<i64>(device, config, ctx),
        SampleFormat::U64 => build_typed_stream::<u64>(device, config, ctx),
        other => Err(format!("Unsupported WASAPI sample format: {other:?}")),
    }
}

fn aligned_ring_capacity(out_rate: u32, out_channels: usize) -> usize {
    let ch = out_channels.max(1);
    let ring_frames = ((out_rate as usize * RING_BUFFER_MS) / 1000).max(4096);
    ring_frames * ch
}

fn prebuffer_target_samples(out_rate: u32, out_channels: usize, ring_capacity: usize) -> usize {
    let ch = out_channels.max(1);
    let frames = ((out_rate as usize * PREBUFFER_MS) / 1000).max(512);
    (frames * ch).min(ring_capacity / 2)
}

fn crossfade_prebuffer_target_samples(
    out_rate: u32,
    out_channels: usize,
    ring_capacity: usize,
) -> usize {
    let ch = out_channels.max(1);
    let frames = ((out_rate as usize * CROSSFADE_PREBUFFER_MS) / 1000).max(1024);
    let max_aligned = (ring_capacity / ch).saturating_sub(64) * ch;
    (frames * ch).min(max_aligned)
}

#[inline]
fn smoothstep(t: f32) -> f32 {
    let x = t.clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

#[inline]
fn step_toward(current: f32, target: f32, max_step: f32) -> f32 {
    let diff = target - current;
    if diff.abs() <= max_step {
        target
    } else if diff > 0.0 {
        current + max_step
    } else {
        current - max_step
    }
}

#[inline]
fn consume_or_hold_last_frame(
    consumer: &mut rtrb::Consumer<f32>,
    last_frame: &mut [f32],
    channels: usize,
) -> bool {
    if consumer.slots() >= channels {
        if let Ok(chunk) = consumer.read_chunk(channels) {
            let (first, second) = chunk.as_slices();
            for (dst, &s) in last_frame
                .iter_mut()
                .zip(first.iter().chain(second.iter()))
            {
                *dst = sanitize_sample(s);
            }
            chunk.commit_all();
            return true;
        }
    }
    false
}

#[inline]
fn drain_whole_frames(consumer: &mut rtrb::Consumer<f32>, channels: usize) {
    let avail = (consumer.slots() / channels) * channels;
    if avail > 0 {
        if let Ok(chunk) = consumer.read_chunk(avail) {
            chunk.commit_all();
        }
    }
}

#[inline]
fn read_slice_pair(first: &[f32], second: &[f32], offset: usize, dst: &mut [f32]) {
    let n = dst.len();
    if offset + n <= first.len() {
        dst.copy_from_slice(&first[offset..offset + n]);
    } else if offset >= first.len() {
        let s_off = offset - first.len();
        dst.copy_from_slice(&second[s_off..s_off + n]);
    } else {
        let first_part = first.len() - offset;
        dst[..first_part].copy_from_slice(&first[offset..]);
        dst[first_part..].copy_from_slice(&second[..n - first_part]);
    }
}

#[inline(always)]
fn step_gains_into(
    volume_gain: &mut f32,
    deck_norm_gain: &mut [f32; 2],
    target_vol: f32,
    target_norm: [f32; 2],
    step: f32,
) {
    *volume_gain = step_toward(*volume_gain, target_vol, step);
    deck_norm_gain[0] = step_toward(deck_norm_gain[0], target_norm[0], step);
    deck_norm_gain[1] = step_toward(deck_norm_gain[1], target_norm[1], step);
}

#[inline(always)]
#[allow(clippy::too_many_arguments)]
fn render_single_deck_frame_into<T>(
    norm: f32,
    last_frame: &[f32],
    last_mixed_frame: &mut [f32],
    work_frame: &mut [f32],
    eq: &mut GraphicEq,
    frame: &mut [T],
    total_gain: f32,
    channels: usize,
) where
    T: SizedSample + FromSample<f32>,
{
    if eq.is_active() {
        for c in 0..channels {
            let s = last_frame[c] * norm;
            last_mixed_frame[c] = s;
            work_frame[c] = s;
        }
        eq.process_frame(work_frame);
        for (slot, &w) in frame.iter_mut().zip(&work_frame[..channels]) {
            *slot = T::from_sample(soft_clamp_sample(w * total_gain));
        }
    } else {
        for (slot, (&lf, lm)) in frame
            .iter_mut()
            .zip(last_frame.iter().zip(last_mixed_frame.iter_mut()))
        {
            let s = lf * norm;
            *lm = s;
            *slot = T::from_sample(sanitize_sample(s * total_gain));
        }
    }
}

#[inline(always)]
#[allow(clippy::too_many_arguments)]
fn render_fade_out_mode<T>(
    ctx: &mut AudioCallbackContext,
    aligned_out: &mut [T],
    total_frames: usize,
    channels: usize,
    active_deck: &mut usize,
    frames_consumed: &mut [u64; 2],
    target_vol: f32,
    target_norm: [f32; 2],
    gain_step_per_frame: f32,
    env_step_per_frame: f32,
    is_flushing: bool,
) where
    T: SizedSample + FromSample<f32>,
{
    let finish_zero = |ctx: &mut AudioCallbackContext, rem_frames: usize| {
        ctx.volume_gain = target_vol;
        if is_flushing {
            ctx.deck_norm_gain = target_norm;
        } else {
            let step_all = gain_step_per_frame * rem_frames as f32;
            ctx.deck_norm_gain[0] = step_toward(ctx.deck_norm_gain[0], target_norm[0], step_all);
            ctx.deck_norm_gain[1] = step_toward(ctx.deck_norm_gain[1], target_norm[1], step_all);
            ctx.shared.fade_complete.store(true, Ordering::Release);
        }
    };

    if ctx.transport_env == 0.0 {
        aligned_out.fill(T::EQUILIBRIUM);
        finish_zero(ctx, total_frames);
        return;
    }

    for f_idx in 0..total_frames {
        if ctx.transport_env == 0.0 {
            aligned_out[f_idx * channels..].fill(T::EQUILIBRIUM);
            finish_zero(ctx, total_frames - f_idx);
            break;
        }
        let frame = &mut aligned_out[f_idx * channels..(f_idx + 1) * channels];
        ctx.step_gains(target_vol, target_norm, gain_step_per_frame);

        if ctx.xfade_active {
            let from = ctx.xfade_from;
            let to = ctx.xfade_to;
            let (gain_a, gain_b) = if is_flushing {
                ctx.xfade_stepper.current(ctx.xfade_pos, ctx.xfade_total)
            } else {
                ctx.xfade_stepper.next_gains(ctx.xfade_pos, ctx.xfade_total)
            };
            let got_a = consume_or_hold_last_frame(
                &mut ctx.consumers[from],
                &mut ctx.last_frames[from],
                channels,
            );
            let got_b = consume_or_hold_last_frame(
                &mut ctx.consumers[to],
                &mut ctx.last_frames[to],
                channels,
            );
            if !is_flushing {
                if got_a {
                    frames_consumed[from] += 1;
                }
                if got_b {
                    frames_consumed[to] += 1;
                }
            }
            ctx.transport_env = (ctx.transport_env - env_step_per_frame).max(0.0);
            let master = smoothstep(ctx.transport_env) * ctx.volume_gain;
            ctx.render_xfade_frame(frame, gain_a, gain_b, master, channels);
            if !is_flushing {
                ctx.xfade_pos += 1;
                if ctx.xfade_pos >= ctx.xfade_total {
                    ctx.finish_crossfade(active_deck, false);
                }
            }
            if ctx.transport_env == 0.0 {
                if is_flushing {
                    ctx.reset_fade_state(true, *active_deck);
                    ctx.xfade_active = false;
                } else {
                    ctx.last_mixed_frame.fill(0.0);
                    ctx.eq.reset_state();
                    ctx.shared.fade_complete.store(true, Ordering::Release);
                }
            }
        } else {
            let deck = *active_deck;
            if consume_or_hold_last_frame(
                &mut ctx.consumers[deck],
                &mut ctx.last_frames[deck],
                channels,
            ) && !is_flushing
            {
                frames_consumed[deck] += 1;
            }
            ctx.transport_env = (ctx.transport_env - env_step_per_frame).max(0.0);
            let total_gain = smoothstep(ctx.transport_env) * ctx.volume_gain;
            ctx.render_single_deck_frame(deck, frame, total_gain, channels);
            if ctx.transport_env == 0.0 {
                ctx.reset_fade_state(is_flushing, deck);
                if !is_flushing {
                    ctx.shared.fade_complete.store(true, Ordering::Release);
                }
            }
        }
    }
}

#[inline]
fn render_audio_callback<T>(
    ctx: &mut AudioCallbackContext,
    output: &mut [T],
    gain_step_per_frame: f32,
    env_step_per_frame: f32,
) where
    T: SizedSample + FromSample<f32>,
{
    let channels = ctx.shared.out_channels.max(1);
    let total_frames = output.len() / channels;
    let aligned_samples = total_frames * channels;
    if aligned_samples < output.len() {
        output[aligned_samples..].fill(T::EQUILIBRIUM);
    }
    let aligned_out = &mut output[..aligned_samples];

    ctx.sync_eq_if_changed();
    let target_norm = ctx.target_norm_cached();

    let mode = ctx.shared.mode.load(Ordering::Acquire);
    let mut active_deck = (ctx.shared.active_deck.load(Ordering::Acquire) as usize).min(1);
    let target_vol = if ctx.shared.muted.load(Ordering::Relaxed) {
        0.0
    } else if ctx.shared.hardware_volume.load(Ordering::Relaxed) {
        1.0
    } else {
        (ctx.shared.volume.load(Ordering::Relaxed).min(100) as f32) / 100.0
    };

    // Latch any pending crossfade trigger unless we are currently flushing/aborting.
    if mode != MODE_FLUSHING && ctx.shared.xfade_state.load(Ordering::Acquire) == XFADE_START {
        let from = (ctx.shared.xfade_from_deck.load(Ordering::Acquire) as usize).min(1);
        let to = (ctx.shared.xfade_to_deck.load(Ordering::Acquire) as usize).min(1);
        let total = ctx.shared.xfade_total_frames.load(Ordering::Acquire).max(1);
        if from != to {
            ctx.xfade_active = true;
            ctx.xfade_from = from;
            ctx.xfade_to = to;
            ctx.xfade_pos = 0;
            ctx.xfade_total = total;
            ctx.xfade_stepper = EqualPowerStepper::start(total);
            ctx.deck_a_env = 1.0;
            ctx.deck_b_env = 1.0;
            ctx.deck_norm_gain[to] = target_norm[to];
            ctx.last_frames[to].fill(0.0);
            ctx.shared
                .xfade_state
                .store(XFADE_ACTIVE, Ordering::Release);
        } else {
            ctx.shared.xfade_state.store(XFADE_IDLE, Ordering::Release);
        }
    }

    let mut frames_consumed = [0u64; 2];

    match mode {
        MODE_PLAYING => {
            let mut frame_pos = 0usize;

            // (1) Active dual-deck equal-power crossfade: batch ring-buffer reads across both decks.
            while frame_pos < total_frames && ctx.xfade_active {
                let from = ctx.xfade_from;
                let to = ctx.xfade_to;
                let xfade_rem = ctx.xfade_total.saturating_sub(ctx.xfade_pos) as usize;
                let want = (total_frames - frame_pos).min(xfade_rem).max(1);
                let avail_a = ctx.consumers[from].slots() / channels;
                let avail_b = ctx.consumers[to].slots() / channels;
                let batch = want.min(avail_a).min(avail_b);

                if batch > 0 && channels <= CALLBACK_BLOCK_SAMPLES {
                    let (c0, c1) = ctx.consumers.split_at_mut(1);
                    let (cons_from, cons_to) = if from == 0 {
                        (&mut c0[0], &mut c1[0])
                    } else {
                        (&mut c1[0], &mut c0[0])
                    };

                    if let (Ok(chunk_a), Ok(chunk_b)) = (
                        cons_from.read_chunk(batch * channels),
                        cons_to.read_chunk(batch * channels),
                    ) {
                        let (a1, a2) = chunk_a.as_slices();
                        let (b1, b2) = chunk_b.as_slices();
                        let max_block_frames = (CALLBACK_BLOCK_SAMPLES / channels).max(1);
                        let mut raw_a = [0.0f32; CALLBACK_BLOCK_SAMPLES];
                        let mut raw_b = [0.0f32; CALLBACK_BLOCK_SAMPLES];
                        let mut mix_buf = [0.0f32; CALLBACK_BLOCK_SAMPLES];
                        let mut master_gains = [0.0f32; CALLBACK_BLOCK_SAMPLES];
                        let eq_active = ctx.eq.is_active();

                        let mut done = 0usize;
                        while done < batch {
                            let sub_frames = (batch - done).min(max_block_frames);
                            let sub_samples = sub_frames * channels;
                            let sample_off = done * channels;
                            read_slice_pair(a1, a2, sample_off, &mut raw_a[..sub_samples]);
                            read_slice_pair(b1, b2, sample_off, &mut raw_b[..sub_samples]);

                            for (k, master_slot) in
                                master_gains.iter_mut().enumerate().take(sub_frames)
                            {
                                step_gains_into(
                                    &mut ctx.volume_gain,
                                    &mut ctx.deck_norm_gain,
                                    target_vol,
                                    target_norm,
                                    gain_step_per_frame,
                                );
                                let (gain_a, gain_b) =
                                    ctx.xfade_stepper.next_gains(ctx.xfade_pos, ctx.xfade_total);
                                ctx.deck_a_env = (ctx.deck_a_env + env_step_per_frame).min(1.0);
                                ctx.deck_b_env = (ctx.deck_b_env + env_step_per_frame).min(1.0);
                                ctx.transport_env =
                                    (ctx.transport_env + env_step_per_frame).min(1.0);

                                let eff_a =
                                    gain_a * smoothstep(ctx.deck_a_env) * ctx.deck_norm_gain[from];
                                let eff_b =
                                    gain_b * smoothstep(ctx.deck_b_env) * ctx.deck_norm_gain[to];
                                *master_slot = smoothstep(ctx.transport_env) * ctx.volume_gain;

                                let base = k * channels;
                                for c in 0..channels {
                                    let sa = sanitize_sample(raw_a[base + c]);
                                    let sb = sanitize_sample(raw_b[base + c]);
                                    raw_a[base + c] = sa;
                                    raw_b[base + c] = sb;
                                    mix_buf[base + c] = sa * eff_a + sb * eff_b;
                                }
                                ctx.xfade_pos += 1;
                            }

                            if done + sub_frames == batch {
                                let last_base = (sub_frames - 1) * channels;
                                ctx.last_frames[from]
                                    .copy_from_slice(&raw_a[last_base..last_base + channels]);
                                ctx.last_frames[to]
                                    .copy_from_slice(&raw_b[last_base..last_base + channels]);
                                ctx.last_mixed_frame
                                    .copy_from_slice(&mix_buf[last_base..last_base + channels]);
                            }

                            if eq_active {
                                ctx.eq.process_interleaved(&mut mix_buf[..sub_samples]);
                            }

                            let out_base = (frame_pos + done) * channels;
                            let out_slice = &mut aligned_out[out_base..out_base + sub_samples];
                            for (k, out_frame) in out_slice.chunks_exact_mut(channels).enumerate() {
                                let master = master_gains[k];
                                let base = k * channels;
                                for c in 0..channels {
                                    out_frame[c] =
                                        T::from_sample(soft_clamp_sample(mix_buf[base + c] * master));
                                }
                            }

                            done += sub_frames;
                        }

                        chunk_a.commit_all();
                        chunk_b.commit_all();
                        frames_consumed[from] += batch as u64;
                        frames_consumed[to] += batch as u64;
                        frame_pos += batch;

                        if ctx.xfade_pos >= ctx.xfade_total {
                            ctx.finish_crossfade(&mut active_deck, true);
                        }
                        continue;
                    }
                }

                // Fallback single-frame crossfade path (handles dry deck / early EOF smooth 10ms decay).
                let frame = &mut aligned_out[frame_pos * channels..(frame_pos + 1) * channels];
                ctx.step_gains(target_vol, target_norm, gain_step_per_frame);
                let (gain_a, gain_b) = ctx.xfade_stepper.next_gains(ctx.xfade_pos, ctx.xfade_total);

                let got_a = consume_or_hold_last_frame(
                    &mut ctx.consumers[from],
                    &mut ctx.last_frames[from],
                    channels,
                );
                if got_a {
                    frames_consumed[from] += 1;
                    ctx.deck_a_env = (ctx.deck_a_env + env_step_per_frame).min(1.0);
                } else if ctx.deck_a_env > 0.0 {
                    ctx.deck_a_env = (ctx.deck_a_env - env_step_per_frame).max(0.0);
                    if ctx.deck_a_env == 0.0 {
                        ctx.last_frames[from].fill(0.0);
                    }
                }

                let got_b = consume_or_hold_last_frame(
                    &mut ctx.consumers[to],
                    &mut ctx.last_frames[to],
                    channels,
                );
                if got_b {
                    frames_consumed[to] += 1;
                    ctx.deck_b_env = (ctx.deck_b_env + env_step_per_frame).min(1.0);
                } else if ctx.deck_b_env > 0.0 {
                    ctx.deck_b_env = (ctx.deck_b_env - env_step_per_frame).max(0.0);
                    if ctx.deck_b_env == 0.0 {
                        ctx.last_frames[to].fill(0.0);
                    }
                }

                if got_a || got_b {
                    ctx.transport_env = (ctx.transport_env + env_step_per_frame).min(1.0);
                } else if ctx.transport_env > 0.0 {
                    ctx.transport_env = (ctx.transport_env - env_step_per_frame).max(0.0);
                }

                let master = smoothstep(ctx.transport_env) * ctx.volume_gain;
                ctx.render_xfade_frame(frame, gain_a, gain_b, master, channels);

                ctx.xfade_pos += 1;
                frame_pos += 1;
                if ctx.xfade_pos >= ctx.xfade_total {
                    ctx.finish_crossfade(&mut active_deck, true);
                }
            }

            // (2) Single-deck playback: ONE batched ring-buffer read_chunk for all available frames!
            if frame_pos < total_frames {
                let rem_frames = total_frames - frame_pos;
                let avail_frames = (ctx.consumers[active_deck].slots() / channels).min(rem_frames);

                if avail_frames > 0 {
                    let avail_samples = avail_frames * channels;
                    if let Ok(chunk) = ctx.consumers[active_deck].read_chunk(avail_samples) {
                        let (first, second) = chunk.as_slices();
                        let out_start = frame_pos * channels;
                        let out_slice = &mut aligned_out[out_start..out_start + avail_samples];
                        let eq_active = ctx.eq.is_active();
                        let gains_steady = ctx.volume_gain == target_vol
                            && ctx.deck_norm_gain[0] == target_norm[0]
                            && ctx.deck_norm_gain[1] == target_norm[1]
                            && ctx.transport_env == 1.0;

                        if gains_steady && !eq_active {
                            // Hot steady-state path (~99% of playback without EQ).
                            let norm = ctx.deck_norm_gain[active_deck];
                            let vol = ctx.volume_gain;
                            let combined = norm * vol;
                            let (out1, out2) = out_slice.split_at_mut(first.len());
                            if combined == 0.0 {
                                out_slice.fill(T::EQUILIBRIUM);
                            } else if combined == 1.0 {
                                for (dst_s, src_s) in [(out1, first), (out2, second)] {
                                    for (dst, &raw) in dst_s.iter_mut().zip(src_s.iter()) {
                                        *dst = T::from_sample(sanitize_sample(raw));
                                    }
                                }
                            } else if (0.0..=1.0).contains(&combined) {
                                for (dst_s, src_s) in [(out1, first), (out2, second)] {
                                    for (dst, &raw) in dst_s.iter_mut().zip(src_s.iter()) {
                                        *dst = T::from_sample(sanitize_sample(raw) * combined);
                                    }
                                }
                            } else {
                                for (dst_s, src_s) in [(out1, first), (out2, second)] {
                                    for (dst, &raw) in dst_s.iter_mut().zip(src_s.iter()) {
                                        let s = sanitize_sample(raw) * norm;
                                        *dst = T::from_sample(sanitize_sample(s * vol));
                                    }
                                }
                            }
                            read_slice_pair(
                                first,
                                second,
                                avail_samples - channels,
                                &mut ctx.last_frames[active_deck],
                            );
                            for c in 0..channels {
                                let clean = sanitize_sample(ctx.last_frames[active_deck][c]);
                                ctx.last_frames[active_deck][c] = clean;
                                ctx.last_mixed_frame[c] = clean * norm;
                            }
                        } else if gains_steady && eq_active && channels <= CALLBACK_BLOCK_SAMPLES {
                            // Hot steady-state path with EQ active: band-outer block processing.
                            let norm = ctx.deck_norm_gain[active_deck];
                            let vol = ctx.volume_gain;
                            let max_block_frames = (CALLBACK_BLOCK_SAMPLES / channels).max(1);
                            let mut eq_buf = [0.0f32; CALLBACK_BLOCK_SAMPLES];
                            let mut done = 0usize;
                            while done < avail_frames {
                                let sub_frames = (avail_frames - done).min(max_block_frames);
                                let sub_samples = sub_frames * channels;
                                let sample_off = done * channels;
                                read_slice_pair(first, second, sample_off, &mut eq_buf[..sub_samples]);
                                if done + sub_frames == avail_frames {
                                    let last_base = sub_samples - channels;
                                    for c in 0..channels {
                                        let clean = sanitize_sample(eq_buf[last_base + c]);
                                        ctx.last_frames[active_deck][c] = clean;
                                        ctx.last_mixed_frame[c] = clean * norm;
                                    }
                                }
                                for s in &mut eq_buf[..sub_samples] {
                                    *s = sanitize_sample(*s) * norm;
                                }
                                ctx.eq.process_interleaved(&mut eq_buf[..sub_samples]);
                                for (dst, &y) in out_slice[sample_off..sample_off + sub_samples]
                                    .iter_mut()
                                    .zip(&eq_buf[..sub_samples])
                                {
                                    *dst = T::from_sample(soft_clamp_sample(y * vol));
                                }
                                done += sub_frames;
                            }
                        } else if channels <= CALLBACK_BLOCK_SAMPLES {
                            // Ramping (fade-in / volume / loudness sweep) with batched ring read + block EQ.
                            let max_block_frames = (CALLBACK_BLOCK_SAMPLES / channels).max(1);
                            let mut buf = [0.0f32; CALLBACK_BLOCK_SAMPLES];
                            let mut total_gains = [0.0f32; CALLBACK_BLOCK_SAMPLES];
                            let mut done = 0usize;
                            while done < avail_frames {
                                let sub_frames = (avail_frames - done).min(max_block_frames);
                                let sub_samples = sub_frames * channels;
                                let sample_off = done * channels;
                                read_slice_pair(first, second, sample_off, &mut buf[..sub_samples]);
                                let is_last_block = done + sub_frames == avail_frames;

                                for (k, gain_slot) in
                                    total_gains.iter_mut().enumerate().take(sub_frames)
                                {
                                    step_gains_into(
                                        &mut ctx.volume_gain,
                                        &mut ctx.deck_norm_gain,
                                        target_vol,
                                        target_norm,
                                        gain_step_per_frame,
                                    );
                                    ctx.transport_env =
                                        (ctx.transport_env + env_step_per_frame).min(1.0);
                                    let norm = ctx.deck_norm_gain[active_deck];
                                    *gain_slot = smoothstep(ctx.transport_env) * ctx.volume_gain;

                                    let base = k * channels;
                                    if is_last_block && k + 1 == sub_frames {
                                        for c in 0..channels {
                                            let clean = sanitize_sample(buf[base + c]);
                                            let s = clean * norm;
                                            ctx.last_frames[active_deck][c] = clean;
                                            ctx.last_mixed_frame[c] = s;
                                            buf[base + c] = s;
                                        }
                                    } else {
                                        for c in 0..channels {
                                            buf[base + c] = sanitize_sample(buf[base + c]) * norm;
                                        }
                                    }
                                }

                                let dst_block = &mut out_slice[sample_off..sample_off + sub_samples];
                                if eq_active {
                                    ctx.eq.process_interleaved(&mut buf[..sub_samples]);
                                }
                                for (k, out_frame) in
                                    dst_block.chunks_exact_mut(channels).enumerate()
                                {
                                    let g = total_gains[k];
                                    let base = k * channels;
                                    for c in 0..channels {
                                        let v = buf[base + c] * g;
                                        out_frame[c] = T::from_sample(if eq_active {
                                            soft_clamp_sample(v)
                                        } else {
                                            sanitize_sample(v)
                                        });
                                    }
                                }
                                done += sub_frames;
                            }
                        } else {
                            // Extreme channel count (>512) fallback.
                            for k in 0..avail_frames {
                                read_slice_pair(
                                    first,
                                    second,
                                    k * channels,
                                    &mut ctx.last_frames[active_deck],
                                );
                                for s in &mut ctx.last_frames[active_deck] {
                                    *s = sanitize_sample(*s);
                                }
                                step_gains_into(
                                    &mut ctx.volume_gain,
                                    &mut ctx.deck_norm_gain,
                                    target_vol,
                                    target_norm,
                                    gain_step_per_frame,
                                );
                                ctx.transport_env =
                                    (ctx.transport_env + env_step_per_frame).min(1.0);
                                let total_gain = smoothstep(ctx.transport_env) * ctx.volume_gain;
                                let frame = &mut out_slice[k * channels..(k + 1) * channels];
                                render_single_deck_frame_into(
                                    ctx.deck_norm_gain[active_deck],
                                    &ctx.last_frames[active_deck],
                                    &mut ctx.last_mixed_frame,
                                    &mut ctx.work_frame,
                                    &mut ctx.eq,
                                    frame,
                                    total_gain,
                                    channels,
                                );
                            }
                        }

                        chunk.commit_all();
                        frames_consumed[active_deck] += avail_frames as u64;
                        frame_pos += avail_frames;
                    }
                }

                // (3) Underrun tail (if ring buffer ran dry before the end of this callback).
                while frame_pos < total_frames {
                    if ctx.transport_env == 0.0 {
                        let step_all = gain_step_per_frame * (total_frames - frame_pos) as f32;
                        ctx.step_gains(target_vol, target_norm, step_all);
                        aligned_out[frame_pos * channels..].fill(T::EQUILIBRIUM);
                        break;
                    }
                    let frame = &mut aligned_out[frame_pos * channels..(frame_pos + 1) * channels];
                    ctx.step_gains(target_vol, target_norm, gain_step_per_frame);
                    ctx.transport_env = (ctx.transport_env - env_step_per_frame).max(0.0);
                    let total_gain = smoothstep(ctx.transport_env) * ctx.volume_gain;
                    ctx.render_single_deck_frame(active_deck, frame, total_gain, channels);
                    if ctx.transport_env == 0.0 {
                        ctx.reset_fade_state(false, active_deck);
                    }
                    frame_pos += 1;
                }
            }
        }
        MODE_PAUSING | MODE_FLUSHING => {
            render_fade_out_mode(
                ctx,
                aligned_out,
                total_frames,
                channels,
                &mut active_deck,
                &mut frames_consumed,
                target_vol,
                target_norm,
                gain_step_per_frame,
                env_step_per_frame,
                mode == MODE_FLUSHING,
            );
        }
        _ => {
            // MODE_SILENT: hold silence without consuming or draining the ring buffers.
            // AD-09 defensive sync: ensure local `xfade_active` never stays stale once shared state is IDLE.
            if ctx.shared.xfade_state.load(Ordering::Acquire) == XFADE_IDLE {
                ctx.xfade_active = false;
            }
            if ctx.transport_env == 0.0 {
                aligned_out.fill(T::EQUILIBRIUM);
                ctx.volume_gain = target_vol;
                ctx.deck_norm_gain = target_norm;
            } else {
                for f_idx in 0..total_frames {
                    if ctx.transport_env == 0.0 {
                        aligned_out[f_idx * channels..].fill(T::EQUILIBRIUM);
                        ctx.volume_gain = target_vol;
                        ctx.deck_norm_gain = target_norm;
                        break;
                    }
                    let frame = &mut aligned_out[f_idx * channels..(f_idx + 1) * channels];
                    ctx.step_gains(target_vol, target_norm, gain_step_per_frame);
                    ctx.transport_env = (ctx.transport_env - env_step_per_frame).max(0.0);
                    let total_gain = smoothstep(ctx.transport_env) * ctx.volume_gain;
                    for (slot, &s) in frame.iter_mut().zip(ctx.last_mixed_frame.iter()) {
                        *slot = T::from_sample(sanitize_sample(s * total_gain));
                    }
                    if ctx.transport_env == 0.0 {
                        ctx.reset_fade_state(true, active_deck);
                    }
                }
            }
        }
    }

    // Once fade-out has smoothly reached 0.0 in MODE_FLUSHING, abort any crossfade, drain ALL
    // remaining frames from BOTH decks lock-free, and signal fade_complete.
    if mode == MODE_FLUSHING && ctx.transport_env == 0.0 {
        ctx.xfade_active = false;
        ctx.shared.xfade_state.store(XFADE_IDLE, Ordering::Release);
        drain_whole_frames(&mut ctx.consumers[0], channels);
        drain_whole_frames(&mut ctx.consumers[1], channels);
        ctx.shared.decks[0]
            .drain_requested
            .store(false, Ordering::Release);
        ctx.shared.decks[1]
            .drain_requested
            .store(false, Ordering::Release);
        if ctx.consumers[0].slots() < channels && ctx.consumers[1].slots() < channels {
            ctx.shared.fade_complete.store(true, Ordering::Release);
        }
    } else if !ctx.xfade_active {
        // Drain standby deck lock-free whenever requested (after crossfade completion or preload cancel).
        let standby = 1 - active_deck;
        if ctx.shared.decks[standby]
            .drain_requested
            .load(Ordering::Acquire)
        {
            drain_whole_frames(&mut ctx.consumers[standby], channels);
            if ctx.consumers[standby].slots() < channels {
                ctx.shared.decks[standby]
                    .drain_requested
                    .store(false, Ordering::Release);
            }
        }
    }

    for (d, &consumed) in frames_consumed.iter().enumerate() {
        if consumed > 0 {
            ctx.shared.decks[d]
                .played_frames
                .fetch_add(consumed, Ordering::Release);
        }
    }
}

fn build_typed_stream<T>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    mut ctx: AudioCallbackContext,
) -> Result<cpal::Stream, String>
where
    T: SizedSample + FromSample<f32>,
{
    let out_rate = ctx.shared.out_rate as f32;
    let gain_ramp_frames = (out_rate * (GAIN_RAMP_MS / 1000.0)).max(1.0);
    let gain_step_per_frame = 1.0 / gain_ramp_frames;
    let env_ramp_frames = (out_rate * (FADE_RAMP_MS / 1000.0)).max(1.0);
    let env_step_per_frame = 1.0 / env_ramp_frames;
    let err_flag = Arc::clone(&ctx.shared);

    device
        .build_output_stream(
            config,
            move |output: &mut [T], _: &cpal::OutputCallbackInfo| {
                render_audio_callback(
                    &mut ctx,
                    output,
                    gain_step_per_frame,
                    env_step_per_frame,
                );
            },
            move |err| {
                log::warn!("CPAL WASAPI output stream error: {err}");
                err_flag.stream_errored.store(true, Ordering::Release);
            },
            None,
        )
        .map_err(|e| e.to_string())
}

/// Pushes only complete interleaved frames (multiples of `channels`) atomically via `write_chunk`,
/// guaranteeing the consumer can never observe a partial frame or experience L/R channel swaps.
fn push_frames(producer: &mut rtrb::Producer<f32>, samples: &[f32], channels: usize) -> usize {
    let ch = channels.max(1);
    let avail_frames = (producer.slots() / ch).min(samples.len() / ch);
    let count = avail_frames * ch;
    if count == 0 {
        return 0;
    }
    if let Ok(mut chunk) = producer.write_chunk(count) {
        let (first, second) = chunk.as_mut_slices();
        let n1 = first.len();
        first.copy_from_slice(&samples[..n1]);
        if !second.is_empty() {
            second.copy_from_slice(&samples[n1..count]);
        }
        chunk.commit_all();
        count
    } else {
        0
    }
}

fn sleep_thread_cancellable(total: Duration, cancel: &AtomicBool) {
    let step = Duration::from_millis(10);
    let mut elapsed = Duration::ZERO;
    while elapsed < total {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        let next = (total - elapsed).min(step);
        std::thread::sleep(next);
        elapsed += next;
    }
}

fn seek_with_preroll(
    format: &mut dyn FormatReader,
    decoder: &mut dyn Decoder,
    track_id: u32,
    codec_type: symphonia::core::codecs::CodecType,
    time_base: Option<TimeBase>,
    target_ms: u64,
) -> Option<u64> {
    if codec_type == CODEC_TYPE_OPUS && target_ms > 0 {
        let preroll_target = target_ms.saturating_sub(OPUS_SEEK_PREROLL_MS);
        let landed_ms = seek_format(format, track_id, time_base, preroll_target)?;
        decoder.reset();

        // Decode and discard RFC 7845 / Matroska SeekPreRoll frames (~80ms) so Opus
        // CELT/MDCT overlap-add and energy predictors fully converge before target_ms.
        let mut last_ms = landed_ms;
        for _ in 0..8 {
            if last_ms + 20 >= target_ms {
                break;
            }
            let Ok(pkt) = format.next_packet() else {
                break;
            };
            if pkt.track_id() != track_id {
                continue;
            }
            let _ = decoder.decode(&pkt);
            if let Some(tb) = time_base {
                let t = tb.calc_time(pkt.ts());
                last_ms = t
                    .seconds
                    .saturating_mul(1000)
                    .saturating_add((t.frac * 1000.0).round() as u64);
            } else {
                last_ms = last_ms.saturating_add(20);
            }
        }
        return Some(last_ms.max(landed_ms));
    }

    let actual = seek_format(format, track_id, time_base, target_ms)?;
    decoder.reset();
    Some(actual)
}

fn seek_format(
    format: &mut dyn FormatReader,
    track_id: u32,
    time_base: Option<TimeBase>,
    target_ms: u64,
) -> Option<u64> {
    let time = Time::new(target_ms / 1000, (target_ms % 1000) as f64 / 1000.0);
    let seek_to = SeekTo::Time {
        time,
        track_id: Some(track_id),
    };

    let seeked = format
        .seek(SeekMode::Accurate, seek_to)
        .or_else(|_| {
            format.seek(
                SeekMode::Coarse,
                SeekTo::Time {
                    time,
                    track_id: Some(track_id),
                },
            )
        })
        .ok()?;

    if let Some(tb) = time_base {
        let actual_time = tb.calc_time(seeked.actual_ts);
        let ms = actual_time
            .seconds
            .saturating_mul(1000)
            .saturating_add((actual_time.frac * 1000.0).round() as u64);
        Some(ms)
    } else {
        Some(target_ms)
    }
}

pub struct NativeAudioEngine {
    inner: Arc<EngineInner>,
}

impl NativeAudioEngine {
    pub fn new(
        http: reqwest::Client,
        runtime: tokio::runtime::Handle,
        callbacks: AudioEngineCallbacks,
    ) -> Self {
        let default_state = PlayerState::default();
        let volume = Arc::new(AtomicU8::new(default_state.volume));
        let muted = Arc::new(AtomicBool::new(default_state.muted));
        let quality = Arc::new(AtomicU8::new(AudioQuality::default().to_u8()));
        let crossfade_seconds = Arc::new(AtomicU8::new(DEFAULT_CROSSFADE_SECONDS));
        let normalize = Arc::new(AtomicBool::new(false));
        let eq_gains_bits = default_eq_gains_bits();
        let eq_generation = Arc::new(AtomicU64::new(0));
        let output = Arc::new(AudioOutputHost::new(
            Arc::clone(&volume),
            Arc::clone(&muted),
            Arc::clone(&normalize),
            Arc::clone(&eq_gains_bits),
            Arc::clone(&eq_generation),
        ));
        Self {
            inner: Arc::new(EngineInner {
                http,
                runtime,
                callbacks,
                state: Mutex::new(EngineState {
                    gen_alloc: 0,
                    generation: 0,
                    player: default_state,
                    start_ms: 0,
                    pausing: false,
                    worker: None,
                    draining_worker: None,
                    next_video_id: None,
                    preload: None,
                    now_playing_title: String::new(),
                    now_playing_artist: String::new(),
                    saved_local_sound: None,
                }),
                volume,
                muted,
                quality,
                crossfade_seconds,
                normalize,
                eq_gains_bits,
                eq_generation,
                smtc: Mutex::new(None),
                metadata_listener: Mutex::new(None),
                airplay: Mutex::new(None),
                output,
            }),
        }
    }

    pub fn attach_airplay(
        &self,
        data_dir: Option<&std::path::Path>,
        on_state: Arc<dyn Fn(AirPlayState) + Send + Sync>,
    ) {
        let inner_ready = Arc::clone(&self.inner);
        let inner_disc = Arc::clone(&self.inner);
        let inner_vol = Arc::clone(&self.inner);
        let inner_cmd = Arc::clone(&self.inner);
        let inner_np = Arc::clone(&self.inner);

        let manager = Arc::new(AirPlayManager::new(
            self.inner.runtime.clone(),
            data_dir,
            AirPlayCallbacks {
                on_state,
                on_session_ready: Arc::new(move |lead_ms, initial_vol| {
                    inner_ready.on_airplay_session_ready(lead_ms, initial_vol)
                }),
                on_session_disconnected: Arc::new(move |pause_instead| {
                    inner_disc.on_airplay_session_disconnected(pause_instead)
                }),
                on_volume_from_device: Arc::new(move |percent| {
                    inner_vol.apply_airplay_device_volume(percent)
                }),
                on_remote_command: Arc::new(move |cmd| match cmd {
                    AirPlayRemoteCommand::Play => inner_cmd.play(),
                    AirPlayRemoteCommand::Pause | AirPlayRemoteCommand::Stop => inner_cmd.pause(),
                    AirPlayRemoteCommand::PlayPause => {
                        if inner_cmd.state_snapshot().status.is_playing() {
                            inner_cmd.pause();
                        } else {
                            inner_cmd.play();
                        }
                    }
                    AirPlayRemoteCommand::Next => (inner_cmd.callbacks.on_key)(PlayerKey::Next),
                    AirPlayRemoteCommand::Previous => {
                        (inner_cmd.callbacks.on_key)(PlayerKey::Previous)
                    }
                }),
                read_now_playing: Arc::new(move || inner_np.read_airplay_now_playing()),
            },
        ));
        *lock_unpoison(&self.inner.airplay) = Some(manager);
    }

    pub fn airplay_state(&self) -> AirPlayState {
        if let Some(ap) = self.inner.airplay_manager() {
            ap.state()
        } else {
            AirPlayState {
                status: AirPlayStatus::Disconnected,
                speakers: Vec::new(),
                active_speaker: None,
                latency_ms: DEFAULT_AIRPLAY_LATENCY_MS,
                effective_lead_ms: None,
                timing: None,
                error: None,
            }
        }
    }

    pub fn airplay_refresh(&self) -> AirPlayState {
        if let Some(ap) = self.inner.airplay_manager() {
            ap.refresh()
        } else {
            self.airplay_state()
        }
    }

    pub fn airplay_connect(&self, speaker_id: &str) -> Result<(), String> {
        let ap = self
            .inner
            .airplay_manager()
            .ok_or_else(|| "AirPlay가 초기화되지 않았습니다.".to_string())?;
        ap.connect(speaker_id)
    }

    pub fn airplay_disconnect(&self) {
        if let Some(ap) = self.inner.airplay_manager() {
            ap.disconnect();
        }
    }

    pub fn airplay_set_latency(&self, latency_ms: u32) {
        if let Some(ap) = self.inner.airplay_manager() {
            ap.set_latency_ms(latency_ms);
        }
    }

    pub fn shutdown_airplay(&self) {
        let ap = lock_unpoison(&self.inner.airplay).take();
        if let Some(ap) = ap {
            ap.shutdown();
        }
    }

    pub fn set_metadata_listener(&self, cb: MetadataListener) {
        *lock_unpoison(&self.inner.metadata_listener) = Some(cb);
    }

    #[cfg(windows)]
    pub fn attach_smtc(&self, hwnd: isize) {
        let inner = Arc::clone(&self.inner);
        let on_button = Arc::new(move |btn: SmtcButton| match btn {
            SmtcButton::Play => inner.play(),
            SmtcButton::Pause | SmtcButton::Stop => inner.pause(),
            SmtcButton::Next => (inner.callbacks.on_key)(PlayerKey::Next),
            SmtcButton::Previous => (inner.callbacks.on_key)(PlayerKey::Previous),
        });

        match SmtcController::attach(hwnd, on_button) {
            Ok(controller) => {
                *lock_unpoison(&self.inner.smtc) = Some(controller);
            }
            Err(err) => {
                log::warn!("Unable to attach Windows SMTC: {err}");
            }
        }
    }

    pub fn state(&self) -> PlayerState {
        self.inner.state_snapshot()
    }

    pub fn load(&self, video_id: String, autoplay: bool) {
        self.inner.load(video_id, autoplay, 0, 0);
    }

    pub fn load_at(&self, video_id: String, autoplay: bool, start_ms: u64) {
        self.inner.load(video_id, autoplay, start_ms, 0);
    }

    pub fn load_at_with_duration(
        &self,
        video_id: String,
        autoplay: bool,
        start_ms: u64,
        duration_hint_ms: u64,
    ) {
        self.inner
            .load(video_id, autoplay, start_ms, duration_hint_ms);
    }

    pub fn play(&self) {
        self.inner.play();
    }

    pub fn pause(&self) {
        self.inner.pause();
    }

    pub fn seek(&self, ms: u64) {
        self.inner.seek(ms);
    }

    pub fn set_volume(&self, volume: u8) {
        self.inner.set_volume(volume);
    }

    pub fn set_muted(&self, muted: bool) {
        self.inner.set_muted(muted);
    }

    pub fn quality(&self) -> AudioQuality {
        self.inner.quality()
    }

    pub fn set_quality(&self, quality: AudioQuality) {
        self.inner.set_quality(quality);
    }

    #[cfg(test)]
    pub fn crossfade_seconds(&self) -> u8 {
        self.inner.crossfade_seconds()
    }

    pub fn set_crossfade(&self, seconds: u8) {
        self.inner.set_crossfade(seconds);
    }

    pub fn set_next(&self, video_id: Option<String>) {
        self.inner.set_next(video_id);
    }

    pub fn set_normalize(&self, enabled: bool) {
        self.inner.set_normalize(enabled);
    }

    pub fn set_eq(&self, bands: [f32; EQ_BAND_COUNT]) {
        self.inner.set_eq(bands);
    }

    pub fn dispose(&self) {
        self.inner.dispose();
    }

    pub(crate) fn on_account_status(&self, connected: bool) {
        // Closing sign-in without connecting must keep the recovery button. A successful
        // sign-in parks the selected track at Paused until the user presses play.
        let needs_account = self.state().error == Some(PlaybackError::Account);
        if connected == needs_account {
            self.dispose();
        }
    }
}

// Compile-time Send + Sync verification for Tauri managed state.
const _: fn() = || {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<NativeAudioEngine>();
};

#[cfg(test)]
pub(crate) mod prop_bridge {
    use super::*;

    pub(crate) fn equal_power_gains(t: f32) -> (f32, f32) {
        super::equal_power_gains(t)
    }

    pub(crate) fn run_equal_power_stepper(
        total_frames: u64,
        sample_positions: &[u64],
    ) -> Vec<(u64, (f32, f32))> {
        let mut stepper = EqualPowerStepper::start(total_frames);
        let mut out = Vec::new();
        let mut wanted = sample_positions.to_vec();
        wanted.sort_unstable();
        wanted.dedup();
        let mut next_idx = 0usize;
        let max_pos = wanted.last().copied().unwrap_or(0).min(total_frames);
        for pos in 0..=max_pos {
            let g = stepper.next_gains(pos, total_frames);
            if next_idx < wanted.len() && wanted[next_idx] == pos {
                out.push((pos, g));
                next_idx += 1;
            }
        }
        out
    }

    pub(crate) fn effective_crossfade_ms(
        crossfade_seconds: u8,
        duration_a_ms: u64,
        duration_b_ms: Option<u64>,
    ) -> u64 {
        super::effective_crossfade_ms(crossfade_seconds, duration_a_ms, duration_b_ms)
    }

    pub(crate) fn sanitize_sample(sample: f32) -> f32 {
        super::sanitize_sample(sample)
    }

    pub(crate) fn soft_clamp_sample(sample: f32) -> f32 {
        super::soft_clamp_sample(sample)
    }

    pub(crate) fn step_toward(current: f32, target: f32, max_step: f32) -> f32 {
        super::step_toward(current, target, max_step)
    }

    pub(crate) fn is_valid_decoded_spec(channels: usize, rate: u32) -> bool {
        super::is_valid_decoded_spec(channels, rate)
    }

    pub(crate) fn aligned_ring_capacity(out_rate: u32, out_channels: usize) -> usize {
        super::aligned_ring_capacity(out_rate, out_channels)
    }

    pub(crate) fn read_slice_pair(
        first: &[f32],
        second: &[f32],
        offset: usize,
        dst: &mut [f32],
    ) {
        super::read_slice_pair(first, second, offset, dst);
    }

    pub(crate) fn push_frames_aligned(
        capacity: usize,
        samples: &[f32],
        channels: usize,
    ) -> (usize, Vec<f32>) {
        let (mut prod, mut cons) = rtrb::RingBuffer::<f32>::new(capacity);
        let pushed = super::push_frames(&mut prod, samples, channels);
        let mut drained = Vec::with_capacity(pushed);
        while let Ok(v) = cons.pop() {
            drained.push(v);
        }
        (pushed, drained)
    }

    pub(crate) fn resample_chunks(
        in_rate: u32,
        out_rate: u32,
        channels: usize,
        chunks: &[Vec<f32>],
    ) -> Vec<f32> {
        let mut resampler = LinearResampler::new(in_rate, out_rate, channels);
        let mut out = Vec::new();
        for c in chunks {
            resampler.process(c, &mut out);
        }
        out
    }

    pub(crate) fn map_channels_parity(
        in_channels: usize,
        out_channels: usize,
        frames: usize,
        interleaved: &[f32],
    ) -> (Vec<f32>, Vec<f32>) {
        use symphonia::core::audio::{Channels, SignalSpec};
        let mut out_interleaved = Vec::new();
        super::map_channels(interleaved, in_channels, out_channels, &mut out_interleaved);
        let ch_mask = match in_channels {
            1 => Channels::FRONT_LEFT,
            2 => Channels::FRONT_LEFT | Channels::FRONT_RIGHT,
            4 => {
                Channels::FRONT_LEFT
                    | Channels::FRONT_RIGHT
                    | Channels::REAR_LEFT
                    | Channels::REAR_RIGHT
            }
            _ => {
                Channels::FRONT_LEFT
                    | Channels::FRONT_RIGHT
                    | Channels::FRONT_CENTRE
                    | Channels::LFE1
                    | Channels::REAR_LEFT
                    | Channels::REAR_RIGHT
            }
        };
        let mut planar = AudioBuffer::<f32>::new(frames as u64, SignalSpec::new(48_000, ch_mask));
        planar.render_reserved(Some(frames));
        for c in 0..in_channels {
            let dst = planar.chan_mut(c);
            for (f, s) in dst.iter_mut().enumerate().take(frames) {
                *s = interleaved[f * in_channels + c];
            }
        }
        let mut out_planar = Vec::new();
        super::map_planar_f32_channels(&planar, in_channels, out_channels, &mut out_planar);
        (out_interleaved, out_planar)
    }

    pub(crate) fn calc_time_to_ms(seconds: u64, frac: f64) -> u64 {
        super::calc_time_to_ms(symphonia::core::units::Time::new(seconds, frac))
    }

    /// Exercises B33 (L/R alignment across underruns/flushes), B34 (NaN/Inf sanitization +
    /// generation barrier), and AD-01/AD-05/AD-09 callback invariants directly on `render_audio_callback`.
    pub(crate) fn run_callback_tagged_lr_and_adversarial(
        rate: u32,
        blocks: &[Vec<f32>],
        flush_after_block: Option<usize>,
    ) -> Result<Vec<f32>, String> {
        let channels = 2usize;
        let cap = aligned_ring_capacity(rate, channels);
        let (handle, shared, mut ctx, gain_step, env_step) =
            tests::test_callback_rig(rate, channels, cap, 1.0, 1.0);
        let cancel = AtomicBool::new(false);
        if !handle.acquire_for_generation(1, &cancel, || true) {
            return Err("failed to acquire gen 1".into());
        }
        shared.mode.store(MODE_PLAYING, Ordering::Release);
        let mut all_out = Vec::new();
        let mut render_buf = vec![0.0f32; 256];
        for (idx, blk) in blocks.iter().enumerate() {
            let _ = handle.try_push_for_generation(0, 1, blk, channels);
            render_audio_callback(&mut ctx, &mut render_buf, gain_step, env_step);
            all_out.extend_from_slice(&render_buf);
            if flush_after_block == Some(idx) {
                handle.request_flush();
                // Old generation MUST NOT commit samples after flush!
                if handle.try_push_for_generation(0, 1, &[0.5, -0.5], channels).is_some() {
                    return Err("stale generation pushed samples after flush".into());
                }
                render_audio_callback(&mut ctx, &mut render_buf, gain_step, env_step);
                all_out.extend_from_slice(&render_buf);
            }
        }
        Ok(all_out)
    }

    /// Exercises AD-09: `flush_and_hold_silent` clears `xfade_active` and never returns `true`
    /// while rings are non-empty.
    pub(crate) fn test_ad09_silent_clears_xfade_and_respects_empty_rings() -> Result<(), String> {
        let (handle, shared, mut ctx, gain_step, env_step) =
            tests::test_callback_rig(48_000, 2, aligned_ring_capacity(48_000, 2), 1.0, 1.0);
        let cancel = AtomicBool::new(false);
        if !handle.acquire_for_generation(1, &cancel, || true) {
            return Err("acquire failed".into());
        }
        shared.mode.store(MODE_PLAYING, Ordering::Release);
        let _ = handle.try_push_for_generation(0, 1, &[0.25, -0.25, 0.25, -0.25], 2);
        // Without a live callback draining the ring, flush_and_hold_silent must NOT falsely succeed.
        let flushed = handle.flush_and_hold_silent(0, 1, &cancel);
        if flushed {
            return Err("flush_and_hold_silent returned true while rings still held unread frames".into());
        }
        // Now drain via callback and verify MODE_SILENT defensively clears ctx.xfade_active.
        ctx.xfade_active = true;
        shared.mode.store(MODE_SILENT, Ordering::Release);
        let mut buf = vec![0.0f32; 64];
        render_audio_callback(&mut ctx, &mut buf, gain_step, env_step);
        if ctx.xfade_active {
            return Err("MODE_SILENT failed to clear ctx.xfade_active".into());
        }
        Ok(())
    }

    /// Exercises B10 (position freeze across PC <-> AirPlay), B09 (non-deadlocking disconnect),
    /// B29 (AirPlay volume/mute memory), B36 (Ended->seek->play & set_quality), and AD-10 (seek clamp).
    pub(crate) fn test_position_freeze_formula(
        base_ms: u64,
        played_frames: u64,
        rate: u32,
        latency_ms: u32,
        duration_ms: u64,
        rt: &tokio::runtime::Handle,
    ) -> Result<(u64, u64), String> {
        let engine = tests::test_engine(rt);
        let shared = Arc::new(OutputSharedState::new_with_dsp(
            rate,
            2,
            aligned_ring_capacity(rate, 2),
            Arc::clone(&engine.inner.volume),
            Arc::clone(&engine.inner.muted),
            Arc::clone(&engine.inner.normalize),
            Arc::clone(&engine.inner.eq_gains_bits),
            Arc::clone(&engine.inner.eq_generation),
        ));
        shared
            .output_latency_ms
            .store(latency_ms, Ordering::Release);
        let (prod_a, _ca) = rtrb::RingBuffer::<f32>::new(shared.ring_capacity);
        let (prod_b, _cb) = rtrb::RingBuffer::<f32>::new(shared.ring_capacity);
        shared.mode.store(MODE_PLAYING, Ordering::Release);
        shared.decks[0].owner_generation.store(1, Ordering::Release);
        shared.decks[0]
            .played_frames
            .store(played_frames, Ordering::Release);
        *lock_unpoison(&engine.inner.output.active) = Some(Arc::new(OutputHandle {
            producers: [Mutex::new(prod_a), Mutex::new(prod_b)],
            shared: Arc::clone(&shared),
        }));
        let worker = WorkerHandle::new(1, base_ms, 0);
        worker.attach_output(&shared, 0);
        worker.ready.store(true, Ordering::Release);
        {
            let mut g = lock_unpoison(&engine.inner.state);
            g.gen_alloc = 1;
            g.generation = 1;
            g.start_ms = base_ms;
            g.worker = Some(worker);
            g.player.video_id = Some("dQw4w9WgXcQ".to_string());
            g.player.status = PlayerStatus::Playing;
            g.player.duration_ms = duration_ms;
            g.player.position_ms = base_ms;
        }
        let _pull = engine.inner.on_airplay_session_ready(100, 40);
        let got = lock_unpoison(&engine.inner.state).start_ms;
        let elapsed_ms = ((played_frames as u128 * 1000) / rate as u128) as u64;
        let heard_ms = elapsed_ms.saturating_sub(u64::from(latency_ms));
        let expected = base_ms.saturating_add(heard_ms).min(duration_ms);
        Ok((got, expected))
    }

    pub(crate) fn test_seek_after_ended_quality_and_ad10(
        seek_ms: u64,
        duration_ms: u64,
        rt: &tokio::runtime::Handle,
    ) -> Result<(), String> {
        let engine = tests::test_engine(rt);
        // AD-10: seek with huge u64 (incl. > i64::MAX) clamps cleanly to i64::MAX without negative sentinel.
        {
            let mut g = lock_unpoison(&engine.inner.state);
            g.player.video_id = Some("dQw4w9WgXcQ".to_string());
            g.player.status = PlayerStatus::Ended;
            g.player.duration_ms = duration_ms;
            g.player.position_ms = duration_ms;
        }
        engine.seek(seek_ms);
        let st = engine.state();
        if st.position_ms > i64::MAX as u64 {
            return Err(format!("AD-10: position_ms exceeded i64::MAX: {}", st.position_ms));
        }
        if duration_ms > 0 && st.position_ms > duration_ms {
            return Err(format!("seek exceeded duration: {} > {duration_ms}", st.position_ms));
        }
        // B36: Ended -> seek transitions to Paused at target, and set_quality(same) keeps generation.
        if st.status != PlayerStatus::Paused {
            return Err(format!("B36: Ended->seek expected Paused, got {:?}", st.status));
        }
        let gen_before = lock_unpoison(&engine.inner.state).generation;
        let cur_q = engine.quality();
        engine.set_quality(cur_q);
        let gen_after = lock_unpoison(&engine.inner.state).generation;
        if gen_before != gen_after {
            return Err("B36: set_quality(same) bumped generation".into());
        }
        Ok(())
    }

    pub(crate) fn test_b29_airplay_volume_memory(
        pc_vol: u8,
        ap_init: u8,
        ap_raise: u8,
        rt: &tokio::runtime::Handle,
    ) -> Result<(), String> {
        let engine = tests::test_engine(rt);
        engine.set_volume(pc_vol);
        engine.set_muted(false);
        let _pull = engine.inner.on_airplay_session_ready(100, ap_init);
        if engine.state().volume != ap_init.min(100) {
            return Err("AirPlay init volume not applied".into());
        }
        engine.set_muted(true);
        // Receiver reporting 0 (-144 dB) while muted MUST NOT clobber remembered volume.
        engine.inner.apply_airplay_device_volume(0);
        if !engine.state().muted || engine.state().volume != ap_init.min(100) {
            return Err("B29: muted poll clobbered remembered AirPlay volume".into());
        }
        if ap_raise > 0 {
            let clamped = ap_raise.min(100);
            engine.inner.apply_airplay_device_volume(clamped);
            if engine.state().muted || engine.state().volume != clamped {
                return Err("B29: external raise failed to unmute & sync".into());
            }
        }
        engine.inner.on_airplay_session_disconnected(false);
        if engine.state().volume != pc_vol.min(100) || engine.state().muted {
            return Err("B29: disconnect failed to restore saved local PC volume".into());
        }
        Ok(())
    }

    /// B09, AD-07, AD-08: Verifies concurrent `airplay_disconnect` / `set_volume` / `set_muted`
    /// never deadlocks within bounded timeout and leaves `!is_airplay_mode()` + `Disconnected`,
    /// and verifies `fail_generation` clears `Loading` cleanly so subsequent `play()` is never wedged.
    pub(crate) fn test_b09_ad07_ad08_disconnect_and_loading_recovery(
        vol: u8,
        muted: bool,
        rt: &tokio::runtime::Handle,
    ) -> Result<(), String> {
        let engine = Arc::new(tests::test_engine(rt));
        engine.attach_airplay(None, Arc::new(|_| {}));
        let _pull = engine.inner.on_airplay_session_ready(100, vol.min(100));
        if let Some(ap) = lock_unpoison(&engine.inner.airplay).clone() {
            ap.force_connected_for_test();
        }
        {
            let mut g = lock_unpoison(&engine.inner.state);
            g.player.video_id = Some("dQw4w9WgXcQ".to_string());
            g.player.status = PlayerStatus::Playing;
            g.player.duration_ms = 213_000;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let e1 = Arc::clone(&engine);
        let e2 = Arc::clone(&engine);
        let t1 = std::thread::spawn(move || {
            e1.set_volume(vol);
            e1.set_muted(muted);
            e1.airplay_disconnect();
            let _ = tx.send(());
        });
        let t2 = std::thread::spawn(move || {
            e2.set_volume(vol.wrapping_add(10) % 101);
            let _ = e2.airplay_state();
        });
        if rx.recv_timeout(Duration::from_secs(2)).is_err() {
            return Err("B09/AD-07: concurrent airplay_disconnect deadlocked!".into());
        }
        let _ = t1.join();
        let _ = t2.join();
        if engine.inner.output.is_airplay_mode() {
            return Err("B09: output remained in AirPlay mode after disconnect".into());
        }
        if engine.airplay_state().status != AirPlayStatus::Disconnected {
            return Err("B09: AirPlay status not Disconnected after disconnect".into());
        }

        // AD-08: fail_generation on a Loading worker transitions out of Loading cleanly
        let gen = {
            let mut g = lock_unpoison(&engine.inner.state);
            let next_g = g.alloc_generation();
            g.generation = next_g;
            g.worker = Some(WorkerHandle::new(next_g, 0, 0));
            g.player.status = PlayerStatus::Loading;
            next_g
        };
        engine.inner.fail_generation(gen, "simulated acquire failure".into());
        if engine.state().status == PlayerStatus::Loading {
            return Err("AD-08: engine remained wedged in Loading after fail_generation".into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_engine_with_state(
        rt: &tokio::runtime::Handle,
    ) -> (NativeAudioEngine, Arc<Mutex<Vec<PlayerState>>>) {
        let emitted = Arc::new(Mutex::new(Vec::<PlayerState>::new()));
        let emitted_cb = Arc::clone(&emitted);
        let engine = NativeAudioEngine::new(
            reqwest::Client::new(),
            rt.clone(),
            AudioEngineCallbacks {
                read_cookie: Arc::new(String::new),
                on_state: Arc::new(move |st| emitted_cb.lock().unwrap().push(st)),
                on_key: Arc::new(|_| {}),
                on_crossfaded: Arc::new(|_| {}),
            },
        );
        (engine, emitted)
    }

    pub(super) fn test_engine(rt: &tokio::runtime::Handle) -> NativeAudioEngine {
        test_engine_with_state(rt).0
    }

    pub(super) fn test_callback_rig(
        out_rate: u32,
        channels: usize,
        ring_capacity: usize,
        init_vol: f32,
        init_env: f32,
    ) -> (Arc<OutputHandle>, Arc<OutputSharedState>, AudioCallbackContext, f32, f32) {
        let (prod_a, cons_a) = RingBuffer::<f32>::new(ring_capacity);
        let (prod_b, cons_b) = RingBuffer::<f32>::new(ring_capacity);
        let shared = Arc::new(OutputSharedState::new(
            out_rate,
            channels,
            ring_capacity,
            Arc::new(AtomicU8::new(100)),
            Arc::new(AtomicBool::new(false)),
        ));
        let handle = Arc::new(OutputHandle {
            producers: [Mutex::new(prod_a), Mutex::new(prod_b)],
            shared: Arc::clone(&shared),
        });
        let ctx = AudioCallbackContext::new([cons_a, cons_b], Arc::clone(&shared), init_vol, init_env);
        let gain_step = 1.0 / (out_rate as f32 * (GAIN_RAMP_MS / 1000.0));
        let env_step = 1.0 / (out_rate as f32 * (FADE_RAMP_MS / 1000.0));
        (handle, shared, ctx, gain_step, env_step)
    }

    #[test]
    fn b2_equal_power_stepper_matches_sin_cos_over_4s_with_zero_drift() {
        let total = 48_000u64 * 4;
        let mut stepper = EqualPowerStepper::start(total);
        let mut max_err = 0.0f32;
        for pos in 0..total {
            let (ga, gb) = stepper.next_gains(pos, total);
            let (ref_a, ref_b) = equal_power_gains(pos as f32 / total as f32);
            max_err = max_err.max((ga - ref_a).abs()).max((gb - ref_b).abs());
            assert!((ga * ga + gb * gb - 1.0).abs() < 1e-5);
        }
        assert!(max_err < 1e-5, "EqualPowerStepper drifted by {max_err}");
        assert_eq!(stepper.current(total, total), (0.0, 1.0));
    }

    #[test]
    fn ad08_ad09_ad10_ad11_invariants_hold() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let engine = test_engine(rt.handle());

        // AD-10: Huge seek > i64::MAX clamps to i64::MAX (non-negative AtomicI64) instead of wrapping negative.
        engine.load("dQw4w9WgXcQ".to_string(), false);
        let w = WorkerHandle::new(1, 0, 0);
        w.ready.store(true, Ordering::Release);
        {
            let mut g = lock_unpoison(&engine.inner.state);
            g.generation = 1;
            g.worker = Some(Arc::clone(&w));
            g.player.duration_ms = 0;
        }
        engine.seek(10_000_000_000_000_000_000);
        let stored = w.seek_request_ms.load(Ordering::Acquire);
        assert_eq!(stored, i64::MAX);
        assert!(stored >= 0);

        // AD-11: calc_time_to_ms saturates cleanly without overflow panic on huge Time.
        assert_eq!(calc_time_to_ms(Time::new(u64::MAX, 0.9)), u64::MAX);
        assert_eq!(calc_time_to_ms(Time::new(12, 0.345)), 12_345);

        // AD-09: flush_and_hold_silent MUST return false (never switch to MODE_SILENT) if callback never drains ring!
        let (handle, shared, mut ctx, _, _) =
            test_callback_rig(48_000, 2, aligned_ring_capacity(48_000, 2), 1.0, 1.0);
        let cancel = AtomicBool::new(false);
        assert!(handle.acquire_for_generation(1, &cancel, || true));
        assert_eq!(handle.try_push_for_generation(0, 1, &[0.5, -0.5, 0.5, -0.5], 2), Some(4));
        shared.xfade_state.store(XFADE_ACTIVE, Ordering::Release);
        ctx.xfade_active = true;
        // Without running audio callback to drain, flush_and_hold_silent must return false (not poison MODE_SILENT).
        assert!(
            !handle.flush_and_hold_silent(0, 1, &cancel),
            "flush_and_hold_silent must fail when rings were not drained"
        );
        assert_ne!(shared.mode.load(Ordering::Acquire), MODE_SILENT);

        // AD-08: When acquire_for_generation fails while still current (e.g. AirPlay handle stuck in
        // MODE_FLUSHING with no consumer pulling), open_and_acquire_output calls fail_generation -> Error
        // (and sets worker.finished = true) so Engine NEVER deadlocks permanently in Loading!
        let _pull = engine.inner.output.activate_airplay_sink(100);
        engine.inner.output.request_flush();
        let w2 = WorkerHandle::new(2, 0, 0);
        {
            let mut g = lock_unpoison(&engine.inner.state);
            g.generation = 2;
            g.worker = Some(Arc::clone(&w2));
            g.player.status = PlayerStatus::Loading;
        }
        assert!(engine
            .inner
            .open_and_acquire_output(2, &w2.cancel, "ad08 test")
            .is_none());
        assert_eq!(engine.state().status, PlayerStatus::Error);
        assert!(w2.finished.load(Ordering::Acquire));
    }

    #[test]
    fn resampler_passthrough_preserves_samples_exactly() {
        let mut resampler = LinearResampler::new(48_000, 48_000, 2);
        let input = vec![0.1, -0.2, 0.3, -0.4, 0.5, -0.6];
        let mut out = Vec::new();
        resampler.process(&input, &mut out);
        assert_eq!(out, input);
    }

    #[test]
    fn resampler_upsamples_44100_to_48000_continuously_across_chunks() {
        let n_frames = 441usize;
        let mut ramp = Vec::with_capacity(n_frames * 2);
        for i in 0..n_frames {
            let v = i as f32 / n_frames as f32;
            ramp.push(v);
            ramp.push(-v);
        }

        let mut full_resampler = LinearResampler::new(44_100, 48_000, 2);
        let mut full_out = Vec::new();
        full_resampler.process(&ramp, &mut full_out);

        let mut chunked_resampler = LinearResampler::new(44_100, 48_000, 2);
        let mut chunked_out = Vec::new();
        for chunk in ramp.chunks(100) {
            chunked_resampler.process(chunk, &mut chunked_out);
        }

        // Expect ~480 stereo frames (= 960 samples).
        let out_frames = full_out.len() / 2;
        assert!((478..=481).contains(&out_frames), "got {out_frames} frames");
        assert_eq!(full_out.len(), chunked_out.len());
        for (a, b) in full_out.iter().zip(chunked_out.iter()) {
            assert!((a - b).abs() < 1e-5, "chunk boundary mismatch: {a} vs {b}");
        }
    }

    #[test]
    fn resampler_downsamples_96000_to_48000() {
        let mut resampler = LinearResampler::new(96_000, 48_000, 1);
        let input: Vec<f32> = (0..100).map(|i| i as f32 / 100.0).collect();
        let mut out = Vec::new();
        resampler.process(&input, &mut out);
        assert!((49..=50).contains(&out.len()));
        assert!((out[0] - 0.0).abs() < 1e-6);
        assert!((out[1] - 0.02).abs() < 1e-6);
    }

    #[test]
    fn channel_mapper_duplicates_mono_to_stereo_and_downmixes_stereo_to_mono() {
        let mut stereo = Vec::new();
        map_channels(&[0.25, -0.5], 1, 2, &mut stereo);
        assert_eq!(stereo, vec![0.25, 0.25, -0.5, -0.5]);

        let mut mono = Vec::new();
        map_channels(&[0.2, 0.6, -0.4, 0.4], 2, 1, &mut mono);
        assert!((mono[0] - 0.4).abs() < 1e-6);
        assert!((mono[1] - 0.0).abs() < 1e-6);
    }

    #[test]
    fn planar_f32_channel_mapper_matches_interleaved_map_channels_bit_exact() {
        use symphonia::core::audio::{AsAudioBufferRef, Channels, SignalSpec};
        let layouts = [
            (1usize, Channels::FRONT_LEFT),
            (2, Channels::FRONT_LEFT | Channels::FRONT_RIGHT),
            (
                6,
                Channels::FRONT_LEFT
                    | Channels::FRONT_CENTRE
                    | Channels::FRONT_RIGHT
                    | Channels::REAR_LEFT
                    | Channels::REAR_RIGHT
                    | Channels::LFE1,
            ),
        ];
        let frames = 64usize;
        for (in_ch, layout) in layouts {
            let spec = SignalSpec::new(48_000, layout);
            let mut planar = AudioBuffer::<f32>::new(frames as u64, spec);
            planar.render_reserved(Some(frames));
            for c in 0..in_ch {
                let dst = planar.chan_mut(c);
                for (i, s) in dst.iter_mut().enumerate().take(frames) {
                    *s = if i == 7 && c == 0 {
                        f32::NAN
                    } else if i == 11 && c == in_ch - 1 {
                        2.5
                    } else {
                        (((i * 17 + c * 31) % 200) as f32 / 100.0) - 1.0
                    };
                }
            }

            let mut sbuf = SampleBuffer::<f32>::new(frames as u64, spec);
            sbuf.copy_interleaved_ref(planar.as_audio_buffer_ref());

            for out_ch in [1usize, 2, 4, 6] {
                let mut via_interleaved = Vec::new();
                map_channels(sbuf.samples(), in_ch, out_ch, &mut via_interleaved);
                let mut via_planar = Vec::new();
                map_planar_f32_channels(&planar, in_ch, out_ch, &mut via_planar);
                assert_eq!(via_interleaved.len(), via_planar.len());
                for (idx, (a, b)) in via_interleaved.iter().zip(via_planar.iter()).enumerate() {
                    assert_eq!(
                        a.to_bits(),
                        b.to_bits(),
                        "mismatch in_ch={in_ch} out_ch={out_ch} idx={idx}: {a} vs {b}"
                    );
                }
            }
        }
    }

    #[test]
    fn decoded_packet_guards_reject_zero_channel_and_1hz_oom_resampling() {
        use symphonia::core::audio::{AsAudioBufferRef, AudioBufferRef, Channels, SignalSpec};
        use symphonia::core::codecs::{CodecParameters, Decoder, FinalizeResult};
        use symphonia::core::errors::Result as SymphoniaResult;
        use symphonia::core::formats::{Cue, FormatReader, Packet, SeekMode, SeekTo, SeekedTo, Track};
        use symphonia::core::meta::Metadata;

        // 1. Spec guard rejects 0 channels and out-of-range sample rates (< 8 kHz or > 384 kHz).
        assert!(!is_valid_decoded_spec(0, 48_000));
        assert!(!is_valid_decoded_spec(2, 0));
        assert!(!is_valid_decoded_spec(2, 1));
        assert!(!is_valid_decoded_spec(2, 7_999));
        assert!(!is_valid_decoded_spec(2, 384_001));
        assert!(is_valid_decoded_spec(1, 8_000));
        assert!(is_valid_decoded_spec(2, 44_100));
        assert!(is_valid_decoded_spec(2, 48_000));
        assert!(is_valid_decoded_spec(6, 384_000));

        // 2. map_planar_f32_channels with 0-channel AudioBuffer::unused() does not panic even if
        //    caller passes in_channels = 1 (previously panicked on buf.chan(0)).
        let zero_buf = AudioBuffer::<f32>::unused();
        let mut out = Vec::new();
        map_planar_f32_channels(&zero_buf, 1, 2, &mut out);
        assert!(out.is_empty());

        // 3. LinearResampler skips extreme upsampling ratio (1 Hz -> 48 kHz) cleanly without OOM.
        let mut resampler = LinearResampler::new(1, 48_000, 2);
        let input = vec![0.25f32; 1024 * 2];
        let mut resampled = Vec::new();
        resampler.process(&input, &mut resampled);
        assert!(
            resampled.is_empty(),
            "1 Hz -> 48 kHz resampler packet must be skipped instead of reserving ~49M frames"
        );

        // 4. End-to-end decode_next_packet_to_resampled skips both 0-channel and 1 Hz packets.
        struct MockFormat {
            tracks: Vec<Track>,
            cues: Vec<Cue>,
            meta: symphonia::core::meta::MetadataLog,
        }
        impl FormatReader for MockFormat {
            fn try_new(
                _source: MediaSourceStream,
                _options: &FormatOptions,
            ) -> SymphoniaResult<Self> {
                unimplemented!()
            }
            fn cues(&self) -> &[Cue] {
                &self.cues
            }
            fn metadata(&mut self) -> Metadata<'_> {
                self.meta.metadata()
            }
            fn seek(&mut self, _mode: SeekMode, _to: SeekTo) -> SymphoniaResult<SeekedTo> {
                unimplemented!()
            }
            fn tracks(&self) -> &[Track] {
                &self.tracks
            }
            fn next_packet(&mut self) -> SymphoniaResult<Packet> {
                Ok(Packet::new_from_slice(0, 0, 64, &[0u8; 4]))
            }
            fn into_inner(self: Box<Self>) -> MediaSourceStream {
                unimplemented!()
            }
        }
        struct MockDecoder {
            params: CodecParameters,
            buf: AudioBuffer<f32>,
        }
        impl Decoder for MockDecoder {
            fn try_new(
                _params: &CodecParameters,
                _options: &DecoderOptions,
            ) -> SymphoniaResult<Self> {
                unimplemented!()
            }
            fn reset(&mut self) {}
            fn supported_codecs() -> &'static [symphonia::core::codecs::CodecDescriptor] {
                &[]
            }
            fn codec_params(&self) -> &CodecParameters {
                &self.params
            }
            fn decode(&mut self, _packet: &Packet) -> SymphoniaResult<AudioBufferRef<'_>> {
                Ok(self.buf.as_audio_buffer_ref())
            }
            fn finalize(&mut self) -> FinalizeResult {
                FinalizeResult::default()
            }
            fn last_decoded(&self) -> AudioBufferRef<'_> {
                self.buf.as_audio_buffer_ref()
            }
        }

        let mut fmt = MockFormat {
            tracks: Vec::new(),
            cues: Vec::new(),
            meta: symphonia::core::meta::MetadataLog::default(),
        };
        let cancel = AtomicBool::new(false);
        let mut sbuf = None;
        let mut mapped = Vec::new();
        let mut resampler = LinearResampler::new(48_000, 48_000, 2);
        let mut resampled = Vec::new();
        let mut errs = 0u32;

        // 0-channel packet -> Skip
        let mut dec_zero = MockDecoder {
            params: CodecParameters::new(),
            buf: AudioBuffer::<f32>::unused(),
        };
        let step_zero = decode_next_packet_to_resampled(
            &mut fmt,
            &mut dec_zero,
            0,
            48_000,
            2,
            &cancel,
            &mut sbuf,
            &mut mapped,
            &mut resampler,
            &mut resampled,
            &mut errs,
        );
        assert!(matches!(step_zero, DecodeStep::Skip));

        // 1 Hz stereo packet -> Skip without OOM
        let mut buf_1hz = AudioBuffer::<f32>::new(64, SignalSpec::new(1, Channels::FRONT_LEFT | Channels::FRONT_RIGHT));
        buf_1hz.render_reserved(Some(64));
        let mut dec_1hz = MockDecoder {
            params: CodecParameters::new(),
            buf: buf_1hz,
        };
        let step_1hz = decode_next_packet_to_resampled(
            &mut fmt,
            &mut dec_1hz,
            0,
            48_000,
            2,
            &cancel,
            &mut sbuf,
            &mut mapped,
            &mut resampler,
            &mut resampled,
            &mut errs,
        );
        assert!(matches!(step_1hz, DecodeStep::Skip));
        assert!(resampled.is_empty());
    }

    #[test]
    fn batched_callback_handles_ring_wraparound_eq_loudness_and_crossfade_smoothly() {
        let channels = 2usize;
        let out_rate = 48_000u32;
        let env_step = 1.0 / (out_rate as f32 * (FADE_RAMP_MS / 1000.0));
        let gain_step = 1.0 / (out_rate as f32 * (GAIN_RAMP_MS / 1000.0));
        // Small ring capacity (300 stereo frames = 600 samples) to force frequent wraparound!
        let ring_capacity = 300 * channels;
        let (mut prod_a, cons_a) = RingBuffer::<f32>::new(ring_capacity);
        let (mut prod_b, cons_b) = RingBuffer::<f32>::new(ring_capacity);

        let normalize = Arc::new(AtomicBool::new(true));
        let eq_gains_bits = default_eq_gains_bits();
        eq_gains_bits[0].store(4.5_f32.to_bits(), Ordering::Relaxed);
        eq_gains_bits[2].store((-3.0_f32).to_bits(), Ordering::Relaxed);
        eq_gains_bits[4].store(3.5_f32.to_bits(), Ordering::Relaxed);
        let eq_gen = Arc::new(AtomicU64::new(1));

        let shared = Arc::new(OutputSharedState::new_with_dsp(
            out_rate,
            channels,
            ring_capacity,
            Arc::new(AtomicU8::new(85)),
            Arc::new(AtomicBool::new(false)),
            Arc::clone(&normalize),
            Arc::clone(&eq_gains_bits),
            Arc::clone(&eq_gen),
        ));
        shared.decks[0]
            .loudness_db_bits
            .store(6.0_f32.to_bits(), Ordering::Release);
        shared.decks[1]
            .loudness_db_bits
            .store(3.0_f32.to_bits(), Ordering::Release);
        shared.mode.store(MODE_PLAYING, Ordering::Release);

        let mut ctx =
            AudioCallbackContext::new([cons_a, cons_b], Arc::clone(&shared), 0.85, 1.0);

        // Drive multiple wraparounds in steady-state with EQ + loudness normalization.
        let mut frame_i = 0usize;
        let mut all_out = Vec::<f32>::new();
        for _ in 0..8 {
            let mut chunk = Vec::with_capacity(220 * channels);
            for _ in 0..220 {
                let t = frame_i as f32 / out_rate as f32;
                let s = (2.0 * std::f32::consts::PI * 330.0 * t).sin() * 0.5;
                chunk.push(s);
                chunk.push(-s);
                frame_i += 1;
            }
            assert_eq!(push_frames(&mut prod_a, &chunk, channels), chunk.len());
            let mut out = vec![0.0f32; 220 * channels];
            render_audio_callback(&mut ctx, &mut out, gain_step, env_step);
            all_out.extend_from_slice(&out);
        }

        // Now crossfade mid-callback with EQ active + ring wraparound + seamless promotion!
        let mut chunk_a = vec![0.0f32; 180 * channels];
        let mut chunk_b = vec![0.0f32; 260 * channels];
        for i in 0..180 {
            let t = (frame_i + i) as f32 / out_rate as f32;
            let s = (2.0 * std::f32::consts::PI * 330.0 * t).sin() * 0.5;
            chunk_a[i * 2] = s;
            chunk_a[i * 2 + 1] = -s;
        }
        for i in 0..260 {
            let t = i as f32 / out_rate as f32;
            let s = (2.0 * std::f32::consts::PI * 520.0 * t).sin() * 0.5;
            chunk_b[i * 2] = s;
            chunk_b[i * 2 + 1] = s;
        }
        assert_eq!(push_frames(&mut prod_a, &chunk_a, channels), chunk_a.len());
        assert_eq!(push_frames(&mut prod_b, &chunk_b, channels), chunk_b.len());

        shared.xfade_from_deck.store(0, Ordering::Release);
        shared.xfade_to_deck.store(1, Ordering::Release);
        shared.xfade_total_frames.store(160, Ordering::Release);
        shared.xfade_state.store(XFADE_START, Ordering::Release);

        // Request 240 frames in ONE callback: first 160 crossfade, remaining 80 seamlessly play Deck 1!
        let mut xfade_block = vec![0.0f32; 240 * channels];
        render_audio_callback(&mut ctx, &mut xfade_block, gain_step, env_step);
        all_out.extend_from_slice(&xfade_block);

        assert!(!ctx.xfade_active);
        assert_eq!(shared.active_deck.load(Ordering::Acquire), 1);
        assert_eq!(shared.xfade_state.load(Ordering::Acquire), XFADE_IDLE);
        assert_eq!(shared.decks[1].played_frames.load(Ordering::Acquire), 240);
        // Deck 0 leftover 20 frames must have been drained automatically after promotion.
        assert_eq!(ctx.consumers[0].slots(), 0);

        let mut peak = 0.0f32;
        for &s in &all_out {
            assert!(s.is_finite() && s.abs() <= 1.0, "invalid sample: {s}");
            peak = peak.max(s.abs());
        }
        assert!(peak > 0.2, "expected audible EQ+crossfade output, got peak={peak}");
    }

    #[test]
    fn engine_load_volume_mute_seek_and_dispose_state_transitions() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (engine, emitted) = test_engine_with_state(rt.handle());

        assert_eq!(engine.state().status, PlayerStatus::Idle);

        // load(id, false) parks in Paused at 0 without resolving.
        engine.load("dQw4w9WgXcQ".to_string(), false);
        let st = engine.state();
        assert_eq!(st.video_id.as_deref(), Some("dQw4w9WgXcQ"));
        assert_eq!(st.status, PlayerStatus::Paused);
        assert_eq!(st.position_ms, 0);

        // set_muted + set_volume > 0 clears muted.
        engine.set_muted(true);
        assert!(engine.state().muted);
        engine.set_volume(65);
        assert_eq!(engine.state().volume, 65);
        assert!(!engine.state().muted);

        // seek while paused updates position_ms.
        engine.seek(42_000);
        assert_eq!(engine.state().position_ms, 42_000);

        // dispose preserves resume_ms and keeps video_id Paused.
        engine.dispose();
        let st = engine.state();
        assert_eq!(st.video_id.as_deref(), Some("dQw4w9WgXcQ"));
        assert_eq!(st.status, PlayerStatus::Paused);
        assert_eq!(st.position_ms, 42_000);
        assert!(!emitted.lock().unwrap().is_empty());

        // play without SAPISID cookie must fail with ERR_NEED_ACCOUNT.
        engine.play();
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            let cur = engine.state();
            if cur.status == PlayerStatus::Error {
                assert_eq!(cur.error, Some(PlaybackError::Account));
                assert_eq!(serde_json::to_value(&cur).unwrap()["error"], "account");
                engine.on_account_status(false);
                assert_eq!(engine.state().error, Some(PlaybackError::Account));
                engine.on_account_status(true);
                assert_eq!(engine.state().error, None);
                assert_eq!(engine.state().status, PlayerStatus::Paused);
                assert_eq!(engine.state().video_id.as_deref(), Some("dQw4w9WgXcQ"));
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("expected NEED_ACCOUNT error state, got {:?}", engine.state());
    }

    #[test]
    fn aligned_ring_capacity_is_always_frame_aligned() {
        for &rate in &[44_100u32, 48_000, 96_000, 192_000] {
            for &channels in &[1usize, 2, 3, 6, 8] {
                let cap = aligned_ring_capacity(rate, channels);
                assert_eq!(cap % channels, 0, "cap={cap} not aligned for ch={channels}");
                assert!(cap >= 4096 * channels);
            }
        }
    }

    #[test]
    fn push_frames_only_commits_whole_channel_aligned_frames() {
        // Capacity of 5 slots for stereo (2 channels) can only hold 2 full frames (4 samples).
        let (mut producer, mut consumer) = RingBuffer::<f32>::new(5);
        let input = [1.0, -1.0, 2.0, -2.0, 3.0, -3.0];
        let pushed = push_frames(&mut producer, &input, 2);
        assert_eq!(pushed, 4);
        assert_eq!(consumer.slots(), 4);

        let chunk = consumer.read_chunk(2).unwrap();
        let (a, b) = chunk.as_slices();
        let frame0: Vec<f32> = a.iter().chain(b.iter()).copied().collect();
        assert_eq!(frame0, vec![1.0, -1.0]);
        chunk.commit_all();

        let pushed2 = push_frames(&mut producer, &input[pushed..], 2);
        assert_eq!(pushed2, 2);
        assert_eq!(consumer.slots(), 4);

        // Trailing partial frame in input (< channels) is never pushed.
        let pushed3 = push_frames(&mut producer, &[9.0], 2);
        assert_eq!(pushed3, 0);
        assert_eq!(consumer.slots(), 4);
    }

    #[test]
    fn callback_underrun_and_flush_never_swap_lr_channels() {
        let channels = 2usize;
        let ring_capacity = 6usize; // 3 stereo frames
        let (mut producer, consumer) = RingBuffer::<f32>::new(ring_capacity);
        let (_prod_b, cons_b) = RingBuffer::<f32>::new(ring_capacity);
        let shared = Arc::new(OutputSharedState::new(
            48_000,
            channels,
            ring_capacity,
            Arc::new(AtomicU8::new(100)),
            Arc::new(AtomicBool::new(false)),
        ));
        shared.mode.store(MODE_PLAYING, Ordering::Release);
        let mut ctx =
            AudioCallbackContext::new([consumer, cons_b], Arc::clone(&shared), 1.0, 1.0);

        // Push 1 stereo frame (L=+0.5, R=-0.5), then request 3 frames -> frames 1..2 underrun cleanly to 0.
        assert_eq!(push_frames(&mut producer, &[0.5, -0.5], channels), 2);
        let mut out = vec![99.0f32; 6];
        render_audio_callback(&mut ctx, &mut out, 1.0, 1.0);
        assert_eq!(out, vec![0.5, -0.5, 0.0, 0.0, 0.0, 0.0]);
        assert_eq!(shared.decks[0].played_frames.load(Ordering::Acquire), 1);

        // Push 2 more stereo frames after underrun -> L must remain positive and R negative (no swap).
        assert_eq!(
            push_frames(&mut producer, &[0.75, -0.75, 0.25, -0.25], channels),
            4
        );
        let mut out2 = vec![99.0f32; 4];
        render_audio_callback(&mut ctx, &mut out2, 1.0, 1.0);
        assert_eq!(out2, vec![0.75, -0.75, 0.25, -0.25]);
        assert_eq!(shared.decks[0].played_frames.load(Ordering::Acquire), 3);

        // Push 2 frames then flush -> fades to silence, drains whole frames cleanly, next frame stays aligned.
        assert_eq!(
            push_frames(&mut producer, &[0.1, -0.1, 0.2, -0.2], channels),
            4
        );
        shared.fade_complete.store(false, Ordering::Release);
        shared.mode.store(MODE_FLUSHING, Ordering::Release);
        let mut out3 = vec![99.0f32; 4];
        render_audio_callback(&mut ctx, &mut out3, 1.0, 1.0);
        assert_eq!(out3, vec![0.0, 0.0, 0.0, 0.0]);
        assert_eq!(ctx.consumers[0].slots(), 0);
        assert!(shared.fade_complete.load(Ordering::Acquire));

        shared.mode.store(MODE_PLAYING, Ordering::Release);
        assert_eq!(push_frames(&mut producer, &[0.9, -0.4], channels), 2);
        let mut out4 = vec![0.0f32; 2];
        render_audio_callback(&mut ctx, &mut out4, 1.0, 1.0);
        assert_eq!(out4, vec![0.9, -0.4]);
    }

    #[test]
    fn callback_fade_in_fade_out_is_click_free_and_sanitizes_nan_inf_overrange() {
        let channels = 2usize;
        let out_rate = 48_000u32;
        let env_step = 1.0 / (out_rate as f32 * (FADE_RAMP_MS / 1000.0)); // 480 frames = 10 ms
        let gain_step = 1.0 / (out_rate as f32 * (GAIN_RAMP_MS / 1000.0));
        let ring_capacity = aligned_ring_capacity(out_rate, channels);
        let (mut producer, consumer) = RingBuffer::<f32>::new(ring_capacity);
        let (_prod_b, cons_b) = RingBuffer::<f32>::new(ring_capacity);
        let shared = Arc::new(OutputSharedState::new(
            out_rate,
            channels,
            ring_capacity,
            Arc::new(AtomicU8::new(100)),
            Arc::new(AtomicBool::new(false)),
        ));
        let mut ctx =
            AudioCallbackContext::new([consumer, cons_b], Arc::clone(&shared), 1.0, 0.0);

        // Feed a steady DC/low-freq hot signal (+0.8 L, -0.8 R) so any un-faded hard cut would be an
        // instant 0.80 step discontinuity.
        let mut signal = Vec::with_capacity(4000 * channels);
        for i in 0..4000usize {
            let phase = 2.0 * std::f32::consts::PI * 220.0 * (i as f32) / (out_rate as f32);
            let s = 0.8 * phase.cos(); // starts at +0.8 (worst-case non-zero start!)
            signal.push(s);
            signal.push(-s);
        }
        assert_eq!(push_frames(&mut producer, &signal, channels), signal.len());

        // 1. Fade-in over 10 ms (480 frames) + steady playback (480 frames).
        shared.mode.store(MODE_PLAYING, Ordering::Release);
        let mut captured = Vec::<f32>::new();
        let mut block = vec![0.0f32; 480 * channels];
        for _ in 0..2 {
            render_audio_callback(&mut ctx, &mut block, gain_step, env_step);
            captured.extend_from_slice(&block);
        }
        // First sample must start near 0 (smooth fade-in, NOT +0.8 pop!).
        assert!(
            captured[0].abs() < 0.005,
            "expected smooth fade-in from ~0, got {}",
            captured[0]
        );
        // After 10ms, envelope reached 1.0 and peak approaches ~0.8.
        let steady_peak = captured[480 * channels..]
            .iter()
            .map(|s| s.abs())
            .fold(0.0f32, f32::max);
        assert!(steady_peak > 0.75, "expected steady peak >0.75, got {steady_peak}");

        // 2. Pause -> 10 ms smooth ramp-out to exact 0.0 (preserving remaining ring frames).
        let frames_before_pause = ctx.consumers[0].slots() / channels;
        shared.fade_complete.store(false, Ordering::Release);
        shared.mode.store(MODE_PAUSING, Ordering::Release);
        for _ in 0..2 {
            render_audio_callback(&mut ctx, &mut block, gain_step, env_step);
            captured.extend_from_slice(&block);
        }
        assert!(shared.fade_complete.load(Ordering::Acquire));
        assert!(
            ctx.consumers[0].slots() > 0,
            "MODE_PAUSING must preserve remaining buffered frames for instant resume"
        );
        assert!(
            ctx.consumers[0].slots() / channels < frames_before_pause,
            "MODE_PAUSING should consume outgoing tail frames while ramping down"
        );
        assert_eq!(captured[captured.len() - 2], 0.0);
        assert_eq!(captured[captured.len() - 1], 0.0);

        // 3. Resume -> 10 ms smooth ramp-in.
        shared.mode.store(MODE_PLAYING, Ordering::Release);
        render_audio_callback(&mut ctx, &mut block, gain_step, env_step);
        captured.extend_from_slice(&block);

        // 4. Flush -> 10 ms smooth ramp-out + complete ring drain.
        shared.fade_complete.store(false, Ordering::Release);
        shared.mode.store(MODE_FLUSHING, Ordering::Release);
        for _ in 0..2 {
            render_audio_callback(&mut ctx, &mut block, gain_step, env_step);
            captured.extend_from_slice(&block);
        }
        assert!(shared.fade_complete.load(Ordering::Acquire));
        assert_eq!(ctx.consumers[0].slots(), 0, "MODE_FLUSHING must drain ring completely");

        // Verify entire captured timeline (fade-in, steady, pause fade-out, resume fade-in, flush fade-out)
        // has ZERO NaN/Inf, ZERO >1.0 clipping, and smooth adjacent sample deltas (no click/pop!).
        let total_frames = captured.len() / channels;
        let mut max_delta = 0.0f32;
        for f in 0..total_frames {
            for c in 0..channels {
                let s = captured[f * channels + c];
                assert!(s.is_finite() && s.abs() <= 1.0, "invalid sample {s}");
                if f > 0 {
                    let prev = captured[(f - 1) * channels + c];
                    max_delta = max_delta.max((s - prev).abs());
                }
            }
        }
        // For 220 Hz sine @ 48 kHz (amp 0.8), theoretical max sample delta is ~0.023;
        // smoothstep 10ms fade keeps all transition boundaries well below 0.04 (vs 0.80 pop!).
        assert!(
            max_delta < 0.05,
            "expected click-free transitions (max_delta < 0.05), got {max_delta:.4}"
        );

        // 5. Verify NaN, +/-Inf, and over-range values sanitize cleanly to finite [-1, 1] and i16!
        shared.mode.store(MODE_PLAYING, Ordering::Release);
        ctx.transport_env = 1.0;
        let toxic = [
            f32::NAN,
            f32::INFINITY,
            f32::NEG_INFINITY,
            2.75,
            -3.5,
            0.5,
        ];
        assert_eq!(push_frames(&mut producer, &toxic, channels), 6);
        let mut out_f32 = vec![99.0f32; 6];
        render_audio_callback(&mut ctx, &mut out_f32, gain_step, env_step);
        assert_eq!(out_f32, vec![0.0, 0.0, 0.0, 1.0, -1.0, 0.5]);

        assert_eq!(push_frames(&mut producer, &toxic, channels), 6);
        let mut out_i16 = vec![1234i16; 6];
        render_audio_callback(&mut ctx, &mut out_i16, gain_step, env_step);
        assert_eq!(out_i16[0], 0);
        assert_eq!(out_i16[1], 0);
        assert_eq!(out_i16[2], 0);
        assert!(out_i16[3] >= 32760, "expected +1.0 i16 clamp, got {}", out_i16[3]);
        assert!(out_i16[4] <= -32760, "expected -1.0 i16 clamp, got {}", out_i16[4]);
    }

    #[test]
    fn generation_barrier_prevents_old_and_new_track_interleaving() {
        let channels = 2usize;
        let out_rate = 48_000u32;
        let (handle, shared, mut ctx, _, env_step) =
            test_callback_rig(out_rate, channels, aligned_ring_capacity(out_rate, channels), 1.0, 0.0);
        let cancel = AtomicBool::new(false);

        // Track A (gen 1): positive constant +0.6.
        assert!(handle.acquire_for_generation(1, &cancel, || true));
        let track_a = vec![0.6f32; 2000 * channels];
        assert_eq!(
            handle.try_push_for_generation(0, 1, &track_a, channels),
            Some(track_a.len())
        );
        handle.set_playing();

        let mut rendered = Vec::<f32>::new();
        let mut block = vec![0.0f32; 480 * channels];
        // Render 20 ms of Track A (10 ms fade-in + 10 ms steady +0.6).
        for _ in 0..2 {
            render_audio_callback(&mut ctx, &mut block, 1.0, env_step);
            rendered.extend_from_slice(&block);
        }

        // Switch to Track B (gen 2): request_flush immediately revokes gen 1's producer rights!
        handle.request_flush();
        assert_eq!(
            handle.try_push_for_generation(0, 1, &track_a[..20], channels),
            None,
            "stale generation 1 must be rejected immediately after request_flush()"
        );

        // Run callback so Track A smoothly fades +0.6 -> 0.0 over 10ms and drains remaining A frames.
        for _ in 0..2 {
            render_audio_callback(&mut ctx, &mut block, 1.0, env_step);
            rendered.extend_from_slice(&block);
        }
        assert!(shared.fade_complete.load(Ordering::Acquire));
        assert!(handle.is_ring_empty(0));

        // Track B (gen 2): negative constant -0.6 acquires cleanly, pre-buffers, and fades in 0.0 -> -0.6.
        assert!(handle.acquire_for_generation(2, &cancel, || true));
        let track_b = vec![-0.6f32; 2000 * channels];
        assert_eq!(
            handle.try_push_for_generation(0, 2, &track_b, channels),
            Some(track_b.len())
        );
        // Old gen 1 still rejected even after gen 2 owns the ring.
        assert_eq!(handle.try_push_for_generation(0, 1, &track_a[..20], channels), None);

        handle.set_playing();
        for _ in 0..2 {
            render_audio_callback(&mut ctx, &mut block, 1.0, env_step);
            rendered.extend_from_slice(&block);
        }

        // Verify strictly monotonic sign separation: every positive Track A sample strictly precedes
        // an exact 0.0 valley, which strictly precedes every negative Track B sample (ZERO interleaving!).
        let mut saw_positive = false;
        let mut saw_zero_valley = false;
        let mut saw_negative = false;
        let mut max_delta = 0.0f32;
        let total_frames = rendered.len() / channels;
        for f in 0..total_frames {
            let s = rendered[f * channels];
            if f > 0 {
                max_delta = max_delta.max((s - rendered[(f - 1) * channels]).abs());
            }
            if s > 1e-6 {
                assert!(
                    !saw_negative,
                    "Track A sample interleaved after Track B at frame {f}!"
                );
                saw_positive = true;
            } else if s < -1e-6 {
                assert!(
                    saw_zero_valley,
                    "Track B started without Track A reaching 0.0 valley at frame {f}!"
                );
                saw_negative = true;
            } else if saw_positive {
                saw_zero_valley = true;
            }
        }
        assert!(saw_positive && saw_zero_valley && saw_negative);
        assert!(
            max_delta < 0.005,
            "expected ultra-smooth switch across +0.6 -> 0.0 -> -0.6 (max_delta < 0.005), got {max_delta:.6}"
        );
    }

    #[test]
    fn pause_after_end_cancels_deferred_advance_and_rewinds() {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let (engine, emitted) = test_engine_with_state(rt.handle());
        engine.load("abcdefghijk".to_string(), false);
        {
            let mut guard = engine.inner.state.lock().unwrap();
            guard.player.status = PlayerStatus::Ended;
            guard.player.position_ms = 12_000;
            guard.start_ms = 7_000;
        }
        engine.pause();
        let log = emitted.lock().unwrap();
        let paused = log.last().unwrap();
        assert_eq!(paused.status, PlayerStatus::Paused);
        assert_eq!(paused.position_ms, 0);
        assert_eq!(engine.inner.state.lock().unwrap().start_ms, 0);
    }

    #[test]
    fn seek_after_ended_transitions_to_paused_and_play_preserves_seek_ms() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (engine, emitted) = test_engine_with_state(rt.handle());
        engine.load("dQw4w9WgXcQ".to_string(), false);
        {
            let mut guard = engine.inner.state.lock().unwrap();
            guard.player.status = PlayerStatus::Ended;
            guard.player.duration_ms = 200_000;
            guard.player.position_ms = 200_000;
        }
        emitted.lock().unwrap().clear();

        // Seek after Ended -> Paused at 35_000, then play() must start Loading at 35_000 (not 0).
        engine.seek(35_000);
        let st = engine.state();
        assert_eq!(st.status, PlayerStatus::Paused);
        assert_eq!(st.position_ms, 35_000);
        assert_eq!(engine.inner.state.lock().unwrap().start_ms, 35_000);

        engine.play();
        let loading_pos = {
            let log = emitted.lock().unwrap();
            log.iter()
                .find(|s| s.status == PlayerStatus::Loading)
                .map(|s| s.position_ms)
        };
        assert_eq!(loading_pos, Some(35_000));
        assert_eq!(engine.inner.state.lock().unwrap().start_ms, 35_000);

        // Wait briefly for the no-cookie worker to finish cleanly, then test direct play() after Ended (no seek) resets to 0.
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline && engine.state().status != PlayerStatus::Error {
            std::thread::sleep(Duration::from_millis(10));
        }

        {
            let mut guard = engine.inner.state.lock().unwrap();
            guard.worker = None;
            guard.start_ms = 77_000;
            guard.player.status = PlayerStatus::Ended;
            guard.player.position_ms = 200_000;
        }
        emitted.lock().unwrap().clear();

        engine.play();
        let replay_pos = {
            let log = emitted.lock().unwrap();
            log.iter()
                .find(|s| s.status == PlayerStatus::Loading)
                .map(|s| s.position_ms)
        };
        assert_eq!(replay_pos, Some(0));
        assert_eq!(engine.inner.state.lock().unwrap().start_ms, 0);
    }

    fn decode_packets_for_test(
        opened: &mut OpenedStream,
        target_packets: usize,
    ) -> (usize, usize, u32, usize, f32) {
        let mut decoded_packets = 0usize;
        let mut decoded_frames = 0usize;
        let mut sample_rate = 0u32;
        let mut channels = 0usize;
        let mut peak = 0.0f32;
        let mut sample_buf: Option<SampleBuffer<f32>> = None;

        while decoded_packets < target_packets {
            let pkt = match opened.format.next_packet() {
                Ok(p) => p,
                Err(SymphoniaError::ResetRequired) => {
                    opened.decoder.reset();
                    continue;
                }
                Err(err) => panic!("unexpected demux error at packet {decoded_packets}: {err}"),
            };
            if pkt.track_id() != opened.track_id {
                continue;
            }
            let audio_buf = opened
                .decoder
                .decode(&pkt)
                .expect("Symphonia AAC packet decode must succeed");
            let spec = *audio_buf.spec();
            let frames = audio_buf.frames();
            if frames == 0 {
                continue;
            }
            sample_rate = spec.rate;
            channels = spec.channels.count();
            let needed = frames * channels;
            if sample_buf.as_ref().is_none_or(|b| b.capacity() < needed) {
                sample_buf = Some(SampleBuffer::<f32>::new(
                    (audio_buf.capacity() as u64).max(frames as u64),
                    spec,
                ));
            }
            let sbuf = sample_buf.as_mut().unwrap();
            sbuf.copy_interleaved_ref(audio_buf);
            for &s in sbuf.samples() {
                assert!(s.is_finite(), "decoded PCM sample must be finite");
                peak = peak.max(s.abs());
            }
            decoded_frames += frames;
            decoded_packets += 1;
        }

        (decoded_packets, decoded_frames, sample_rate, channels, peak)
    }

    /// Live network integration test using the signed-in session and an installed yt-dlp.
    /// Exercises end-to-end YouTube Music stream resolution,
    /// HTTP Range fetching (start + mid + tail), Symphonia container probing & AAC PCM decoding,
    /// seeking across byte ranges without HTTP 403, yt-dlp fallback, and CPAL device discovery.
    ///
    /// Marked `#[ignore]` so offline `cargo test` stays deterministic; run explicitly via:
    /// `cargo test live_resolve_stream_decode_and_seek_real_tracks -- --ignored`
    #[test]
    #[ignore = "live playback uses the signed-in account, may affect history and requires yt-dlp"]
    fn live_resolve_stream_decode_and_seek_real_tracks() {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .unwrap();
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .build()
            .unwrap();
        let cancel = Arc::new(AtomicBool::new(false));
        // A synthetic SAPISID alone skips signed-in stream resolution. Like the
        // quality-tier tests, exercise the session the application actually uses.
        let data_dir = std::path::PathBuf::from(std::env::var_os("APPDATA").expect("APPDATA")).join("MeloDesk");
        let cookie = crate::account::load_persisted_cookie_header_readonly(&data_dir)
            .expect("a connected YouTube Music account is required for live playback");

        // Verify both a real YouTube Music Art Track (I0_ZXHzKysc) and a Music Video (dQw4w9WgXcQ).
        for (label, video_id) in [
            ("YTM Art Track (IU - Blueming)", "I0_ZXHzKysc"),
            ("Music Video (Rick Astley)", "dQw4w9WgXcQ"),
        ] {
            let resolved = rt
                .block_on(resolver::resolve_audio_stream(
                    &http,
                    video_id,
                    &cookie,
                    AudioQuality::High,
                    &cancel,
                ))
                .unwrap_or_else(|e| panic!("resolve_audio_stream failed for {label} ({video_id}): {e:?}"));

            println!(
                "[LIVE] {label} ({video_id}): source={:?} itag={:?} mime={:?} len={:?} dur={}ms title={:?}",
                resolved.source,
                resolved.itag,
                resolved.mime_type,
                resolved.content_length,
                resolved.duration_ms,
                resolved.title,
            );
            assert!(!resolved.url.is_empty());
            assert!(resolved.duration_ms > 30_000, "expected duration > 30s");

            let mut opened = open_and_probe_stream(&resolved, &http, rt.handle(), &cancel, None)
                .unwrap_or_else(|e| panic!("open_and_probe_stream failed for {video_id}: {e:?}"));

            let (pkts0, frames0, rate0, ch0, peak0) = decode_packets_for_test(&mut opened, 80);
            println!(
                "[LIVE] {video_id} start decode: pkts={pkts0} frames={frames0} rate={rate0}Hz ch={ch0} peak={peak0:.4}"
            );
            assert!(rate0 >= 22_050);
            assert!(ch0 >= 1);
            assert!(frames0 > 40_000);

            // Seek to 50% of the track (proves mid-stream Range fetches succeed without HTTP 403).
            let mid_ms = resolved.duration_ms / 2;
            let actual_mid = seek_format(opened.format.as_mut(), opened.track_id, opened.time_base, mid_ms)
                .expect("mid-track seek must succeed");
            opened.decoder.reset();
            let (pkts_mid, frames_mid, _, _, peak_mid) = decode_packets_for_test(&mut opened, 40);
            println!(
                "[LIVE] {video_id} mid seek ({mid_ms}ms -> {actual_mid}ms): pkts={pkts_mid} frames={frames_mid} peak={peak_mid:.4}"
            );
            assert!(frames_mid > 20_000);
            assert!(
                peak0 > 0.01 || peak_mid > 0.01,
                "expected non-silent decoded PCM audio (peak0={peak0}, peak_mid={peak_mid})"
            );

            // Seek to 90% of the track (proves tail-stream Range fetches succeed without HTTP 403).
            let tail_ms = (resolved.duration_ms * 9) / 10;
            let actual_tail = seek_format(opened.format.as_mut(), opened.track_id, opened.time_base, tail_ms)
                .expect("tail-track seek must succeed");
            opened.decoder.reset();
            let (pkts_tail, frames_tail, _, _, peak_tail) = decode_packets_for_test(&mut opened, 20);
            println!(
                "[LIVE] {video_id} tail seek ({tail_ms}ms -> {actual_tail}ms): pkts={pkts_tail} frames={frames_tail} peak={peak_tail:.4}"
            );
            assert!(frames_tail > 10_000);
        }

        // Also explicitly verify the yt-dlp fallback path resolves & decodes a real Art Track.
        let ytdlp_resolved = rt
            .block_on(resolver::resolve_via_yt_dlp_only(
                &http,
                "I0_ZXHzKysc",
                &cookie,
                AudioQuality::High,
                &cancel,
            ))
            .expect("yt-dlp fallback resolution must succeed for I0_ZXHzKysc");
        assert_eq!(ytdlp_resolved.source, ResolveSource::YtDlp);
        let mut ytdlp_opened =
            open_and_probe_stream(&ytdlp_resolved, &http, rt.handle(), &cancel, None)
                .expect("yt-dlp stream must open and probe cleanly");
        let (ypkts, yframes, yrate, ych, ypeak) = decode_packets_for_test(&mut ytdlp_opened, 40);
        println!(
            "[LIVE] yt-dlp fallback I0_ZXHzKysc: itag={:?} pkts={ypkts} frames={yframes} rate={yrate}Hz ch={ych} peak={ypeak:.4}",
            ytdlp_resolved.itag
        );
        assert!(yframes > 20_000);

        // Verify WASAPI / default CPAL audio host + full NativeAudioEngine live playback pipeline
        // (muted so test runs silently while exercising CPAL WASAPI stream, rtrb ring buffer,
        // LinearResampler, clock progression, seek, pause, and resume on a real Art Track).
        let host = cpal::default_host();
        if let Some(dev) = host.default_output_device() {
            let cfg = dev.default_output_config().expect("default output config");
            println!(
                "[LIVE] CPAL default output: rate={}Hz ch={} fmt={:?}",
                cfg.sample_rate().0,
                cfg.channels(),
                cfg.sample_format()
            );

            let engine = NativeAudioEngine::new(
                http.clone(),
                rt.handle().clone(),
                AudioEngineCallbacks {
                    read_cookie: Arc::new(move || cookie.clone()),
                    on_state: Arc::new(|_| {}),
                    on_key: Arc::new(|_| {}),
                    on_crossfaded: Arc::new(|_| {}),
                },
            );
            engine.set_muted(true);
            engine.load("I0_ZXHzKysc".to_string(), true);

            let deadline = Instant::now() + Duration::from_secs(15);
            while Instant::now() < deadline {
                let st = engine.state();
                assert_ne!(
                    st.status,
                    PlayerStatus::Error,
                    "NativeAudioEngine entered Error state: {:?}",
                    st.error
                );
                if st.status == PlayerStatus::Playing && st.position_ms >= 350 {
                    break;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            let playing_st = engine.state();
            println!(
                "[LIVE] NativeAudioEngine playing I0_ZXHzKysc: status={:?} pos={}ms dur={}ms",
                playing_st.status, playing_st.position_ms, playing_st.duration_ms
            );
            assert_eq!(playing_st.status, PlayerStatus::Playing);
            assert!(
                playing_st.position_ms >= 350,
                "expected audio clock to advance via WASAPI callback, got {}ms",
                playing_st.position_ms
            );

            engine.seek(90_000);
            let seek_deadline = Instant::now() + Duration::from_secs(6);
            while Instant::now() < seek_deadline {
                let st = engine.state();
                if st.status == PlayerStatus::Playing && st.position_ms >= 90_200 {
                    break;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            let seeked_st = engine.state();
            println!(
                "[LIVE] NativeAudioEngine after seek(90000): status={:?} pos={}ms",
                seeked_st.status, seeked_st.position_ms
            );
            assert_eq!(seeked_st.status, PlayerStatus::Playing);
            assert!(
                seeked_st.position_ms >= 89_000,
                "expected seeked position near 90s, got {}ms",
                seeked_st.position_ms
            );

            engine.pause();
            assert_eq!(engine.state().status, PlayerStatus::Paused);
            engine.dispose();
        }
    }

    #[cfg(windows)]
    fn count_webview2_processes() -> usize {
        let output = std::process::Command::new("tasklist")
            .args(["/FI", "IMAGENAME eq msedgewebview2.exe", "/NH", "/FO", "CSV"])
            .output();
        let Ok(out) = output else {
            return 0;
        };
        let text = String::from_utf8_lossy(&out.stdout);
        text.lines()
            .filter(|l| l.to_ascii_lowercase().contains("msedgewebview2.exe"))
            .count()
    }

    /// Live Premium 256 kbps integration test reading the user's real signed-in cookies
    /// strictly READ-ONLY from `%APPDATA%\MeloDesk\account_cookies.dat`.
    /// Proves:
    /// 1. Real YouTube Music Art Tracks resolve to Premium 256 kbps (`itag 774` Opus 256k or `itag 141` AAC 256k).
    /// 2. Full 0% / 50% / 95% HTTP 206 multi-range probe succeeds (zero 403).
    /// 3. `HttpRangeMediaSource` + Symphonia + `NativeOpusDecoder` decode non-silent PCM at start, 50%, and 90% seeks.
    /// 4. Zero transient `msedgewebview2.exe` processes are spawned or leaked.
    ///
    /// Run via:
    /// `cargo test live_resolve_256kbps_premium_streams -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_resolve_256kbps_premium_streams() {
        let appdata = std::env::var("APPDATA").expect("APPDATA env var required for live Premium test");
        let data_dir = std::path::PathBuf::from(appdata).join("MeloDesk");
        let cookie = crate::account::load_persisted_cookie_header_readonly(&data_dir)
            .expect("signed-in Premium account_cookies.dat required in %APPDATA%\\MeloDesk");

        #[cfg(windows)]
        let wv2_before = count_webview2_processes();

        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .unwrap();
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .build()
            .unwrap();
        let cancel = Arc::new(AtomicBool::new(false));

        let tracks = [
            ("White Noise (리하츠)", "-tQAPqRoGLc"),
            ("IU - Blueming", "I0_ZXHzKysc"),
            ("IU - 밤편지", "6744glqD6lk"),
        ];

        let mut saw_opus_774 = false;
        let mut saw_aac_141 = false;

        for (label, video_id) in tracks {
            let t0 = Instant::now();
            let resolved = rt
                .block_on(resolver::resolve_audio_stream(
                    &http,
                    video_id,
                    &cookie,
                    AudioQuality::High,
                    &cancel,
                ))
                .unwrap_or_else(|e| {
                    panic!("256kbps resolve failed for {label} ({video_id}): {e:?}")
                });
            let resolve_ms = t0.elapsed().as_millis();

            println!(
                "[LIVE-256K] {label} ({video_id}) [{resolve_ms}ms]: source={:?} itag={:?} bitrate={}kbps mime={:?} len={:?} dur={}ms title={:?}",
                resolved.source,
                resolved.itag,
                resolved.bitrate / 1000,
                resolved.mime_type,
                resolved.content_length,
                resolved.duration_ms,
                resolved.title,
            );

            assert!(
                matches!(resolved.itag, Some(774 | 141)),
                "expected Premium 256kbps itag 774 or 141 for {label} ({video_id}), got {:?}",
                resolved.itag
            );
            assert!(
                resolved.bitrate >= 200_000,
                "expected bitrate >= 200kbps, got {} bps",
                resolved.bitrate
            );
            if resolved.itag == Some(774) {
                saw_opus_774 = true;
            }
            if resolved.itag == Some(141) {
                saw_aac_141 = true;
            }

            let mut opened = open_and_probe_stream(&resolved, &http, rt.handle(), &cancel, None)
                .unwrap_or_else(|e| panic!("open_and_probe_stream failed for {video_id}: {e:?}"));

            let (pkts0, frames0, rate0, ch0, peak0) = decode_packets_for_test(&mut opened, 60);
            println!(
                "[LIVE-256K] {video_id} start decode: codec={:?} pkts={pkts0} frames={frames0} rate={rate0}Hz ch={ch0} peak={peak0:.4}",
                opened.codec_params.codec
            );
            assert!(rate0 >= 44_100, "expected >=44.1kHz, got {rate0}");
            assert_eq!(ch0, 2, "expected stereo output");
            assert!(frames0 > 30_000);

            // 50% seek
            let mid_ms = resolved.duration_ms / 2;
            let actual_mid =
                seek_format(opened.format.as_mut(), opened.track_id, opened.time_base, mid_ms)
                    .expect("50% seek must succeed");
            opened.decoder.reset();
            let (pkts_mid, frames_mid, _, _, peak_mid) = decode_packets_for_test(&mut opened, 40);
            println!(
                "[LIVE-256K] {video_id} 50% seek ({mid_ms}ms -> {actual_mid}ms): pkts={pkts_mid} frames={frames_mid} peak={peak_mid:.4}"
            );
            assert!(frames_mid > 20_000);
            assert!(
                peak0 > 0.01 || peak_mid > 0.01,
                "expected non-silent PCM (peak0={peak0}, peak_mid={peak_mid})"
            );

            // 90% seek
            let tail_ms = (resolved.duration_ms * 9) / 10;
            let actual_tail =
                seek_format(opened.format.as_mut(), opened.track_id, opened.time_base, tail_ms)
                    .expect("90% seek must succeed");
            opened.decoder.reset();
            let (pkts_tail, frames_tail, _, _, peak_tail) = decode_packets_for_test(&mut opened, 20);
            println!(
                "[LIVE-256K] {video_id} 90% seek ({tail_ms}ms -> {actual_tail}ms): pkts={pkts_tail} frames={frames_tail} peak={peak_tail:.4}"
            );
            assert!(frames_tail > 10_000);
        }

        println!("[LIVE-256K] Summary: saw_opus_774={saw_opus_774}, saw_aac_141={saw_aac_141}");
        assert!(
            saw_opus_774 || saw_aac_141,
            "expected at least one 256kbps format (774 or 141)"
        );

        #[cfg(windows)]
        {
            let wv2_after = count_webview2_processes();
            println!("[LIVE-256K] WebView2 process count: before={wv2_before}, after={wv2_after}");
            assert!(
                wv2_after <= wv2_before,
                "resolution must NOT spawn or leak WebView2 processes (before={wv2_before}, after={wv2_after})"
            );
        }
    }

    #[test]
    fn load_at_with_duration_preserves_position_and_duration_across_paused_to_loading() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let emitted = Arc::new(Mutex::new(Vec::<PlayerState>::new()));
        let emitted_cb = Arc::clone(&emitted);
        let engine = NativeAudioEngine::new(
            reqwest::Client::new(),
            rt.handle().clone(),
            AudioEngineCallbacks {
                read_cookie: Arc::new(String::new),
                on_state: Arc::new(move |st| {
                    emitted_cb.lock().unwrap().push(st);
                }),
                on_key: Arc::new(|_| {}),
                on_crossfaded: Arc::new(|_| {}),
            },
        );

        engine.load_at_with_duration("dQw4w9WgXcQ".to_string(), false, 120_000, 240_000);
        let paused = engine.state();
        assert_eq!(paused.status, PlayerStatus::Paused);
        assert_eq!(paused.position_ms, 120_000);
        assert_eq!(paused.duration_ms, 240_000);

        // Pressing Play on startup transitions Paused -> Loading without dropping duration_ms or position_ms to 0.
        engine.play();
        let snapshots = emitted.lock().unwrap().clone();
        let loading = snapshots
            .iter()
            .find(|s| s.status == PlayerStatus::Loading)
            .expect("play() must emit Loading snapshot");
        assert_eq!(loading.position_ms, 120_000);
        assert_eq!(loading.duration_ms, 240_000);

        // Restoring past the hinted duration clamps cleanly to duration_ms.
        engine.load_at_with_duration("dQw4w9WgXcQ".to_string(), false, 300_000, 240_000);
        let clamped = engine.state();
        assert_eq!(clamped.position_ms, 240_000);
        assert_eq!(clamped.duration_ms, 240_000);

        // Relaunching a track saved at 0:00 with a known duration hint must NOT pin progress at 0:00 / 0:00,
        // and seeking while paused before Play must update start position while keeping duration_ms intact.
        emitted.lock().unwrap().clear();
        engine.load_at_with_duration("dQw4w9WgXcQ".to_string(), false, 0, 215_000);
        let zero_start = engine.state();
        assert_eq!(zero_start.status, PlayerStatus::Paused);
        assert_eq!(zero_start.position_ms, 0);
        assert_eq!(zero_start.duration_ms, 215_000);

        engine.seek(60_000);
        let sought_paused = engine.state();
        assert_eq!(sought_paused.status, PlayerStatus::Paused);
        assert_eq!(sought_paused.position_ms, 60_000);
        assert_eq!(sought_paused.duration_ms, 215_000);

        engine.play();
        let after_seek_play = emitted.lock().unwrap().clone();
        let loading_after_seek = after_seek_play
            .iter()
            .find(|s| s.status == PlayerStatus::Loading)
            .expect("play() after paused seek must emit Loading snapshot");
        assert_eq!(loading_after_seek.position_ms, 60_000);
        assert_eq!(loading_after_seek.duration_ms, 215_000);
    }

    #[test]
    fn set_quality_updates_tier_and_preserves_paused_position() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let engine = test_engine(rt.handle());
        assert_eq!(engine.quality(), AudioQuality::High);

        // Changing quality while Idle simply stores the new tier.
        engine.set_quality(AudioQuality::Normal);
        assert_eq!(engine.quality(), AudioQuality::Normal);
        assert_eq!(engine.state().status, PlayerStatus::Idle);

        // Changing quality while Paused preserves resume position without auto-playing.
        engine.load("dQw4w9WgXcQ".to_string(), false);
        engine.seek(64_000);
        engine.set_quality(AudioQuality::Low);
        assert_eq!(engine.quality(), AudioQuality::Low);
        let st = engine.state();
        assert_eq!(st.status, PlayerStatus::Paused);
        assert_eq!(st.position_ms, 64_000);
        assert_eq!(engine.inner.state.lock().unwrap().start_ms, 64_000);

        // Same-tier call is a no-op (does not bump generation).
        let gen_before = engine.inner.state.lock().unwrap().generation;
        engine.set_quality(AudioQuality::Low);
        assert_eq!(engine.inner.state.lock().unwrap().generation, gen_before);
    }

    /// Live 3-tier Audio Quality verification against `-tQAPqRoGLc` using strictly read-only
    /// signed-in cookies from `%APPDATA%\MeloDesk\account_cookies.dat`.
    /// Proves all 3 tiers resolve to their expected itags & bitrates and decode clean non-silent PCM:
    /// - `High` (`높게`): itag `774` (~258 kbps Opus) or `141` (~257 kbps AAC)
    /// - `Normal` (`보통`): itag `251` (~130–160 kbps Opus) or `140` (~128 kbps AAC)
    /// - `Low` (`낮게`): itag `249` (~50 kbps Opus) or `139` (~48 kbps AAC) or `250` (~70 kbps Opus)
    ///
    /// Run via:
    /// `cargo test live_resolve_all_three_audio_quality_tiers -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_resolve_all_three_audio_quality_tiers() {
        let appdata = std::env::var("APPDATA").expect("APPDATA env var required");
        let data_dir = std::path::PathBuf::from(appdata).join("MeloDesk");
        let cookie = crate::account::load_persisted_cookie_header_readonly(&data_dir)
            .expect("signed-in account_cookies.dat required in %APPDATA%\\MeloDesk");

        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .unwrap();
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .build()
            .unwrap();
        let cancel = Arc::new(AtomicBool::new(false));
        let video_id = "-tQAPqRoGLc";

        for quality in [AudioQuality::High, AudioQuality::Normal, AudioQuality::Low] {
            let t0 = Instant::now();
            let resolved = rt
                .block_on(resolver::resolve_audio_stream(
                    &http,
                    video_id,
                    &cookie,
                    quality,
                    &cancel,
                ))
                .unwrap_or_else(|e| panic!("resolve failed for {quality:?} ({video_id}): {e:?}"));
            let elapsed_ms = t0.elapsed().as_millis();

            println!(
                "[LIVE-TIER] {quality:?} ({video_id}) [{elapsed_ms}ms]: source={:?} itag={:?} bitrate={}kbps mime={:?} len={:?}",
                resolved.source,
                resolved.itag,
                resolved.bitrate / 1000,
                resolved.mime_type,
                resolved.content_length,
            );

            match quality {
                AudioQuality::High => {
                    assert!(
                        matches!(resolved.itag, Some(774 | 141)),
                        "High expected itag 774 or 141, got {:?}",
                        resolved.itag
                    );
                    assert!(
                        resolved.bitrate >= 200_000,
                        "High expected >=200kbps, got {} bps",
                        resolved.bitrate
                    );
                }
                AudioQuality::Normal => {
                    assert!(
                        matches!(resolved.itag, Some(251 | 140)),
                        "Normal expected itag 251 or 140 (never 774/141), got {:?}",
                        resolved.itag
                    );
                    assert!(
                        (100_000..200_000).contains(&resolved.bitrate),
                        "Normal expected 100-200kbps, got {} bps",
                        resolved.bitrate
                    );
                }
                AudioQuality::Low => {
                    assert!(
                        matches!(resolved.itag, Some(249 | 139 | 250)),
                        "Low expected itag 249, 139, or 250, got {:?}",
                        resolved.itag
                    );
                    assert!(
                        resolved.bitrate <= 95_000,
                        "Low expected <=95kbps, got {} bps",
                        resolved.bitrate
                    );
                }
            }

            let mut opened = open_and_probe_stream(&resolved, &http, rt.handle(), &cancel, None)
                .unwrap_or_else(|e| panic!("open/probe failed for {quality:?}: {e:?}"));
            let (pkts, frames, rate, ch, peak) = decode_packets_for_test(&mut opened, 50);
            println!(
                "[LIVE-TIER] {quality:?} decode: codec={:?} pkts={pkts} frames={frames} rate={rate}Hz ch={ch} peak={peak:.4}",
                opened.codec_params.codec
            );
            assert!(rate >= 22_050);
            assert!(ch >= 1);
            assert!(frames > 20_000);
            assert!(peak > 0.01, "expected non-silent decoded PCM for {quality:?}, got peak={peak}");
        }
    }

    /// Live waveform & persistent WASAPI verification across real Premium 256 kbps track switches:
    /// - `Opus 774` (`-tQAPqRoGLc`) -> `Opus 774` (`I0_ZXHzKysc`)
    /// - `Opus 774` (`I0_ZXHzKysc`) -> `AAC 141` (`6744glqD6lk`)
    /// - `AAC 141` (`6744glqD6lk`) -> `Opus 774` (`-tQAPqRoGLc`)
    ///
    /// Verifies BOTH:
    /// 1. Exact PCM waveform across every mid-chorus switch boundary (`render_audio_callback` +
    ///    `map_channels` + `LinearResampler` + `NativeOpusDecoder` SoftClip): 0 NaN/Inf, 0 samples > 1.0,
    ///    smooth 10ms fade-out to exact 0.0 valley + 10ms fade-in, zero white-noise burst.
    /// 2. Live `NativeAudioEngine` (muted) switching across all 3 tracks reuses ONE single persistent
    ///    WASAPI `cpal::Stream` (`stream_open_count() == 1`).
    ///
    /// Run via:
    /// `cargo test live_track_switch_waveform_opus774_and_aac141 -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_track_switch_waveform_opus774_and_aac141() {
        let appdata = std::env::var("APPDATA").expect("APPDATA env var required");
        let data_dir = std::path::PathBuf::from(appdata).join("MeloDesk");
        let cookie = crate::account::load_persisted_cookie_header_readonly(&data_dir)
            .expect("signed-in account_cookies.dat required in %APPDATA%\\MeloDesk");

        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .unwrap();
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .build()
            .unwrap();
        let cancel = Arc::new(AtomicBool::new(false));

        let tracks = [
            ("White Noise (Opus 774)", "-tQAPqRoGLc"),
            ("IU - Blueming (Opus 774)", "I0_ZXHzKysc"),
            ("IU - 밤편지 (AAC 141)", "6744glqD6lk"),
            ("White Noise return (Opus 774)", "-tQAPqRoGLc"),
        ];

        let out_rate = 48_000u32;
        let out_channels = 2usize;
        let (handle, shared, mut ctx, gain_step, env_step) = test_callback_rig(
            out_rate,
            out_channels,
            aligned_ring_capacity(out_rate, out_channels),
            1.0,
            0.0,
        );

        let mut all_pcm: Vec<f32> = Vec::new();
        let mut switch_frames: Vec<usize> = Vec::new();

        for (idx, (label, vid)) in tracks.iter().enumerate() {
            let gen = (idx + 1) as u64;
            let resolved = rt
                .block_on(resolver::resolve_audio_stream(
                    &http,
                    vid,
                    &cookie,
                    AudioQuality::High,
                    &cancel,
                ))
                .unwrap_or_else(|e| panic!("resolve failed for {label}: {e:?}"));
            let mut opened = open_and_probe_stream(&resolved, &http, rt.handle(), &cancel, None)
                .unwrap_or_else(|e| panic!("open/probe failed for {label}: {e:?}"));

            // Seek straight into a loud chorus (~60s) with Opus SeekPreRoll so every switch
            // tests worst-case full-amplitude transitions rather than silent intros!
            let actual_ms = seek_with_preroll(
                opened.format.as_mut(),
                opened.decoder.as_mut(),
                opened.track_id,
                opened.codec_params.codec,
                opened.time_base,
                60_000,
            )
            .expect("seek 60s must succeed");

            // Trigger track switch flush from previous track (10ms fade-out + drain).
            if idx > 0 {
                switch_frames.push(all_pcm.len() / out_channels);
                handle.request_flush();
                let mut flush_block = vec![0.0f32; 480 * out_channels];
                for _ in 0..3 {
                    render_audio_callback(&mut ctx, &mut flush_block, gain_step, env_step);
                    all_pcm.extend_from_slice(&flush_block);
                }
                assert!(shared.fade_complete.load(Ordering::Acquire));
                assert!(handle.is_ring_empty(0));
            }

            assert!(handle.acquire_for_generation(gen, &cancel, || true));

            let mut sample_buf: Option<SampleBuffer<f32>> = None;
            let mut mapped_buf = Vec::new();
            let mut resampled_buf = Vec::new();
            let mut resampler = LinearResampler::new(
                opened.codec_params.sample_rate.unwrap_or(out_rate),
                out_rate,
                out_channels,
            );
            let mut errs = 0u32;

            // Pre-buffer ~120ms while callback holds MODE_SILENT.
            let mut pushed_total = 0usize;
            while pushed_total < (out_rate as usize * 120 / 1000) * out_channels {
                match decode_next_packet_to_resampled(
                    opened.format.as_mut(),
                    opened.decoder.as_mut(),
                    opened.track_id,
                    out_rate,
                    out_channels,
                    &cancel,
                    &mut sample_buf,
                    &mut mapped_buf,
                    &mut resampler,
                    &mut resampled_buf,
                    &mut errs,
                ) {
                    DecodeStep::Samples => {
                        let n = handle
                            .try_push_for_generation(0, gen, &resampled_buf, out_channels)
                            .expect("current gen push");
                        pushed_total += n;
                    }
                    DecodeStep::Skip => continue,
                    other => panic!("unexpected decode step during switch test: {}", matches!(other, DecodeStep::Eof)),
                }
            }

            // Render 80ms of live playback (10ms fade-in + 70ms steady music).
            handle.set_playing();
            let start_frame = all_pcm.len() / out_channels;
            let mut play_block = vec![0.0f32; 480 * out_channels];
            for _ in 0..8 {
                render_audio_callback(&mut ctx, &mut play_block, gain_step, env_step);
                all_pcm.extend_from_slice(&play_block);
            }
            let seg = &all_pcm[start_frame * out_channels..];
            let seg_peak = seg.iter().map(|s| s.abs()).fold(0.0f32, f32::max);
            println!(
                "[LIVE-SWITCH] #{idx} {label} itag={:?} @ {actual_ms}ms: entry_abs={:.5} seg_peak={seg_peak:.4}",
                resolved.itag,
                seg[0].abs()
            );
            assert!(seg[0].abs() < 0.01, "expected smooth fade-in at entry, got {}", seg[0]);
            assert!(seg_peak > 0.05, "expected audible chorus PCM for {label}, got peak={seg_peak}");
        }

        // Inspect entire captured switch waveform: 0 NaN/Inf, 0 clipping >1.0, zero noise burst,
        // and every switch boundary passes through an exact 0.0 silence valley!
        let mut non_finite = 0usize;
        let mut over_one = 0usize;
        let mut max_peak = 0.0f32;
        for &s in &all_pcm {
            if !s.is_finite() {
                non_finite += 1;
            } else {
                if s.abs() > 1.0 {
                    over_one += 1;
                }
                max_peak = max_peak.max(s.abs());
            }
        }
        assert_eq!(non_finite, 0, "detected non-finite PCM samples!");
        assert_eq!(over_one, 0, "detected >1.0 PCM samples!");

        for (i, &sf) in switch_frames.iter().enumerate() {
            // Inspect window [sf - 240 .. sf + 1920] covering outgoing tail, 10ms fade-out, 0.0 valley, 10ms fade-in.
            let win_start = sf.saturating_sub(240);
            let win_end = (sf + 1920).min(all_pcm.len() / out_channels);
            let mut zero_run = 0usize;
            let mut max_zero_run = 0usize;
            let mut boundary_max_delta = 0.0f32;
            // Check 10ms fade-out (sf..sf+480) and 10ms fade-in (sf+1440..sf+1920) smoothness.
            for f in win_start..win_end {
                let l = all_pcm[f * out_channels];
                let r = all_pcm[f * out_channels + 1];
                if l == 0.0 && r == 0.0 {
                    zero_run += 1;
                    max_zero_run = max_zero_run.max(zero_run);
                } else {
                    zero_run = 0;
                }
                if f > win_start {
                    let dl = (l - all_pcm[(f - 1) * out_channels]).abs();
                    let dr = (r - all_pcm[(f - 1) * out_channels + 1]).abs();
                    boundary_max_delta = boundary_max_delta.max(dl).max(dr);
                }
            }
            println!(
                "[LIVE-SWITCH] boundary #{i}: max_zero_valley={max_zero_run} frames ({:.1}ms), window_max_delta={boundary_max_delta:.4}",
                max_zero_run as f32 / 48.0
            );
            assert!(
                max_zero_run >= 480,
                "expected >=10ms clean zero valley between tracks at boundary #{i}, got {max_zero_run} frames"
            );
        }
        println!("[LIVE-SWITCH] Full waveform sanity: total_frames={}, peak={max_peak:.4}, nf={non_finite}, >1={over_one}", all_pcm.len() / out_channels);

        // 2. Live NativeAudioEngine (muted) switch across Opus 774 -> AAC 141 -> Opus 774:
        //    proves persistent WASAPI stream is created ONCE and reused across all track switches!
        let host = cpal::default_host();
        if host.default_output_device().is_some() {
            let cookie_cb = cookie.clone();
            let engine = NativeAudioEngine::new(
                http.clone(),
                rt.handle().clone(),
                AudioEngineCallbacks {
                    read_cookie: Arc::new(move || cookie_cb.clone()),
                    on_state: Arc::new(|_| {}),
                    on_key: Arc::new(|_| {}),
                    on_crossfaded: Arc::new(|_| {}),
                },
            );
            engine.set_muted(true);

            for (label, vid) in [
                ("Opus 774", "-tQAPqRoGLc"),
                ("AAC 141", "6744glqD6lk"),
                ("Opus 774", "I0_ZXHzKysc"),
            ] {
                engine.load(vid.to_string(), true);
                let deadline = Instant::now() + Duration::from_secs(15);
                while Instant::now() < deadline {
                    let st = engine.state();
                    assert_ne!(st.status, PlayerStatus::Error, "error on {label}: {:?}", st.error);
                    if st.status == PlayerStatus::Playing && st.position_ms >= 200 {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(30));
                }
                let st = engine.state();
                println!(
                    "[LIVE-SWITCH-ENGINE] {label} ({vid}): status={:?} pos={}ms stream_opens={}",
                    st.status,
                    st.position_ms,
                    engine.inner.output.stream_open_count()
                );
                assert_eq!(st.status, PlayerStatus::Playing);
                assert!(st.position_ms >= 200);
            }

            assert_eq!(
                engine.inner.output.stream_open_count(),
                1,
                "persistent WASAPI stream must be opened ONCE and reused across all Opus/AAC track switches"
            );
            engine.dispose();
        }
    }

    #[test]
    fn equal_power_gains_preserve_unit_power_and_exact_endpoints() {
        assert_eq!(equal_power_gains(0.0), (1.0, 0.0));
        assert_eq!(equal_power_gains(-0.5), (1.0, 0.0));
        assert_eq!(equal_power_gains(f32::NAN), (1.0, 0.0));
        assert_eq!(equal_power_gains(1.0), (0.0, 1.0));
        assert_eq!(equal_power_gains(1.5), (0.0, 1.0));

        let (mid_a, mid_b) = equal_power_gains(0.5);
        assert!((mid_a - std::f32::consts::FRAC_1_SQRT_2).abs() < 1e-5);
        assert!((mid_b - std::f32::consts::FRAC_1_SQRT_2).abs() < 1e-5);

        let mut prev_a = 1.0f32;
        let mut prev_b = 0.0f32;
        for step in 0..=100 {
            let t = step as f32 / 100.0;
            let (ga, gb) = equal_power_gains(t);
            assert!(ga >= 0.0 && gb >= 0.0);
            let power = ga * ga + gb * gb;
            assert!(
                (power - 1.0).abs() < 1e-5,
                "equal-power invariant violated at t={t}: {ga}^2 + {gb}^2 = {power}"
            );
            assert!(ga <= prev_a + 1e-6);
            assert!(gb >= prev_b - 1e-6);
            prev_a = ga;
            prev_b = gb;
        }
    }

    #[test]
    fn effective_crossfade_ms_handles_disabled_and_short_track_clamping() {
        assert_eq!(effective_crossfade_ms(0, 200_000, Some(200_000)), 0);
        assert_eq!(effective_crossfade_ms(4, 0, Some(200_000)), 0);
        assert_eq!(effective_crossfade_ms(4, 200_000, Some(180_000)), 4_000);
        assert_eq!(effective_crossfade_ms(12, 200_000, None), 12_000);
        // Values above MAX_CROSSFADE_SECONDS clamp to 12s.
        assert_eq!(effective_crossfade_ms(30, 200_000, Some(200_000)), 12_000);
        // Short Track A (20s) with 12s requested clamps cleanly to (20000 - 4000)/2 = 8000ms.
        assert_eq!(effective_crossfade_ms(12, 20_000, Some(200_000)), 8_000);
        // Very short Track A (5s) disables crossfade completely.
        assert_eq!(effective_crossfade_ms(4, 5_000, Some(200_000)), 0);
        // Short Track B (10s) clamps to (10000 - 4000)/2 = 3000ms.
        assert_eq!(effective_crossfade_ms(8, 200_000, Some(10_000)), 3_000);
        // Very short Track B (5s) disables crossfade completely.
        assert_eq!(effective_crossfade_ms(4, 200_000, Some(5_000)), 0);
    }

    #[test]
    fn callback_equal_power_crossfade_mixes_promotes_and_handles_pause_early_eof_and_flush() {
        let channels = 2usize;
        let out_rate = 48_000u32;
        let (handle, shared, mut ctx, gain_step, env_step) = test_callback_rig(
            out_rate,
            channels,
            aligned_ring_capacity(out_rate, channels),
            1.0,
            1.0,
        );
        let cancel = AtomicBool::new(false);

        // 1. Steady Deck 0 (+0.6) crossfading into Deck 1 (-0.6) over 2400 frames (50 ms),
        //    plus extra tail in Deck 0 to verify auto-drain and extra frames in Deck 1 for zero-gap post-xfade.
        assert!(handle.acquire_for_generation(1, &cancel, || true));
        let deck0_pcm = vec![0.6f32; 4000 * channels];
        assert_eq!(
            handle.try_push_for_generation(0, 1, &deck0_pcm, channels),
            Some(deck0_pcm.len())
        );
        handle.set_playing();

        let mut block = vec![0.0f32; 480 * channels];
        render_audio_callback(&mut ctx, &mut block, gain_step, env_step);
        assert!((block[0] - 0.6).abs() < 1e-5);

        // Acquire standby Deck 1 without interrupting Deck 0!
        assert!(handle.acquire_standby_deck(1, 2, &cancel));
        let deck1_pcm = vec![-0.6f32; 5000 * channels];
        assert_eq!(
            handle.try_push_for_generation(1, 2, &deck1_pcm, channels),
            Some(deck1_pcm.len())
        );

        let xfade_frames = 2400u64;
        assert!(handle.start_crossfade(0, 1, xfade_frames));

        let mut xfade_out = Vec::<f32>::new();
        // Render 2 blocks (960 frames), then pause mid-crossfade, then resume and finish!
        for _ in 0..2 {
            render_audio_callback(&mut ctx, &mut block, gain_step, env_step);
            xfade_out.extend_from_slice(&block);
        }
        assert!(ctx.xfade_active);
        assert_eq!(shared.xfade_state.load(Ordering::Acquire), XFADE_ACTIVE);

        // Pause mid-crossfade -> 10ms smooth ramp-out to exact 0.0 while keeping xfade_active intact!
        handle.request_pause();
        let mut pause_buf = Vec::<f32>::new();
        for _ in 0..2 {
            render_audio_callback(&mut ctx, &mut block, gain_step, env_step);
            pause_buf.extend_from_slice(&block);
        }
        assert!(shared.fade_complete.load(Ordering::Acquire));
        assert!(ctx.xfade_active, "pause mid-crossfade must preserve active crossfade state");
        assert_eq!(pause_buf[pause_buf.len() - 1], 0.0);

        // Resume mid-crossfade -> smoothly ramps back in and finishes crossfade + promotes Deck 1!
        handle.set_playing();
        let mut post_resume = Vec::<f32>::new();
        for _ in 0..5 {
            render_audio_callback(&mut ctx, &mut block, gain_step, env_step);
            post_resume.extend_from_slice(&block);
        }
        assert!(!ctx.xfade_active, "crossfade must finish after resuming");
        assert_eq!(shared.xfade_state.load(Ordering::Acquire), XFADE_IDLE);
        assert_eq!(shared.active_deck.load(Ordering::Acquire), 1);
        assert!(handle.is_ring_empty(0), "old Deck 0 tail must be auto-drained after promotion");
        // Final frames must be pure Deck 1 (-0.6) with zero gap!
        let tail = post_resume[post_resume.len() - 2];
        assert!((tail - (-0.6)).abs() < 1e-5, "expected steady Deck 1 (-0.6), got {tail}");
        // Verify Deck 1 played_frames tracked every frame from start of crossfade onward!
        assert!(shared.decks[1].played_frames.load(Ordering::Acquire) > xfade_frames);

        // 2. Constructive hot-signal crossfade (+0.95 on Deck 1 -> +0.95 on Deck 0):
        //    proves soft-limiter keeps every sample finite and strictly within [-1.0, 1.0],
        //    AND tests Deck A running dry early before crossfade finishes!
        assert!(handle.acquire_standby_deck(0, 3, &cancel));
        // Push only 480 frames left on Deck 1 (current active) after draining & refilling via flush.
        handle.request_flush();
        for _ in 0..3 {
            render_audio_callback(&mut ctx, &mut block, gain_step, env_step);
        }
        assert!(shared.fade_complete.load(Ordering::Acquire));
        assert!(handle.is_ring_empty(0) && handle.is_ring_empty(1));

        assert!(handle.acquire_for_generation(4, &cancel, || true));
        let hot_a = vec![0.95f32; 960 * channels]; // only 20ms of audio!
        assert_eq!(
            handle.try_push_for_generation(0, 4, &hot_a, channels),
            Some(hot_a.len())
        );
        handle.set_playing();
        render_audio_callback(&mut ctx, &mut block, gain_step, env_step); // 480 frames (10ms fade-in), 480 left

        assert!(handle.acquire_standby_deck(1, 5, &cancel));
        let hot_b = vec![0.95f32; 4000 * channels];
        assert_eq!(
            handle.try_push_for_generation(1, 5, &hot_b, channels),
            Some(hot_b.len())
        );
        // 50ms crossfade while Deck 0 only has 10ms remaining -> Deck 0 decays smoothly on dry EOF!
        assert!(handle.start_crossfade(0, 1, 2400));

        let mut hot_captured = Vec::<f32>::new();
        for _ in 0..7 {
            render_audio_callback(&mut ctx, &mut block, gain_step, env_step);
            hot_captured.extend_from_slice(&block);
        }
        assert_eq!(shared.active_deck.load(Ordering::Acquire), 1);
        assert_eq!(shared.xfade_state.load(Ordering::Acquire), XFADE_IDLE);
        let mut max_delta = 0.0f32;
        for f in 0..(hot_captured.len() / channels) {
            let s = hot_captured[f * channels];
            assert!(s.is_finite() && s.abs() <= 1.0, "clipped/non-finite sample {s} at frame {f}");
            if f > 0 {
                max_delta = max_delta.max((s - hot_captured[(f - 1) * channels]).abs());
            }
        }
        assert!(
            max_delta < 0.02,
            "expected click-free early-EOF crossfade (max_delta < 0.02), got {max_delta:.5}"
        );
        // After crossfade completes, Deck 1 plays pure +0.95 cleanly.
        assert!((hot_captured[hot_captured.len() - 2] - 0.95).abs() < 1e-4);

        // 3. Manual flush (load/seek) mid-crossfade aborts cleanly and drains BOTH decks!
        assert!(handle.acquire_standby_deck(0, 6, &cancel));
        assert_eq!(
            handle.try_push_for_generation(0, 6, &vec![-0.7f32; 3000 * channels], channels),
            Some(3000 * channels)
        );
        assert_eq!(
            handle.try_push_for_generation(1, 5, &vec![0.7f32; 3000 * channels], channels),
            Some(3000 * channels)
        );
        assert!(handle.start_crossfade(1, 0, 2400));
        render_audio_callback(&mut ctx, &mut block, gain_step, env_step);
        assert!(ctx.xfade_active);

        handle.request_flush();
        for _ in 0..3 {
            render_audio_callback(&mut ctx, &mut block, gain_step, env_step);
        }
        assert!(!ctx.xfade_active);
        assert_eq!(shared.xfade_state.load(Ordering::Acquire), XFADE_IDLE);
        assert!(shared.fade_complete.load(Ordering::Acquire));
        assert!(handle.is_ring_empty(0));
        assert!(handle.is_ring_empty(1));
    }

    #[test]
    fn engine_manual_load_seek_set_next_and_disable_cancel_preload_and_crossfade() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let engine = test_engine(rt.handle());

        assert_eq!(engine.crossfade_seconds(), DEFAULT_CROSSFADE_SECONDS);
        engine.set_crossfade(8);
        assert_eq!(engine.crossfade_seconds(), 8);
        engine.set_crossfade(99);
        assert_eq!(engine.crossfade_seconds(), MAX_CROSSFADE_SECONDS);

        let attach_fake_preload_and_draining = |next_id: &str| -> (Arc<AtomicBool>, Arc<AtomicBool>) {
            let mut guard = engine.inner.state.lock().unwrap();
            let p_worker = WorkerHandle::new(100, 0, 1);
            let p_cancel = Arc::clone(&p_worker.cancel);
            guard.next_video_id = Some(next_id.to_string());
            guard.preload = Some(Arc::new(PreloadHandle {
                video_id: next_id.to_string(),
                quality: AudioQuality::High,
                deck: 1,
                worker: p_worker,
                preload_ready: AtomicBool::new(true),
                promoted: AtomicBool::new(false),
                failed: AtomicBool::new(false),
                metadata: Mutex::new(None),
                wake_mu: Mutex::new(()),
                wake_cv: Condvar::new(),
            }));
            let d_worker = WorkerHandle::new(99, 0, 0);
            let d_cancel = Arc::clone(&d_worker.cancel);
            guard.draining_worker = Some(d_worker);
            (p_cancel, d_cancel)
        };

        // 1. Changing next track cancels mismatched preload immediately.
        let (p_cancel, _) = attach_fake_preload_and_draining("I0_ZXHzKysc");
        engine.set_next(Some("6744glqD6lk".to_string()));
        assert!(p_cancel.load(Ordering::Acquire));
        assert!(engine.inner.state.lock().unwrap().preload.is_none());

        // 2. Setting crossfade to 0 cancels pending preload immediately.
        let (p_cancel, _) = attach_fake_preload_and_draining("6744glqD6lk");
        engine.set_crossfade(0);
        assert_eq!(engine.crossfade_seconds(), 0);
        assert!(p_cancel.load(Ordering::Acquire));
        assert!(engine.inner.state.lock().unwrap().preload.is_none());

        // 3. Manual seek cancels BOTH preload AND active crossfade draining worker.
        engine.set_crossfade(4);
        let (p_cancel, d_cancel) = attach_fake_preload_and_draining("6744glqD6lk");
        engine.seek(30_000);
        assert!(p_cancel.load(Ordering::Acquire));
        assert!(d_cancel.load(Ordering::Acquire));
        assert!(engine.inner.state.lock().unwrap().preload.is_none());
        assert!(engine.inner.state.lock().unwrap().draining_worker.is_none());

        // 4. Manual load cancels BOTH preload AND active crossfade draining worker.
        let (p_cancel, d_cancel) = attach_fake_preload_and_draining("6744glqD6lk");
        engine.load("dQw4w9WgXcQ".to_string(), false);
        assert!(p_cancel.load(Ordering::Acquire));
        assert!(d_cancel.load(Ordering::Acquire));
        assert!(engine.inner.state.lock().unwrap().preload.is_none());
        assert!(engine.inner.state.lock().unwrap().draining_worker.is_none());
    }

    /// Live natural-end dual-deck equal-power crossfade verification between two real Premium 256 kbps tracks:
    /// - Track A: `-tQAPqRoGLc` (`Opus 774`, 48 kHz)
    /// - Track B: `6744glqD6lk` (`AAC 141`, 44.1 kHz — proves cross-codec & cross-rate crossfade!)
    ///
    /// Verifies BOTH:
    /// 1. Real decoded PCM from Track A & Track B crossfaded through `render_audio_callback`:
    ///    zero NaN/Inf, zero clipping (`|s| <= 1.0`), clean Deck B promotion, zero silence gap!
    /// 2. Full `NativeAudioEngine` (muted) seeking Track A to `duration - 16s` with `crossfade = 4s`
    ///    and `set_next(Some(Track B))`: preload succeeds in the 12s lead window, crossfade triggers
    ///    naturally without `Ended`, emits `player:crossfaded(Track B)`, reuses ONE WASAPI stream
    ///    (`stream_open_count() == 1`), and Track B continues playing cleanly past the 4s crossfade!
    ///
    /// Run via:
    /// `cargo test live_crossfade_natural_end_two_tracks -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_crossfade_natural_end_two_tracks() {
        let appdata = std::env::var("APPDATA").expect("APPDATA env var required");
        let data_dir = std::path::PathBuf::from(appdata).join("MeloDesk");
        let cookie = crate::account::load_persisted_cookie_header_readonly(&data_dir)
            .expect("signed-in account_cookies.dat required in %APPDATA%\\MeloDesk");

        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .unwrap();
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .build()
            .unwrap();
        let cancel = Arc::new(AtomicBool::new(false));

        let track_a = "-tQAPqRoGLc"; // Opus 774 (48 kHz)
        let track_b = "6744glqD6lk"; // AAC 141 (44.1 kHz) or Opus 774

        // 1. Real-PCM dual-deck equal-power crossfade waveform verification (1.0s overlap at 48 kHz stereo).
        let out_rate = 48_000u32;
        let out_channels = 2usize;
        let (handle, shared, mut ctx, gain_step, env_step) = test_callback_rig(
            out_rate,
            out_channels,
            aligned_ring_capacity(out_rate, out_channels),
            1.0,
            0.0,
        );

        let decode_segment = |vid: &str, seek_ms: u64, target_frames: usize| -> (ResolvedAudio, Vec<f32>) {
            let resolved = rt
                .block_on(resolver::resolve_audio_stream(
                    &http,
                    vid,
                    &cookie,
                    AudioQuality::High,
                    &cancel,
                ))
                .unwrap_or_else(|e| panic!("resolve failed for {vid}: {e:?}"));
            let mut opened = open_and_probe_stream(&resolved, &http, rt.handle(), &cancel, None)
                .unwrap_or_else(|e| panic!("open/probe failed for {vid}: {e:?}"));
            let _ = seek_with_preroll(
                opened.format.as_mut(),
                opened.decoder.as_mut(),
                opened.track_id,
                opened.codec_params.codec,
                opened.time_base,
                seek_ms,
            );
            let mut sample_buf: Option<SampleBuffer<f32>> = None;
            let mut mapped_buf = Vec::new();
            let mut resampled_buf = Vec::new();
            let mut resampler = LinearResampler::new(
                opened.codec_params.sample_rate.unwrap_or(out_rate),
                out_rate,
                out_channels,
            );
            let mut errs = 0u32;
            let mut pcm = Vec::with_capacity(target_frames * out_channels);
            while pcm.len() < target_frames * out_channels {
                match decode_next_packet_to_resampled(
                    opened.format.as_mut(),
                    opened.decoder.as_mut(),
                    opened.track_id,
                    out_rate,
                    out_channels,
                    &cancel,
                    &mut sample_buf,
                    &mut mapped_buf,
                    &mut resampler,
                    &mut resampled_buf,
                    &mut errs,
                ) {
                    DecodeStep::Samples => pcm.extend_from_slice(&resampled_buf),
                    DecodeStep::Skip => continue,
                    DecodeStep::Eof => break,
                    other => panic!("unexpected decode step: {}", matches!(other, DecodeStep::Cancelled)),
                }
            }
            pcm.truncate(target_frames * out_channels);
            (resolved, pcm)
        };

        let (res_a, pcm_a) = decode_segment(track_a, 60_000, 72_000); // 1.5s loud Track A
        let (res_b, pcm_b) = decode_segment(track_b, 60_000, 72_000); // 1.5s loud Track B
        println!(
            "[LIVE-XFADE-PCM] Track A ({track_a}) itag={:?}, Track B ({track_b}) itag={:?}",
            res_a.itag, res_b.itag
        );
        assert!(handle.acquire_for_generation(1, &cancel, || true));
        assert_eq!(
            handle.try_push_for_generation(0, 1, &pcm_a, out_channels),
            Some(pcm_a.len())
        );
        handle.set_playing();

        let mut all_pcm = Vec::<f32>::new();
        let mut block = vec![0.0f32; 480 * out_channels];
        // Play 0.25s solo Track A.
        for _ in 0..25 {
            render_audio_callback(&mut ctx, &mut block, gain_step, env_step);
            all_pcm.extend_from_slice(&block);
        }
        // Preload Track B onto Deck 1 and run 1.0s equal-power crossfade + 0.25s solo Track B.
        assert!(handle.acquire_standby_deck(1, 2, &cancel));
        assert_eq!(
            handle.try_push_for_generation(1, 2, &pcm_b, out_channels),
            Some(pcm_b.len())
        );
        assert!(handle.start_crossfade(0, 1, 48_000));
        for _ in 0..125 {
            render_audio_callback(&mut ctx, &mut block, gain_step, env_step);
            all_pcm.extend_from_slice(&block);
        }

        assert_eq!(shared.active_deck.load(Ordering::Acquire), 1);
        assert_eq!(shared.xfade_state.load(Ordering::Acquire), XFADE_IDLE);
        assert!(handle.is_ring_empty(0));

        let mut non_finite = 0usize;
        let mut clipped = 0usize;
        let mut peak = 0.0f32;
        for &s in &all_pcm {
            if !s.is_finite() {
                non_finite += 1;
            } else {
                if s.abs() > 1.0 {
                    clipped += 1;
                }
                peak = peak.max(s.abs());
            }
        }
        println!(
            "[LIVE-XFADE-PCM] total_frames={} peak={peak:.4} non_finite={non_finite} clipped={clipped}",
            all_pcm.len() / out_channels
        );
        assert_eq!(non_finite, 0);
        assert_eq!(clipped, 0);
        assert!(peak > 0.05, "expected audible crossfaded music, got peak={peak}");

        // 2. Full live NativeAudioEngine natural-end crossfade (muted, real WASAPI stream).
        let host = cpal::default_host();
        if host.default_output_device().is_some() {
            let crossfaded_events = Arc::new(Mutex::new(Vec::<String>::new()));
            let ended_events = Arc::new(Mutex::new(Vec::<Option<String>>::new()));
            let xfade_cb = Arc::clone(&crossfaded_events);
            let ended_cb = Arc::clone(&ended_events);
            let cookie_cb = cookie.clone();

            let engine = NativeAudioEngine::new(
                http.clone(),
                rt.handle().clone(),
                AudioEngineCallbacks {
                    read_cookie: Arc::new(move || cookie_cb.clone()),
                    on_state: Arc::new(move |st| {
                        if st.status == PlayerStatus::Ended {
                            ended_cb.lock().unwrap().push(st.video_id);
                        }
                    }),
                    on_key: Arc::new(|_| {}),
                    on_crossfaded: Arc::new(move |vid| {
                        xfade_cb.lock().unwrap().push(vid);
                    }),
                },
            );
            engine.set_muted(true);
            engine.set_crossfade(4);
            engine.set_next(Some(track_b.to_string()));
            engine.load(track_a.to_string(), true);

            // Wait for Track A to start playing and know its duration.
            let deadline = Instant::now() + Duration::from_secs(15);
            while Instant::now() < deadline {
                let st = engine.state();
                assert_ne!(st.status, PlayerStatus::Error, "Track A failed: {:?}", st.error);
                if st.status == PlayerStatus::Playing && st.duration_ms > 30_000 && st.position_ms >= 200 {
                    break;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            let st_a = engine.state();
            assert_eq!(st_a.status, PlayerStatus::Playing);
            assert!(st_a.duration_ms > 30_000);
            let seek_target = st_a.duration_ms.saturating_sub(16_000);
            println!(
                "[LIVE-XFADE-ENGINE] Track A playing (dur={}ms), seeking to {}ms (16s before end)...",
                st_a.duration_ms, seek_target
            );
            engine.seek(seek_target);

            // Wait for natural crossfade into Track B (~12s lead -> triggers at ~4s remaining).
            let xfade_deadline = Instant::now() + Duration::from_secs(24);
            while Instant::now() < xfade_deadline {
                let st = engine.state();
                assert_ne!(st.status, PlayerStatus::Error, "Engine errored: {:?}", st.error);
                if !crossfaded_events.lock().unwrap().is_empty() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(50));
            }

            let fired = crossfaded_events.lock().unwrap().clone();
            println!(
                "[LIVE-XFADE-ENGINE] player:crossfaded fired: {:?}, ended_events: {:?}, stream_opens={}",
                fired,
                ended_events.lock().unwrap().clone(),
                engine.inner.output.stream_open_count()
            );
            assert_eq!(
                fired,
                vec![track_b.to_string()],
                "expected natural player:crossfaded event for Track B"
            );
            assert!(
                ended_events.lock().unwrap().is_empty(),
                "natural crossfade must transition smoothly WITHOUT emitting Ended!"
            );
            assert_eq!(engine.inner.output.stream_open_count(), 1);

            // Wait ~5.2s so the 4s crossfade completes cleanly and Track B continues playing solo!
            let post_deadline = Instant::now() + Duration::from_secs(8);
            while Instant::now() < post_deadline {
                let st = engine.state();
                assert_ne!(st.status, PlayerStatus::Error, "Track B errored: {:?}", st.error);
                if st.video_id.as_deref() == Some(track_b) && st.position_ms >= 4_600 {
                    break;
                }
                std::thread::sleep(Duration::from_millis(50));
            }

            let final_st = engine.state();
            let xfade_still_active = engine
                .inner
                .output
                .active
                .lock()
                .unwrap()
                .as_ref()
                .is_some_and(|h| h.is_crossfade_active());
            println!(
                "[LIVE-XFADE-ENGINE] Post-crossfade Track B: video_id={:?} status={:?} pos={}ms dur={}ms xfade_active={} stream_opens={}",
                final_st.video_id,
                final_st.status,
                final_st.position_ms,
                final_st.duration_ms,
                xfade_still_active,
                engine.inner.output.stream_open_count()
            );
            assert_eq!(final_st.video_id.as_deref(), Some(track_b));
            assert_eq!(final_st.status, PlayerStatus::Playing);
            assert!(
                final_st.position_ms >= 4_500,
                "expected Track B to continue cleanly past 4s crossfade, got {}ms",
                final_st.position_ms
            );
            assert!(!xfade_still_active, "crossfade should have completed and promoted Deck B");
            assert_eq!(
                engine.inner.output.stream_open_count(),
                1,
                "persistent WASAPI stream must stay open (stream_opens == 1) across natural crossfade"
            );
            engine.dispose();
        }
    }

    #[test]
    fn airplay_sink_keeps_unity_pcm_gain_and_fades_on_mute() {
        let volume = Arc::new(AtomicU8::new(25));
        let muted = Arc::new(AtomicBool::new(false));
        let normalize = Arc::new(AtomicBool::new(false));
        let eq_bits = default_eq_gains_bits();
        let eq_gen = Arc::new(AtomicU64::new(0));
        let host = AudioOutputHost::new(
            Arc::clone(&volume),
            Arc::clone(&muted),
            normalize,
            eq_bits,
            eq_gen,
        );

        let mut pull = host.activate_airplay_sink(100);
        assert!(host.is_airplay_mode());
        let handle = host.ensure_open().expect("AirPlay sink handle must be open");
        assert_eq!(handle.shared.out_rate, AIRPLAY_SAMPLE_RATE);
        assert_eq!(handle.shared.out_channels, AIRPLAY_CHANNELS);
        assert_eq!(handle.shared.output_latency_ms.load(Ordering::Relaxed), 100);

        let cancel = AtomicBool::new(false);
        assert!(handle.acquire_for_generation(1, &cancel, || true));
        // Push 2000 frames of constant 0.5 stereo signal so fade-in settles at unity.
        let samples = vec![0.5f32; 2000 * 2];
        let pushed = handle.try_push_for_generation(0, 1, &samples, 2).unwrap();
        assert_eq!(pushed, samples.len());
        handle.set_playing();

        let mut out = vec![0.0f32; 704]; // 352 stereo frames
        pull(&mut out);
        pull(&mut out);
        pull(&mut out);
        // Even though volume=25%, hardware_volume=true means PCM stays at full 0.5 (unity gain 1.0)!
        let tail = out[out.len() - 1];
        assert!(
            (tail - 0.5).abs() < 1e-4,
            "expected full-scale 0.5 PCM under AirPlay hardware volume, got {tail}"
        );

        // Muting must smoothly ramp PCM to 0.0.
        muted.store(true, Ordering::Relaxed);
        pull(&mut out);
        pull(&mut out);
        let muted_tail = out[out.len() - 1];
        assert!(
            muted_tail.abs() < 1e-4,
            "expected muted AirPlay PCM to decay to 0.0, got {muted_tail}"
        );

        host.deactivate_airplay_sink();
        assert!(!host.is_airplay_mode());
    }

    #[test]
    fn airplay_volume_sync_preserves_local_volume_and_handles_mute_and_external_raise() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let engine = test_engine(rt.handle());

        // User had PC speakers at 82%, unmuted.
        engine.set_volume(82);
        assert_eq!(engine.state().volume, 82);
        assert!(!engine.state().muted);

        // HomePod connects reporting 30% hardware volume -> app slider syncs to 30% without losing 82%.
        let _pull = engine.inner.on_airplay_session_ready(100, 30);
        assert_eq!(engine.state().volume, 30);
        assert!(!engine.state().muted);

        // User mutes in app -> muted=true, remembered HomePod volume stays 30%.
        engine.set_muted(true);
        assert!(engine.state().muted);
        assert_eq!(engine.state().volume, 30);

        // Poller reads back -144dB (0%) while muted -> MUST NOT clobber remembered 30%!
        engine.inner.apply_airplay_device_volume(0);
        assert!(engine.state().muted);
        assert_eq!(engine.state().volume, 30);

        // User raises volume directly on HomePod (e.g. touch/Siri -> 45%) -> unmutes & syncs slider to 45%!
        engine.inner.apply_airplay_device_volume(45);
        assert!(!engine.state().muted);
        assert_eq!(engine.state().volume, 45);

        // Disconnect back to local Windows -> restores original 82% PC volume!
        engine.inner.on_airplay_session_disconnected(false);
        assert_eq!(engine.state().volume, 82);
        assert!(!engine.state().muted);
    }

    #[test]
    fn airplay_output_switch_preserves_live_playback_position_in_both_directions() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let engine = test_engine(rt.handle());

        // Simulate an active track playing on local 48 kHz WASAPI at 65.000s (started from 0:00).
        let pc_shared = Arc::new(OutputSharedState::new_with_dsp(
            48_000,
            2,
            aligned_ring_capacity(48_000, 2),
            Arc::clone(&engine.inner.volume),
            Arc::clone(&engine.inner.muted),
            Arc::clone(&engine.inner.normalize),
            Arc::clone(&engine.inner.eq_gains_bits),
            Arc::clone(&engine.inner.eq_generation),
        ));
        let (prod_a, _cons_a) = RingBuffer::<f32>::new(pc_shared.ring_capacity);
        let (prod_b, _cons_b) = RingBuffer::<f32>::new(pc_shared.ring_capacity);
        pc_shared.mode.store(MODE_PLAYING, Ordering::Release);
        pc_shared.decks[0].owner_generation.store(1, Ordering::Release);
        pc_shared.decks[0]
            .played_frames
            .store(48_000 * 65, Ordering::Release);
        *lock_unpoison(&engine.inner.output.active) = Some(Arc::new(OutputHandle {
            producers: [Mutex::new(prod_a), Mutex::new(prod_b)],
            shared: Arc::clone(&pc_shared),
        }));

        let pc_worker = WorkerHandle::new(1, 0, 0);
        pc_worker.attach_output(&pc_shared, 0);
        pc_worker.ready.store(true, Ordering::Release);
        {
            let mut guard = lock_unpoison(&engine.inner.state);
            guard.gen_alloc = 1;
            guard.generation = 1;
            guard.start_ms = 0;
            guard.worker = Some(Arc::clone(&pc_worker));
            guard.player.video_id = Some("dQw4w9WgXcQ".to_string());
            guard.player.status = PlayerStatus::Playing;
            guard.player.duration_ms = 213_000;
            guard.player.position_ms = 64_000;
        }

        // Switch PC -> AirPlay: playback position MUST stay at 65,000ms (never reset to 0).
        let _pull = engine.inner.on_airplay_session_ready(100, 40);
        let after_connect = lock_unpoison(&engine.inner.state).start_ms;
        assert_eq!(
            after_connect, 65_000,
            "PC -> AirPlay switch must preserve 65,000ms playback position, got {after_connect}ms"
        );

        // Simulate track now playing 20s further on AirPlay (44.1 kHz, 100ms lead -> heard 84,900ms).
        let ap_handle = engine
            .inner
            .output
            .ensure_open()
            .expect("AirPlay sink should be open");
        let ap_gen = {
            let mut guard = lock_unpoison(&engine.inner.state);
            let gen = guard.alloc_generation();
            guard.generation = gen;
            if let Some(old) = guard.worker.take() {
                old.cancel_and_wake();
            }
            ap_handle.shared.mode.store(MODE_PLAYING, Ordering::Release);
            ap_handle.shared.decks[0]
                .owner_generation
                .store(gen, Ordering::Release);
            ap_handle.shared.decks[0]
                .played_frames
                .store(AIRPLAY_SAMPLE_RATE as u64 * 20, Ordering::Release);
            let ap_worker = WorkerHandle::new(gen, 65_000, 0);
            ap_worker.attach_output(&ap_handle.shared, 0);
            ap_worker.ready.store(true, Ordering::Release);
            guard.worker = Some(ap_worker);
            guard.player.status = PlayerStatus::Playing;
            guard.player.position_ms = 84_000;
            gen
        };
        assert!(ap_gen > 1);

        // Switch AirPlay -> PC: playback position MUST stay at latency-adjusted 84,900ms.
        engine.inner.on_airplay_session_disconnected(false);
        let after_disconnect = lock_unpoison(&engine.inner.state).start_ms;
        assert_eq!(
            after_disconnect, 84_900,
            "AirPlay -> PC switch must preserve latency-adjusted 84,900ms position, got {after_disconnect}ms"
        );
    }

    #[test]
    fn airplay_disconnect_while_playing_never_deadlocks_and_emits_disconnected() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let engine = Arc::new(test_engine(rt.handle()));

        let seen_statuses = Arc::new(Mutex::new(Vec::<AirPlayStatus>::new()));
        let seen_c = Arc::clone(&seen_statuses);
        engine.attach_airplay(
            None,
            Arc::new(move |st| {
                lock_unpoison(&seen_c).push(st.status);
            }),
        );

        // Put engine into active AirPlay playback with a playing track.
        let _pull = engine.inner.on_airplay_session_ready(100, 35);
        {
            let ap = lock_unpoison(&engine.inner.airplay).clone().unwrap();
            ap.force_connected_for_test();
        }
        {
            let mut guard = lock_unpoison(&engine.inner.state);
            guard.player.video_id = Some("dQw4w9WgXcQ".to_string());
            guard.player.status = PlayerStatus::Playing;
            guard.player.duration_ms = 213_000;
            guard.player.position_ms = 42_000;
        }

        // Call `engine.airplay_disconnect()` on a helper thread with a strict 2s deadline
        // so a self-deadlock on `EngineInner::airplay` fails fast instead of hanging cargo test.
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let engine_c = Arc::clone(&engine);
        std::thread::spawn(move || {
            engine_c.airplay_disconnect();
            let _ = done_tx.send(());
        });

        assert!(
            done_rx.recv_timeout(Duration::from_secs(2)).is_ok(),
            "airplay_disconnect() deadlocked while switching HomePod -> PC!"
        );
        assert!(!engine.inner.output.is_airplay_mode());
        assert_eq!(engine.airplay_state().status, AirPlayStatus::Disconnected);
        assert!(
            lock_unpoison(&seen_statuses).contains(&AirPlayStatus::Disconnected),
            "UI must receive AirPlayStatus::Disconnected event"
        );
    }
}
