use std::f64::consts::PI;

pub const EQ_BAND_COUNT: usize = 5;
const EQ_FREQUENCIES: [f64; EQ_BAND_COUNT] = [60.0, 230.0, 910.0, 3600.0, 14000.0];
const EQ_MIN_DB: f32 = -12.0;
const EQ_MAX_DB: f32 = 12.0;

const FLAT_EPSILON_DB: f64 = 0.05;
const MAX_LOUDNESS_ATTENUATION_DB: f32 = 18.0;

/// Computes linear playback gain from YouTube's `playerConfig.audioConfig.loudnessDb`.
/// Positive `loudnessDb` means the track is mastered hotter than YouTube's -14 LUFS target,
/// so we attenuate cleanly without ever amplifying quiet tracks into digital clipping.
#[inline]
pub(crate) fn loudness_gain(loudness_db: Option<f32>, enabled: bool) -> f32 {
    if !enabled {
        return 1.0;
    }
    let Some(db) = loudness_db else {
        return 1.0;
    };
    if !db.is_finite() || db <= 0.0 {
        return 1.0;
    }
    10.0_f32.powf(-db.min(MAX_LOUDNESS_ATTENUATION_DB) / 20.0)
}

#[inline]
pub fn clamp_eq_band_db(db: f32) -> f32 {
    if db.is_finite() {
        db.clamp(EQ_MIN_DB, EQ_MAX_DB)
    } else {
        0.0
    }
}

#[derive(Debug, Clone, Copy)]
struct BiquadCoeffs {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
    bypass: bool,
}

impl BiquadCoeffs {
    const IDENTITY: Self = Self {
        b0: 1.0,
        b1: 0.0,
        b2: 0.0,
        a1: 0.0,
        a2: 0.0,
        bypass: true,
    };

    /// RBJ Audio EQ Cookbook low-shelf filter (S = 1.0), computed in `f64` to eliminate
    /// catastrophic cancellation and unstable poles at high sample rates (192–768 kHz).
    fn low_shelf(sample_rate: f64, freq: f64, gain_db: f64) -> Self {
        if gain_db.abs() < FLAT_EPSILON_DB || freq <= 0.0 || freq >= sample_rate * 0.45 {
            return Self::IDENTITY;
        }
        let a = 10.0_f64.powf(gain_db / 40.0);
        let w0 = 2.0 * PI * freq / sample_rate;
        let (sin_w0, cos_w0) = w0.sin_cos();
        let alpha = sin_w0 / 2.0 * std::f64::consts::SQRT_2;
        let two_sqrt_a_alpha = 2.0 * a.sqrt() * alpha;

        let b0 = a * ((a + 1.0) - (a - 1.0) * cos_w0 + two_sqrt_a_alpha);
        let b1 = 2.0 * a * ((a - 1.0) - (a + 1.0) * cos_w0);
        let b2 = a * ((a + 1.0) - (a - 1.0) * cos_w0 - two_sqrt_a_alpha);
        let a0 = (a + 1.0) + (a - 1.0) * cos_w0 + two_sqrt_a_alpha;
        let a1 = -2.0 * ((a - 1.0) + (a + 1.0) * cos_w0);
        let a2 = (a + 1.0) + (a - 1.0) * cos_w0 - two_sqrt_a_alpha;

        Self::normalize(b0, b1, b2, a0, a1, a2)
    }

    /// RBJ Audio EQ Cookbook peaking EQ filter (Q = 1.1), computed in `f64`.
    fn peaking(sample_rate: f64, freq: f64, gain_db: f64, q: f64) -> Self {
        if gain_db.abs() < FLAT_EPSILON_DB || freq <= 0.0 || freq >= sample_rate * 0.45 {
            return Self::IDENTITY;
        }
        let a = 10.0_f64.powf(gain_db / 40.0);
        let w0 = 2.0 * PI * freq / sample_rate;
        let (sin_w0, cos_w0) = w0.sin_cos();
        let alpha = sin_w0 / (2.0 * q);

        let b0 = 1.0 + alpha * a;
        let b1 = -2.0 * cos_w0;
        let b2 = 1.0 - alpha * a;
        let a0 = 1.0 + alpha / a;
        let a1 = -2.0 * cos_w0;
        let a2 = 1.0 - alpha / a;

        Self::normalize(b0, b1, b2, a0, a1, a2)
    }

