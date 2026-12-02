use std::f32::consts::PI;

pub const EQ_BAND_COUNT: usize = 5;
const EQ_FREQUENCIES: [f32; EQ_BAND_COUNT] = [60.0, 230.0, 910.0, 3600.0, 14000.0];
const EQ_MIN_DB: f32 = -12.0;
const EQ_MAX_DB: f32 = 12.0;

const FLAT_EPSILON_DB: f32 = 0.05;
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
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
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

    /// RBJ Audio EQ Cookbook low-shelf filter (S = 1.0).
    fn low_shelf(sample_rate: f32, freq: f32, gain_db: f32) -> Self {
        if gain_db.abs() < FLAT_EPSILON_DB || freq <= 0.0 || freq >= sample_rate * 0.45 {
            return Self::IDENTITY;
        }
        let a = 10.0_f32.powf(gain_db / 40.0);
        let w0 = 2.0 * PI * freq / sample_rate;
        let cos_w0 = w0.cos();
        let sin_w0 = w0.sin();
        let alpha = sin_w0 / 2.0 * 2.0_f32.sqrt();
        let two_sqrt_a_alpha = 2.0 * a.sqrt() * alpha;

        let b0 = a * ((a + 1.0) - (a - 1.0) * cos_w0 + two_sqrt_a_alpha);
        let b1 = 2.0 * a * ((a - 1.0) - (a + 1.0) * cos_w0);
        let b2 = a * ((a + 1.0) - (a - 1.0) * cos_w0 - two_sqrt_a_alpha);
        let a0 = (a + 1.0) + (a - 1.0) * cos_w0 + two_sqrt_a_alpha;
        let a1 = -2.0 * ((a - 1.0) + (a + 1.0) * cos_w0);
        let a2 = (a + 1.0) + (a - 1.0) * cos_w0 - two_sqrt_a_alpha;

        Self::normalize(b0, b1, b2, a0, a1, a2)
    }

    /// RBJ Audio EQ Cookbook peaking EQ filter (Q = 1.1).
    fn peaking(sample_rate: f32, freq: f32, gain_db: f32, q: f32) -> Self {
        if gain_db.abs() < FLAT_EPSILON_DB || freq <= 0.0 || freq >= sample_rate * 0.45 {
            return Self::IDENTITY;
        }
        let a = 10.0_f32.powf(gain_db / 40.0);
        let w0 = 2.0 * PI * freq / sample_rate;
        let cos_w0 = w0.cos();
        let sin_w0 = w0.sin();
        let alpha = sin_w0 / (2.0 * q);

        let b0 = 1.0 + alpha * a;
        let b1 = -2.0 * cos_w0;
        let b2 = 1.0 - alpha * a;
        let a0 = 1.0 + alpha / a;
        let a1 = -2.0 * cos_w0;
        let a2 = 1.0 - alpha / a;

        Self::normalize(b0, b1, b2, a0, a1, a2)
    }

    /// RBJ Audio EQ Cookbook high-shelf filter (S = 1.0).
    fn high_shelf(sample_rate: f32, freq: f32, gain_db: f32) -> Self {
        if gain_db.abs() < FLAT_EPSILON_DB || freq <= 0.0 || freq >= sample_rate * 0.45 {
            return Self::IDENTITY;
        }
        let a = 10.0_f32.powf(gain_db / 40.0);
        let w0 = 2.0 * PI * freq / sample_rate;
        let cos_w0 = w0.cos();
        let sin_w0 = w0.sin();
        let alpha = sin_w0 / 2.0 * 2.0_f32.sqrt();
        let two_sqrt_a_alpha = 2.0 * a.sqrt() * alpha;

        let b0 = a * ((a + 1.0) + (a - 1.0) * cos_w0 + two_sqrt_a_alpha);
        let b1 = -2.0 * a * ((a - 1.0) + (a + 1.0) * cos_w0);
        let b2 = a * ((a + 1.0) + (a - 1.0) * cos_w0 - two_sqrt_a_alpha);
        let a0 = (a + 1.0) - (a - 1.0) * cos_w0 + two_sqrt_a_alpha;
        let a1 = 2.0 * ((a - 1.0) - (a + 1.0) * cos_w0);
        let a2 = (a + 1.0) - (a - 1.0) * cos_w0 - two_sqrt_a_alpha;

        Self::normalize(b0, b1, b2, a0, a1, a2)
    }

    fn normalize(b0: f32, b1: f32, b2: f32, a0: f32, a1: f32, a2: f32) -> Self {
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
        if c.b0.is_finite()
            && c.b1.is_finite()
            && c.b2.is_finite()
            && c.a1.is_finite()
            && c.a2.is_finite()
        {
            c
        } else {
            Self::IDENTITY
        }
    }
}