    /// RBJ Audio EQ Cookbook high-shelf filter (S = 1.0), computed in `f64`.
    fn high_shelf(sample_rate: f64, freq: f64, gain_db: f64) -> Self {
        if gain_db.abs() < FLAT_EPSILON_DB || freq <= 0.0 || freq >= sample_rate * 0.45 {
            return Self::IDENTITY;
        }
        let a = 10.0_f64.powf(gain_db / 40.0);
        let w0 = 2.0 * PI * freq / sample_rate;
        let (sin_w0, cos_w0) = w0.sin_cos();
        let alpha = sin_w0 / 2.0 * std::f64::consts::SQRT_2;
        let two_sqrt_a_alpha = 2.0 * a.sqrt() * alpha;

        let b0 = a * ((a + 1.0) + (a - 1.0) * cos_w0 + two_sqrt_a_alpha);
        let b1 = -2.0 * a * ((a - 1.0) + (a + 1.0) * cos_w0);
        let b2 = a * ((a + 1.0) + (a - 1.0) * cos_w0 - two_sqrt_a_alpha);
        let a0 = (a + 1.0) - (a - 1.0) * cos_w0 + two_sqrt_a_alpha;
        let a1 = 2.0 * ((a - 1.0) - (a + 1.0) * cos_w0);
        let a2 = (a + 1.0) - (a - 1.0) * cos_w0 - two_sqrt_a_alpha;

        Self::normalize(b0, b1, b2, a0, a1, a2)
    }

    fn normalize(b0: f64, b1: f64, b2: f64, a0: f64, a1: f64, a2: f64) -> Self {
        if !a0.is_finite() || a0.abs() < 1e-12 {
            return Self::IDENTITY;
        }
        let inv = 1.0 / a0;
        let c = Self {
            b0: b0 * inv,
            b1: b1 * inv,
            b2: b2 * inv,
            a1: a1 * inv,
            a2: a2 * inv,
            bypass: false,
        };
        // Verify finiteness AND Jury stability criterion (|a2| < 1, 1 + a1 + a2 > 0, 1 - a1 + a2 > 0)
        // so all poles strictly satisfy |z| < 1 even at extreme sample rates.
        let finite = c.b0.is_finite()
            && c.b1.is_finite()
            && c.b2.is_finite()
            && c.a1.is_finite()
            && c.a2.is_finite();
        let jury_stable =
            c.a2.abs() < 1.0 && (1.0 + c.a1 + c.a2) > 1e-12 && (1.0 - c.a1 + c.a2) > 1e-12;
        if finite && jury_stable {
            c
        } else {
            Self::IDENTITY
        }
    }
}

/// Executes one Direct Form II Transposed biquad step in `f64`, flushing subnormals and
/// guaranteeing neither `y` nor the stored delay state `[z1, z2]` ever becomes non-finite
/// or overflows `f32` range.
#[inline(always)]
fn step_biquad(x: f64, c: &BiquadCoeffs, s: &mut [f64; 2]) -> f64 {
    let y = c.b0 * x + s[0];
    let z1 = c.b1 * x - c.a1 * y + s[1];
    let z2 = c.b2 * x - c.a2 * y;
    if y.is_finite() && z1.is_finite() && z2.is_finite() && (y as f32).is_finite() {
        s[0] = if z1.abs() < 1e-24 { 0.0 } else { z1 };
        s[1] = if z2.abs() < 1e-24 { 0.0 } else { z2 };
        y
    } else {
        *s = [0.0, 0.0];
        0.0
    }
}

/// Real-time safe 5-band graphic equalizer (zero allocations in `process_frame` / `process_interleaved`).
pub(crate) struct GraphicEq {
    sample_rate: f64,
    channels: usize,
    active: bool,
    coeffs: [BiquadCoeffs; EQ_BAND_COUNT],
    active_bands: [usize; EQ_BAND_COUNT],
    active_coeffs: [BiquadCoeffs; EQ_BAND_COUNT],
    active_len: usize,
    // Per-channel Direct Form II Transposed delay elements `[z1, z2]` per band in `f64`.
    state: Vec<[[f64; 2]; EQ_BAND_COUNT]>,
}

impl GraphicEq {
    pub fn new(sample_rate: u32, channels: usize) -> Self {
        let channels = channels.max(1);
        Self {
            sample_rate: sample_rate.max(1) as f64,
            channels,
            active: false,
            coeffs: [BiquadCoeffs::IDENTITY; EQ_BAND_COUNT],
            active_bands: [0; EQ_BAND_COUNT],
            active_coeffs: [BiquadCoeffs::IDENTITY; EQ_BAND_COUNT],
            active_len: 0,
            state: vec![[[0.0; 2]; EQ_BAND_COUNT]; channels],
        }
    }

    pub fn set_gains(&mut self, gains_db: [f32; EQ_BAND_COUNT]) {
        let clamped = gains_db.map(|g| f64::from(clamp_eq_band_db(g)));
        let sr = self.sample_rate;
        self.coeffs[0] = BiquadCoeffs::low_shelf(sr, EQ_FREQUENCIES[0], clamped[0]);
        self.coeffs[1] = BiquadCoeffs::peaking(sr, EQ_FREQUENCIES[1], clamped[1], 1.1);
        self.coeffs[2] = BiquadCoeffs::peaking(sr, EQ_FREQUENCIES[2], clamped[2], 1.1);
        self.coeffs[3] = BiquadCoeffs::peaking(sr, EQ_FREQUENCIES[3], clamped[3], 1.1);
        self.coeffs[4] = BiquadCoeffs::high_shelf(sr, EQ_FREQUENCIES[4], clamped[4]);
        let mut active_len = 0;
        for (idx, c) in self.coeffs.iter().enumerate() {
            if c.bypass {
                // Clear delay state of any bypassed band so re-enabling it later cannot emit a stale transient.
                for ch_state in &mut self.state {
                    ch_state[idx] = [0.0; 2];
                }
            } else {
                self.active_bands[active_len] = idx;
                self.active_coeffs[active_len] = *c;
                active_len += 1;
            }
        }
        self.active_len = active_len;
        self.active = active_len > 0;
    }

    #[inline]
    pub fn is_active(&self) -> bool {
        self.active
    }

    #[inline]
    pub fn reset_state(&mut self) {
        self.state.fill([[0.0; 2]; EQ_BAND_COUNT]);
    }

    /// Processes a single interleaved frame in-place. Bit-exact bypass when all bands are flat.
    #[inline]
    pub fn process_frame(&mut self, frame: &mut [f32]) {
        if !self.active {
            return;
        }
        let n = frame.len().min(self.channels);
        let active_len = self.active_len;
        for (c, sample) in frame.iter_mut().enumerate().take(n) {
            let mut x = f64::from(*sample);
            let ch_state = &mut self.state[c];
            for i in 0..active_len {
                let band = self.active_bands[i];
                x = step_biquad(x, &self.active_coeffs[i], &mut ch_state[band]);
            }
            *sample = x as f32;
        }
    }