/// Real-time safe 5-band graphic equalizer (zero allocations in `process_frame` / `process_interleaved`).
pub(crate) struct GraphicEq {
    sample_rate: f32,
    channels: usize,
    active: bool,
    coeffs: [BiquadCoeffs; EQ_BAND_COUNT],
    active_bands: [usize; EQ_BAND_COUNT],
    active_coeffs: [BiquadCoeffs; EQ_BAND_COUNT],
    active_len: usize,
    // Per-channel Direct Form II Transposed delay elements `[z1, z2]` per band.
    state: Vec<[[f32; 2]; EQ_BAND_COUNT]>,
}

impl GraphicEq {
    pub fn new(sample_rate: u32, channels: usize) -> Self {
        let channels = channels.max(1);
        Self {
            sample_rate: sample_rate.max(1) as f32,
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
        let clamped = gains_db.map(clamp_eq_band_db);
        let sr = self.sample_rate;
        self.coeffs[0] = BiquadCoeffs::low_shelf(sr, EQ_FREQUENCIES[0], clamped[0]);
        self.coeffs[1] = BiquadCoeffs::peaking(sr, EQ_FREQUENCIES[1], clamped[1], 1.1);
        self.coeffs[2] = BiquadCoeffs::peaking(sr, EQ_FREQUENCIES[2], clamped[2], 1.1);
        self.coeffs[3] = BiquadCoeffs::peaking(sr, EQ_FREQUENCIES[3], clamped[3], 1.1);
        self.coeffs[4] = BiquadCoeffs::high_shelf(sr, EQ_FREQUENCIES[4], clamped[4]);
        let mut active_len = 0;
        for (idx, c) in self.coeffs.iter().enumerate() {
            if !c.bypass {
                self.active_bands[active_len] = idx;
                self.active_coeffs[active_len] = *c;
                active_len += 1;
            }
        }
        self.active_len = active_len;
        self.active = active_len > 0;
        if !self.active {
            self.reset_state();
        }
    }

    #[inline]
    pub fn is_active(&self) -> bool {
        self.active
    }

    #[inline]
    pub fn reset_state(&mut self) {
        for ch in &mut self.state {
            *ch = [[0.0; 2]; EQ_BAND_COUNT];
        }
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
            let mut x = *sample;
            let ch_state = &mut self.state[c];
            for i in 0..active_len {
                let band = self.active_bands[i];
                let coeff = self.active_coeffs[i];
                let s = &mut ch_state[band];
                let y = coeff.b0 * x + s[0];
                let mut z1 = coeff.b1 * x - coeff.a1 * y + s[1];
                let mut z2 = coeff.b2 * x - coeff.a2 * y;
                // Flush subnormals to zero to avoid CPU spikes on quiet tails.
                if z1.abs() < 1e-24 {
                    z1 = 0.0;
                }
                if z2.abs() < 1e-24 {
                    z2 = 0.0;
                }
                if !y.is_finite() {
                    s[0] = 0.0;
                    s[1] = 0.0;
                    x = 0.0;
                } else {
                    s[0] = z1;
                    s[1] = z2;
                    x = y;
                }
            }
            *sample = x;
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
                let mut st_l = [[0.0f32; 2]; EQ_BAND_COUNT];
                let mut st_r = [[0.0f32; 2]; EQ_BAND_COUNT];
                for i in 0..len {
                    let b = self.active_bands[i];
                    st_l[i] = self.state[0][b];
                    st_r[i] = self.state[1][b];
                }

                for frame in samples.chunks_exact_mut(2) {
                    let mut xl = frame[0];
                    let mut xr = frame[1];
                    for (i, c) in ac.iter().enumerate() {
                        let yl = c.b0 * xl + st_l[i][0];
                        let yr = c.b0 * xr + st_r[i][0];
                        let z1l = c.b1 * xl - c.a1 * yl + st_l[i][1];
                        let z2l = c.b2 * xl - c.a2 * yl;
                        let z1r = c.b1 * xr - c.a1 * yr + st_r[i][1];
                        let z2r = c.b2 * xr - c.a2 * yr;
                        if yl.is_finite() & yr.is_finite() {
                            st_l[i] = [
                                if z1l.abs() < 1e-24 { 0.0 } else { z1l },
                                if z2l.abs() < 1e-24 { 0.0 } else { z2l },
                            ];
                            st_r[i] = [
                                if z1r.abs() < 1e-24 { 0.0 } else { z1r },
                                if z2r.abs() < 1e-24 { 0.0 } else { z2r },
                            ];
                            xl = yl;
                            xr = yr;
                        } else {
                            if !yl.is_finite() {
                                st_l[i] = [0.0, 0.0];
                                xl = 0.0;
                            } else {
                                st_l[i] = [
                                    if z1l.abs() < 1e-24 { 0.0 } else { z1l },
                                    if z2l.abs() < 1e-24 { 0.0 } else { z2l },
                                ];
                                xl = yl;
                            }
                            if !yr.is_finite() {
                                st_r[i] = [0.0, 0.0];
                                xr = 0.0;
                            } else {
                                st_r[i] = [
                                    if z1r.abs() < 1e-24 { 0.0 } else { z1r },
                                    if z2r.abs() < 1e-24 { 0.0 } else { z2r },
                                ];
                                xr = yr;
                            }
                        }
                    }
                    frame[0] = xl;
                    frame[1] = xr;
                }

                for i in 0..len {
                    let b = self.active_bands[i];
                    self.state[0][b] = st_l[i];
                    self.state[1][b] = st_r[i];
                }
            }
            1 => {
                let mut st = [[0.0f32; 2]; EQ_BAND_COUNT];
                for (slot, &b) in st.iter_mut().zip(&self.active_bands[..len]) {
                    *slot = self.state[0][b];
                }

                for sample in samples.iter_mut() {
                    let mut x = *sample;
                    for (i, c) in ac.iter().enumerate() {
                        let y = c.b0 * x + st[i][0];
                        let z1 = c.b1 * x - c.a1 * y + st[i][1];
                        let z2 = c.b2 * x - c.a2 * y;
                        if !y.is_finite() {
                            st[i] = [0.0, 0.0];
                            x = 0.0;
                        } else {
                            st[i] = [
                                if z1.abs() < 1e-24 { 0.0 } else { z1 },
                                if z2.abs() < 1e-24 { 0.0 } else { z2 },
                            ];
                            x = y;
                        }
                    }
                    *sample = x;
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
mod tests {
    use super::*;

    fn measure_sine_rms(eq: &mut GraphicEq, freq: f32, sample_rate: u32) -> f32 {
        eq.reset_state();
        let total = 4096usize;
        let skip = 1024usize;
        let mut sum_sq = 0.0_f64;
        for i in 0..total {
            let t = i as f32 / sample_rate as f32;
            let mut frame = [(2.0 * PI * freq * t).sin() * 0.25; 2];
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
                            (2.0 * PI * (120.0 + c as f32 * 310.0) * t).sin() * 0.4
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
}