    /// Processes a block of interleaved frames in-place using single-pass stack-hoisted
    /// active-band state (eliminating Vec indirection, bypassed-band branches, and repeated
    /// buffer passes). Produces bit-exact identical output and filter state to `process_frame`.
    #[inline]
    pub fn process_interleaved(&mut self, samples: &mut [f32]) {
        if !self.active || samples.len() < self.channels {
            return;
        }
        let len = self.active_len;
        let ac = &self.active_coeffs[..len];
        match self.channels {
            2 => {
                let mut st_l = [[0.0f64; 2]; EQ_BAND_COUNT];
                let mut st_r = [[0.0f64; 2]; EQ_BAND_COUNT];
                for i in 0..len {
                    let b = self.active_bands[i];
                    st_l[i] = self.state[0][b];
                    st_r[i] = self.state[1][b];
                }

                for frame in samples.as_chunks_mut::<2>().0 {
                    let mut xl = f64::from(frame[0]);
                    let mut xr = f64::from(frame[1]);
                    for (i, c) in ac.iter().enumerate() {
                        xl = step_biquad(xl, c, &mut st_l[i]);
                        xr = step_biquad(xr, c, &mut st_r[i]);
                    }
                    frame[0] = xl as f32;
                    frame[1] = xr as f32;
                }

                for i in 0..len {
                    let b = self.active_bands[i];
                    self.state[0][b] = st_l[i];
                    self.state[1][b] = st_r[i];
                }
            }
            1 => {
                let mut st = [[0.0f64; 2]; EQ_BAND_COUNT];
                for (slot, &b) in st.iter_mut().zip(&self.active_bands[..len]) {
                    *slot = self.state[0][b];
                }

                for sample in samples.iter_mut() {
                    let mut x = f64::from(*sample);
                    for (i, c) in ac.iter().enumerate() {
                        x = step_biquad(x, c, &mut st[i]);
                    }
                    *sample = x as f32;
                }

                for (&slot, &b) in st.iter().zip(&self.active_bands[..len]) {
                    self.state[0][b] = slot;
                }
            }
            ch => {
                for frame in samples.chunks_exact_mut(ch) {
                    self.process_frame(frame);
                }
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod prop_bridge {
    use super::*;

    /// Returns `(b0, b1, b2, a1, a2, bypass)` for each of the 5 RBJ biquad bands at `(sample_rate, gains)`.
    pub(crate) fn compute_all_band_coeffs(
        sample_rate: u32,
        gains: [f32; EQ_BAND_COUNT],
    ) -> [(f64, f64, f64, f64, f64, bool); EQ_BAND_COUNT] {
        let mut eq = GraphicEq::new(sample_rate, 2);
        eq.set_gains(gains);
        std::array::from_fn(|i| {
            let c = eq.coeffs[i];
            (c.b0, c.b1, c.b2, c.a1, c.a2, c.bypass)
        })
    }

    pub(crate) fn eq_state_all_finite(eq: &GraphicEq) -> bool {
        eq.state
            .iter()
            .all(|ch| ch.iter().all(|s| s[0].is_finite() && s[1].is_finite()))
    }

    pub(crate) fn eq_band_state_is_zero(eq: &GraphicEq, band: usize) -> bool {
        eq.state.iter().all(|ch| ch[band] == [0.0, 0.0])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn measure_sine_rms(eq: &mut GraphicEq, freq: f32, sample_rate: u32) -> f32 {
        eq.reset_state();
        let total = 4096usize;
        let skip = 1024usize;
        let mut sum_sq = 0.0_f64;
        for i in 0..total {
            let t = i as f32 / sample_rate as f32;
            let mut frame = [(2.0 * std::f32::consts::PI * freq * t).sin() * 0.25; 2];
            eq.process_frame(&mut frame);
            assert!(frame[0].is_finite() && frame[1].is_finite());
            if i >= skip {
                sum_sq += (frame[0] as f64) * (frame[0] as f64);
            }
        }
        (sum_sq / (total - skip) as f64).sqrt() as f32
    }

    #[test]
    fn flat_eq_is_bit_exact_bypass() {
        let mut eq = GraphicEq::new(48_000, 2);
        eq.set_gains([0.0; EQ_BAND_COUNT]);
        assert!(!eq.is_active());
        let original = [0.123456_f32, -0.654321_f32];
        let mut frame = original;
        eq.process_frame(&mut frame);
        assert_eq!(frame, original);
    }

    #[test]
    fn boost_and_cut_affect_target_band_and_remain_stable() {
        let sr = 48_000;
        let mut flat = GraphicEq::new(sr, 2);
        let base_60 = measure_sine_rms(&mut flat, 60.0, sr);
        let base_910 = measure_sine_rms(&mut flat, 910.0, sr);
        let base_14k = measure_sine_rms(&mut flat, 14_000.0, sr);

        let mut eq = GraphicEq::new(sr, 2);
        eq.set_gains([6.0, 0.0, -6.0, 0.0, 6.0]);
        assert!(eq.is_active());

        let boosted_60 = measure_sine_rms(&mut eq, 60.0, sr);
        let cut_910 = measure_sine_rms(&mut eq, 910.0, sr);
        let boosted_14k = measure_sine_rms(&mut eq, 14_000.0, sr);

        assert!(boosted_60 > base_60 * 1.4, "60Hz should boost: {boosted_60} vs {base_60}");
        assert!(cut_910 < base_910 * 0.65, "910Hz should cut: {cut_910} vs {base_910}");
        assert!(boosted_14k > base_14k * 1.3, "14kHz should boost: {boosted_14k} vs {base_14k}");
    }

    #[test]
    fn loudness_gain_attenuates_hot_tracks_and_keeps_quiet_tracks_unity() {
        assert_eq!(loudness_gain(Some(6.0), false), 1.0);
        assert_eq!(loudness_gain(None, true), 1.0);
        assert_eq!(loudness_gain(Some(-4.0), true), 1.0);
        assert_eq!(loudness_gain(Some(0.0), true), 1.0);
        let g6 = loudness_gain(Some(6.0), true);
        assert!((g6 - 0.5011872).abs() < 1e-4, "expected ~-6dB gain, got {g6}");
        let clamped = loudness_gain(Some(40.0), true);
        assert!((clamped - 10.0_f32.powf(-18.0 / 20.0)).abs() < 1e-5);
    }

    #[test]
    fn process_interleaved_is_bit_exact_with_process_frame_for_mono_stereo_and_multichannel() {
        for channels in [1usize, 2, 6] {
            for gains in [
                [6.0, -3.5, 4.0, -6.0, 5.5],
                [0.0, 4.5, 0.0, -4.5, 0.0],
                [0.0; EQ_BAND_COUNT],
            ] {
                let mut eq_frame = GraphicEq::new(48_000, channels);
                let mut eq_block = GraphicEq::new(48_000, channels);
                eq_frame.set_gains(gains);
                eq_block.set_gains(gains);

                let frames = 512usize;
                let mut input = Vec::with_capacity(frames * channels);
                for i in 0..frames {
                    let t = i as f32 / 48_000.0;
                    for c in 0..channels {
                        let s = if i == 250 && c == 0 {
                            f32::NAN
                        } else if i == 300 && c == channels - 1 {
                            f32::INFINITY
                        } else if i > 400 {
                            1e-26
                        } else {
                            (2.0 * std::f32::consts::PI * (120.0 + c as f32 * 310.0) * t).sin() * 0.4
                        };
                        input.push(s);
                    }
                }

                let mut out_frame = input.clone();
                for f in out_frame.chunks_exact_mut(channels) {
                    eq_frame.process_frame(f);
                }
                let mut out_block = input;
                eq_block.process_interleaved(&mut out_block);

                assert_eq!(out_frame.len(), out_block.len());
                for (idx, (a, b)) in out_frame.iter().zip(out_block.iter()).enumerate() {
                    assert_eq!(
                        a.to_bits(),
                        b.to_bits(),
                        "bit mismatch at ch={channels} gains={gains:?} sample={idx}: {a} vs {b}"
                    );
                }
            }
        }
    }

    #[test]
    fn ad02_f64_biquad_is_accurate_and_stable_through_384khz_and_768khz() {
        for &sr in &[8_000u32, 22_050, 32_000, 44_100, 48_000, 192_000, 384_000, 768_000] {
            for step in -24..=24 {
                let db = step as f64 * 0.5;
                for (idx, &freq) in EQ_FREQUENCIES.iter().enumerate() {
                    let c = match idx {
                        0 => BiquadCoeffs::low_shelf(sr as f64, freq, db),
                        4 => BiquadCoeffs::high_shelf(sr as f64, freq, db),
                        _ => BiquadCoeffs::peaking(sr as f64, freq, db, 1.1),
                    };
                    if !c.bypass {
                        // Jury stability criterion guarantees both poles satisfy |z| < 1.
                        assert!(c.a2.abs() < 1.0, "unstable a2 at sr={sr} band={idx} db={db}");
                        assert!(1.0 + c.a1 + c.a2 > 0.0, "unstable z=+1 at sr={sr} band={idx} db={db}");
                        assert!(1.0 - c.a1 + c.a2 > 0.0, "unstable z=-1 at sr={sr} band={idx} db={db}");
                    }
                }
            }
        }
        // AD-02 exact counterexample: 384 kHz, 60 Hz, -6 dB had -7.064 dB DC error in f32!
        let c384 = BiquadCoeffs::low_shelf(384_000.0, 60.0, -6.0);
        let dc_gain = (c384.b0 + c384.b1 + c384.b2) / (1.0 + c384.a1 + c384.a2);
        let dc_db = 20.0 * dc_gain.log10();
        assert!((dc_db - (-6.0)).abs() < 1e-4, "expected -6.0 dB DC gain at 384kHz, got {dc_db}");

        // AD-02 exact counterexample: 768 kHz, 60 Hz, +0.35 dB exploded to 1e6 in f32!
        let mut eq768 = GraphicEq::new(768_000, 1);
        eq768.set_gains([0.35, 0.0, 0.0, 0.0, 0.0]);
        let mut imp = [1.0f32];
        eq768.process_frame(&mut imp);
        let mut max_abs = imp[0].abs();
        for _ in 0..10_000 {
            let mut z = [0.0f32];
            eq768.process_frame(&mut z);
            assert!(z[0].is_finite());
            max_abs = max_abs.max(z[0].abs());
        }
        assert!(max_abs < 2.0, "768kHz impulse must remain bounded, got {max_abs}");
    }

    #[test]
    fn ad03_bypass_clears_band_state_and_extreme_input_never_stores_nonfinite() {
        // 1. Disabling Band 0 while Band 1 stays active must zero Band 0's delay state.
        let mut eq = GraphicEq::new(48_000, 1);
        eq.set_gains([12.0, 6.0, 0.0, 0.0, 0.0]);
        for _ in 0..32 {
            let mut f = [0.5f32];
            eq.process_frame(&mut f);
        }
        eq.set_gains([0.0, 6.0, 0.0, 0.0, 0.0]);
        assert!(eq.is_active());
        assert_eq!(eq.state[0][0], [0.0, 0.0]);
        // Re-enable Band 0 (with Band 1 flat) and feed silence -> exact 0.0 (no stale transient!).
        eq.set_gains([12.0, 0.0, 0.0, 0.0, 0.0]);
        let mut silence = [0.0f32];
        eq.process_frame(&mut silence);
        assert_eq!(silence[0], 0.0, "re-enabled band must not emit stale transient");

        // 2. Extreme f32 input near f32::MAX must never store NaN/Inf in state or emit non-finite.
        let mut eq2 = GraphicEq::new(48_000, 1);
        eq2.set_gains([12.0, 0.0, 0.0, 0.0, 0.0]);
        let mut huge = [2.5e38_f32];
        eq2.process_frame(&mut huge);
        assert!(huge[0].is_finite());
        assert!(eq2.state[0][0][0].is_finite() && eq2.state[0][0][1].is_finite());
    }
}
