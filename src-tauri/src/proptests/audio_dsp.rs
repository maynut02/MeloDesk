//! Property-based tests for Audio DSP, Ring Buffer, Resampler, EQ, Opus, HTTP Range, Resolver & Cipher.
//!
//! Coverage:
//! - Historical bugs: B09, B10, B29 (engine volume memory), B31, B32, B33, B34, B35, B36, B37, B38, B39, B40
//! - Formal invariants: AD-01..AD-17 (AD-01, AD-02, AD-03, AD-04, AD-05, AD-06, AD-07, AD-08,
//!   AD-09, AD-10, AD-11, AD-12, AD-13, AD-14, AD-15, AD-16, AD-17)
//! - Wave 2A perf parity: A1 (`.qbc` bytecode auth), B2 (`EqualPowerStepper`), B3 (`LinearResampler`)

use super::harness::{forall, forall_shrink, no_shrink, prop_check, prop_eq};
use crate::audio::eq::{clamp_eq_band_db, loudness_gain, GraphicEq, EQ_BAND_COUNT};
use crate::audio::prop_bridge as audio_pb;
use crate::audio::smtc;
use crate::models::AudioQuality;
use sha2::{Digest as _, Sha256};
use std::f64::consts::PI;
use std::io::SeekFrom;
use std::time::Duration;

// ============================================================================
// AD-02, AD-03, AD-04, B37: `GraphicEq` f64 Biquad Jury Stability, Gain Accuracy,
// Bypass State Clearing, NaN/Inf Recovery, Interleaved/Frame Parity & Loudness Gain
// ============================================================================

/// AD-02 & B37: All 5 RBJ `f64` biquad bands satisfy Jury stability (`|a2| < 1`, `1 + a1 + a2 > 0`,
/// `1 - a1 + a2 > 0`, all poles `|z| < 1`), accurate DC/Nyquist response through 768 kHz, flat
/// `[0; 5]` bit-exact identity, and bit-exact `process_interleaved` vs `process_frame` parity.
#[test]
fn prop_ad02_b37_graphic_eq_jury_stability_accuracy_and_frame_parity() {
    forall(
        "ad02_b37_eq_stability_and_parity",
        500,
        |rng| {
            let sr = rng.dsp_sample_rate();
            let gains = rng.eq_gains();
            let channels = *rng.choose(&[1usize, 2, 4, 6]);
            let frames = rng.range_usize(1, 32);
            let mut pcm = Vec::with_capacity(frames * channels);
            for _ in 0..(frames * channels) {
                pcm.push(rng.range_f32(-1.0, 1.0));
            }
            (sr, gains, channels, pcm)
        },
        no_shrink,
        |(sr, gains, channels, pcm)| {
            // 1. Jury stability on every band up to 768 kHz (AD-02)
            let coeffs = audio_pb::eq::compute_all_band_coeffs(*sr, *gains);
            for (idx, &(b0, b1, b2, a1, a2, bypass)) in coeffs.iter().enumerate() {
                prop_check!(
                    b0.is_finite() && b1.is_finite() && b2.is_finite() && a1.is_finite() && a2.is_finite(),
                    "band {idx} non-finite coeff at sr={sr}, gains={gains:?}"
                );
                if !bypass {
                    prop_check!(a2.abs() < 1.0, "band {idx} |a2|>=1 at sr={sr}: a2={a2}");
                    prop_check!(1.0 + a1 + a2 > 0.0, "band {idx} 1+a1+a2<=0 at sr={sr}");
                    prop_check!(1.0 - a1 + a2 > 0.0, "band {idx} 1-a1+a2<=0 at sr={sr}");
                    // Low-shelf band 0 DC gain (H(1) = (b0+b1+b2)/(1+a1+a2)) must match 10^(db/20) accurately even at 384/768 kHz!
                    if idx == 0 {
                        let dc_gain = (b0 + b1 + b2) / (1.0 + a1 + a2);
                        let expected_dc = 10.0_f64.powf(f64::from(clamp_eq_band_db(gains[0])) / 20.0);
                        let err_db = (20.0 * (dc_gain.abs() / expected_dc).log10()).abs();
                        prop_check!(
                            err_db < 0.02,
                            "AD-02: DC gain error {err_db:.4} dB at sr={sr}, db={}",
                            gains[0]
                        );
                    }
                    // Peaking bands 1..=3 DC gain must be unity (0 dB)!
                    if (1..=3).contains(&idx) {
                        let dc_gain = (b0 + b1 + b2) / (1.0 + a1 + a2);
                        prop_check!(
                            (dc_gain - 1.0).abs() < 1e-4,
                            "AD-02: peaking band {idx} DC drift {dc_gain} at sr={sr}"
                        );
                    }
                }
            }

            // 2. Flat [0; 5] EQ is BIT-EXACT identity
            let mut flat = GraphicEq::new(*sr, *channels);
            flat.set_gains([0.0; EQ_BAND_COUNT]);
            let mut flat_buf = pcm.clone();
            flat.process_interleaved(&mut flat_buf);
            prop_eq!(flat_buf, *pcm, "B37: flat EQ modified samples");

            // 3. process_interleaved == process_frame bit-exact across 1, 2, 4, 6 channels
            let mut eq_batch = GraphicEq::new(*sr, *channels);
            let mut eq_frame = GraphicEq::new(*sr, *channels);
            eq_batch.set_gains(*gains);
            eq_frame.set_gains(*gains);
            let mut batch_buf = pcm.clone();
            let mut frame_buf = pcm.clone();
            eq_batch.process_interleaved(&mut batch_buf);
            for frame in frame_buf.chunks_exact_mut(*channels) {
                eq_frame.process_frame(frame);
            }
            for (i, (&a, &b)) in batch_buf.iter().zip(frame_buf.iter()).enumerate() {
                prop_check!(a.is_finite() && b.is_finite(), "non-finite EQ output at {i}");
                prop_eq!(a.to_bits(), b.to_bits(), "B37: interleaved vs frame mismatch at {i}");
            }

            // Also verify impulse response never explodes at extreme sample rates (768 kHz)
            let mut imp_eq = GraphicEq::new(*sr, 1);
            imp_eq.set_gains(*gains);
            let mut imp = vec![0.0f32; 256];
            imp[0] = 1.0;
            imp_eq.process_interleaved(&mut imp);
            for &s in &imp {
                prop_check!(s.is_finite() && s.abs() < 1e3, "AD-02: impulse exploded at sr={sr}: {s}");
            }
            Ok(())
        },
    );
}

/// AD-03: `GraphicEq::set_gains` zeroes delay state of newly bypassed bands (even while other bands
/// remain active), and adversarial `NaN`/`Inf`/`2.5e38` inputs NEVER store non-finite filter state.
#[test]
fn prop_ad03_graphic_eq_bypass_clears_state_and_nan_inf_recovery() {
    forall(
        "ad03_eq_bypass_and_recovery",
        400,
        |rng| {
            let sr = rng.dsp_sample_rate();
            const FREQS: [f64; EQ_BAND_COUNT] = [60.0, 230.0, 910.0, 3600.0, 14000.0];
            let active_count = FREQS.iter().filter(|&&f| f < (sr as f64) * 0.45).count().max(2);
            let band_to_toggle = rng.range_usize(0, active_count);
            let other_band = (band_to_toggle + 1) % active_count;
            let active_gain = if rng.gen_bool() { 12.0 } else { -12.0 };
            let other_gain = if rng.gen_bool() { 6.0 } else { -6.0 };
            let adv_samples: Vec<f32> = (0..16).map(|_| rng.adversarial_f32()).collect();
            (sr, band_to_toggle, other_band, active_gain, other_gain, adv_samples)
        },
        no_shrink,
        |(sr, band_to_toggle, other_band, active_gain, other_gain, adv_samples)| {
            let mut eq = GraphicEq::new(*sr, 2);
            let mut g = [0.0f32; EQ_BAND_COUNT];
            g[*band_to_toggle] = *active_gain;
            g[*other_band] = *other_gain;
            eq.set_gains(g);
            prop_check!(eq.is_active(), "AD-03: expected active EQ at sr={sr}");
            let mut excite = vec![0.8f32; 64];
            eq.process_interleaved(&mut excite);

            // Bypass `band_to_toggle` while keeping `other_band` active -> `band_to_toggle`'s state MUST be zeroed!
            g[*band_to_toggle] = 0.0;
            eq.set_gains(g);
            prop_check!(eq.is_active(), "AD-03: other_band should keep EQ active at sr={sr}");
            prop_check!(
                audio_pb::eq::eq_band_state_is_zero(&eq, *band_to_toggle),
                "AD-03: bypassed band {band_to_toggle} retained stale delay state"
            );

            // Feed adversarial NaN / Inf / 3.4e38 inputs while active -> output & state MUST remain 100% finite
            g[*band_to_toggle] = *active_gain;
            eq.set_gains(g);
            let mut adv = adv_samples.clone();
            if adv.len() % 2 != 0 {
                adv.push(0.0);
            }
            eq.process_interleaved(&mut adv);
            for &s in &adv {
                prop_check!(s.is_finite(), "AD-03: non-finite output sample {s}");
            }
            prop_check!(
                audio_pb::eq::eq_state_all_finite(&eq),
                "AD-03: non-finite delay state persisted after adversarial input"
            );
            // Subsequent silence must remain finite
            let mut silence = vec![0.0f32; 32];
            eq.process_interleaved(&mut silence);
            prop_check!(silence.iter().all(|s| s.is_finite()));
            Ok(())
        },
    );
}

/// AD-04 & B37: `loudness_gain` is always finite in `[10^(-18/20), 1.0]`, never boosts quiet tracks,
/// and attenuates positive loudness monotonically.
#[test]
fn prop_ad04_b37_loudness_gain_bounds_and_monotonicity() {
    forall(
        "ad04_b37_loudness_gain",
        600,
        |rng| (rng.adversarial_f32(), rng.adversarial_f32(), rng.gen_bool()),
        no_shrink,
        |&(db1, db2, enabled)| {
            let min_gain = 10.0_f32.powf(-18.0 / 20.0) - 1e-6;
            let g1 = loudness_gain(Some(db1), enabled);
            let g_none = loudness_gain(None, enabled);
            prop_eq!(g_none, 1.0);
            prop_check!(g1.is_finite() && g1 >= min_gain && g1 <= 1.0, "AD-04 out of range: {g1}");
            if !enabled || !db1.is_finite() || db1 <= 0.0 {
                prop_eq!(g1, 1.0);
            }
            if enabled && db1.is_finite() && db2.is_finite() && db1 <= db2 {
                let g2 = loudness_gain(Some(db2), true);
                prop_check!(g1 >= g2 - 1e-7, "loudness_gain not monotone decreasing: {db1}->{g1}, {db2}->{g2}");
            }
            Ok(())
        },
    );
}

// ============================================================================
// AD-05, B2, B35: `EqualPowerStepper`, `effective_crossfade_ms`, `soft_clamp_sample`, `step_toward`
// ============================================================================

/// AD-05, B2, B35: `EqualPowerStepper` conserves energy (`ga^2 + gb^2 == 1`) with zero drift vs
/// `sin`/`cos` across renormalization boundaries; `effective_crossfade_ms` enforces headroom & caps;
/// `soft_clamp_sample` maps all `f32` monotonically into `[-1, 1]`; `step_toward` converges.
#[test]
fn prop_ad05_b2_b35_crossfade_stepper_energy_headroom_and_limiter() {
    forall(
        "ad05_b2_b35_crossfade",
        400,
        |rng| {
            let total_frames = rng.range_u64(1, 20_000);
            let req_sec = rng.range_u8(0, 30);
            let dur_a = rng.range_u64(0, 600_000);
            let dur_b = if rng.gen_bool() {
                Some(rng.range_u64(0, 600_000))
            } else {
                None
            };
            let s1 = rng.adversarial_f32();
            let s2 = rng.adversarial_f32();
            (total_frames, req_sec, dur_a, dur_b, s1, s2)
        },
        no_shrink,
        |&(total_frames, req_sec, dur_a, dur_b, s1, s2)| {
            // 1. EqualPowerStepper energy conservation & zero drift vs exact sin/cos (B2, AD-05)
            let probes = [
                0,
                1.min(total_frames),
                total_frames / 4,
                total_frames / 2,
                4096.min(total_frames),
                (total_frames * 3) / 4,
                total_frames,
            ];
            let results = audio_pb::engine::run_equal_power_stepper(total_frames, &probes);
            for (pos, (ga, gb)) in results {
                prop_check!(ga.is_finite() && gb.is_finite());
                let power = f64::from(ga) * f64::from(ga) + f64::from(gb) * f64::from(gb);
                prop_check!((power - 1.0).abs() < 1e-5, "B2 energy drift: pos={pos}/{total_frames}, p={power}");
                let t = (pos as f64 / total_frames as f64).clamp(0.0, 1.0);
                let (ea, eb) = audio_pb::engine::equal_power_gains(t as f32);
                prop_check!(
                    (ga - ea).abs() < 1e-4 && (gb - eb).abs() < 1e-4,
                    "B2 stepper drifted from sin/cos at pos={pos}/{total_frames}: ({ga},{gb}) vs ({ea},{eb})"
                );
                if pos == 0 {
                    prop_eq!((ga, gb), (1.0, 0.0));
                }
                if pos == total_frames {
                    prop_eq!((ga, gb), (0.0, 1.0));
                }
            }

            // 2. effective_crossfade_ms bounds (B35, AD-05)
            let eff = audio_pb::engine::effective_crossfade_ms(req_sec, dur_a, dur_b);
            prop_check!(eff <= 12_000, "crossfade exceeded 12s: {eff}");
            prop_check!(eff == 0 || eff >= 1_000, "sub-1s crossfade emitted: {eff}");
            if req_sec == 0 || dur_a == 0 {
                prop_eq!(eff, 0);
            }
            if eff > 0 {
                prop_check!(eff <= dur_a.saturating_sub(4_000) / 2);
                if let Some(db) = dur_b {
                    if db > 0 {
                        prop_check!(eff <= db.saturating_sub(4_000) / 2);
                    }
                }
            }

            // 3. soft_clamp_sample & sanitize_sample bounds + monotonicity (AD-05, B34, B35)
            let c1 = audio_pb::engine::soft_clamp_sample(s1);
            let san = audio_pb::engine::sanitize_sample(s1);
            prop_check!(c1.is_finite() && (-1.0..=1.0).contains(&c1));
            prop_check!(san.is_finite() && (-1.0..=1.0).contains(&san));
            if s1.is_finite() && s1.abs() <= 0.9 {
                prop_eq!(c1, s1, "soft_clamp_sample must be bit-exact linear below 0.9 knee");
            }
            if s1.is_finite() && s2.is_finite() && s1 <= s2 {
                let c2 = audio_pb::engine::soft_clamp_sample(s2);
                prop_check!(c1 <= c2 + 1e-6, "soft_clamp_sample not monotone");
            }

            // 4. step_toward converges to target
            let mut cur = 0.0f32;
            let target = 1.0f32;
            for _ in 0..5000 {
                cur = audio_pb::engine::step_toward(cur, target, 0.001);
            }
            prop_eq!(cur, target);
            Ok(())
        },
    );
}

// ============================================================================
// AD-01, AD-06, B3, B32, B33, B34: Ring Buffer Alignment, `read_slice_pair`,
// `LinearResampler`, `map_planar_f32_channels`, and Audio Callback L/R + Generation Barrier
// ============================================================================

/// AD-01, AD-06, B3, B32, B33: Ring alignment, `push_frames` whole-frame commits, `read_slice_pair`
/// wraparound parity, `is_valid_decoded_spec`, planar-vs-interleaved channel mapping parity, and
/// `LinearResampler` streaming chunk-split bounds & monotonicity.
#[test]
fn prop_ad01_ad06_b3_b32_b33_ring_resampler_and_channel_mapping() {
    forall(
        "ad01_ad06_b3_ring_resampler",
        400,
        |rng| {
            let in_rate = *rng.choose(&[8_000u32, 22_050, 32_000, 44_100, 48_000, 96_000, 192_000]);
            let out_rate = *rng.choose(&[44_100u32, 48_000, 96_000]);
            let ch = *rng.choose(&[1usize, 2, 4, 6]);
            let frames = rng.range_usize(1, 64);
            let split = rng.range_usize(1, frames + 1);
            let first_len = rng.range_usize(0, 24);
            let second_len = rng.range_usize(0, 24);
            let total_pair = first_len + second_len;
            let offset = if total_pair == 0 { 0 } else { rng.range_usize(0, total_pair) };
            let read_n = rng.range_usize(0, (total_pair - offset) + 1);
            let bad_ch = *rng.choose(&[0usize, 1, 2, 8]);
            let bad_rate = *rng.choose(&[0u32, 1, 7_999, 8_000, 48_000, 384_000, 384_001, 1_000_000]);
            (in_rate, out_rate, ch, frames, split, first_len, second_len, offset, read_n, bad_ch, bad_rate)
        },
        no_shrink,
        |&(in_rate, out_rate, ch, frames, split, first_len, second_len, offset, read_n, bad_ch, bad_rate)| {
            // 1. AD-01 / B33: aligned_ring_capacity & push_frames preserve slots % ch == 0
            let cap = audio_pb::engine::aligned_ring_capacity(out_rate, ch);
            prop_eq!(cap % ch, 0);
            let unaligned_samples: Vec<f32> = (0..(frames * ch + (ch - 1).min(1)))
                .map(|i| i as f32)
                .collect();
            let (pushed, drained) =
                audio_pb::engine::push_frames_aligned((frames * ch).max(ch), &unaligned_samples, ch);
            prop_eq!(pushed % ch, 0, "push_frames committed partial frame!");
            prop_eq!(drained.len(), pushed);

            // 2. AD-01: read_slice_pair matches concatenated oracle for all wraparound splits
            let first: Vec<f32> = (0..first_len).map(|i| i as f32 + 1.0).collect();
            let second: Vec<f32> = (0..second_len).map(|i| (first_len + i) as f32 + 1.0).collect();
            let mut concat = first.clone();
            concat.extend_from_slice(&second);
            let mut dst = vec![0.0f32; read_n];
            audio_pb::engine::read_slice_pair(&first, &second, offset, &mut dst);
            prop_eq!(dst.as_slice(), &concat[offset..offset + read_n]);

            // 3. B32: is_valid_decoded_spec rejects 0 channels and rates outside [8k, 384k]
            let expected_valid = bad_ch > 0 && (8_000..=384_000).contains(&bad_rate);
            prop_eq!(audio_pb::engine::is_valid_decoded_spec(bad_ch, bad_rate), expected_valid);

            // 4. B32: map_planar_f32_channels == map_channels bit-exact
            let in_interleaved: Vec<f32> = (0..(frames * ch))
                .map(|i| ((i as f32) * 0.01).sin())
                .collect();
            let (out_int, out_pln) =
                audio_pb::engine::map_channels_parity(ch, 2, frames, &in_interleaved);
            prop_eq!(out_int, out_pln, "B32: planar vs interleaved channel map diverged");

            // 5. AD-06 & B3: LinearResampler bounds, channel alignment, monotonicity on ramp input
            let ramp: Vec<f32> = (0..frames)
                .flat_map(|f| std::iter::repeat_n((f as f32) / (frames.max(1) as f32), ch))
                .collect();
            let one_shot =
                audio_pb::engine::resample_chunks(in_rate, out_rate, ch, std::slice::from_ref(&ramp));
            let split_idx = (split * ch).min(ramp.len());
            let streamed = audio_pb::engine::resample_chunks(
                in_rate,
                out_rate,
                ch,
                &[ramp[..split_idx].to_vec(), ramp[split_idx..].to_vec()],
            );
            prop_eq!(one_shot.len() % ch, 0);
            prop_eq!(streamed.len() % ch, 0);
            prop_check!(streamed.len() / ch <= 1_048_576);
            // Monotone non-decreasing ramp input MUST produce monotone non-decreasing output in [0, 1]
            for f in 0..(streamed.len() / ch) {
                let v = streamed[f * ch];
                prop_check!(v.is_finite() && (-1e-5..=1.0 + 1e-5).contains(&v), "B3 OOB sample: {v}");
                if f > 0 {
                    let prev = streamed[(f - 1) * ch];
                    prop_check!(v + 1e-5 >= prev, "B3 non-monotone ramp output: {prev} -> {v}");
                }
            }
            Ok(())
        },
    );
}

/// B33, B34, AD-09: Audio callback preserves L (`> 0`) / R (`< 0`) channel polarity across
/// underruns and flushes (0 L/R swaps), outputs finite `[-1, 1]` samples on adversarial `NaN`/`Inf`,
/// enforces generation flush barrier, and clears `ctx.xfade_active` in `MODE_SILENT`.
#[test]
fn prop_b33_b34_ad09_callback_lr_polarity_sanitization_and_silent_flush() {
    forall(
        "b33_b34_callback_lr_and_sanitize",
        100,
        |rng| {
            let n_blocks = rng.range_usize(2, 6);
            let mut blocks = Vec::with_capacity(n_blocks);
            let adversarial_mode = rng.gen_bool();
            for _ in 0..n_blocks {
                let frames = rng.range_usize(10, 160);
                let mut blk = Vec::with_capacity(frames * 2);
                for _ in 0..frames {
                    if adversarial_mode {
                        blk.push(rng.adversarial_f32());
                        blk.push(rng.adversarial_f32());
                    } else {
                        let mag = rng.range_f32(0.1, 0.8);
                        blk.push(mag);  // Left strictly positive
                        blk.push(-mag); // Right strictly negative
                    }
                }
                blocks.push(blk);
            }
            let flush_at = if rng.gen_bool() {
                Some(rng.range_usize(0, n_blocks))
            } else {
                None
            };
            (blocks, flush_at, adversarial_mode)
        },
        no_shrink,
        |(blocks, flush_at, adversarial_mode)| {
            let out = audio_pb::engine::run_callback_tagged_lr_and_adversarial(
                48_000,
                blocks,
                *flush_at,
            )?;
            prop_eq!(out.len() % 2, 0);
            for frame in out.as_chunks::<2>().0 {
                let (l, r) = (frame[0], frame[1]);
                prop_check!(
                    l.is_finite() && r.is_finite() && (-1.0..=1.0).contains(&l) && (-1.0..=1.0).contains(&r),
                    "B34: non-finite or out-of-range callback sample ({l}, {r})"
                );
                if !*adversarial_mode && (l.abs() > 1e-6 || r.abs() > 1e-6) {
                    prop_check!(l > 0.0 && r < 0.0, "B33: L/R channel swap detected ({l}, {r})");
                }
            }
            Ok(())
        },
    );

    // AD-09 explicit verification
    audio_pb::engine::test_ad09_silent_clears_xfade_and_respects_empty_rings()
        .expect("AD-09 flush_and_hold_silent invariant failed");
}

// ============================================================================
// AD-10, AD-11, B09, B10, B29, B36, AD-07, AD-08: Saturation, Position Freeze, Engine State Machine
// ============================================================================

/// AD-10 & AD-11: `calc_time_to_ms` and `smtc::ms_to_timespan_ticks` saturate cleanly without
/// debug panic or negative wrap across all `u64` / `f64` inputs.
#[test]
fn prop_ad10_ad11_time_to_ms_and_smtc_ticks_saturation() {
    forall(
        "ad10_ad11_time_saturation",
        600,
        |rng| (rng.edge_u64(), rng.adversarial_f64()),
        no_shrink,
        |&(secs, frac)| {
            let ms = audio_pb::engine::calc_time_to_ms(secs, frac);
            if secs <= u64::MAX / 1000 && frac.is_finite() && (0.0..1.0).contains(&frac) {
                let exp = secs * 1000 + (frac * 1000.0).round() as u64;
                prop_eq!(ms, exp);
            }
            let ticks = smtc::ms_to_timespan_ticks(secs);
            prop_check!(ticks >= 0, "AD-10: negative SMTC ticks {ticks} for ms={secs}");
            if secs <= (i64::MAX as u64) / 10_000 {
                prop_eq!(ticks, (secs as i64) * 10_000);
            } else {
                prop_eq!(ticks, i64::MAX);
            }
            Ok(())
        },
    );
}

/// B09, B10, B29, B36, AD-07, AD-08, AD-10: Output-switch playback position freeze & latency
/// compensation, AirPlay volume/mute memory, `Ended -> seek -> Paused`, `set_quality(same)` no-op,
/// and non-deadlocking `airplay_disconnect`.
#[test]
fn prop_b09_b10_b29_b36_ad07_ad08_ad10_engine_state_invariants() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();

    forall(
        "b10_b29_b36_ad10_engine_state",
        40,
        |rng| {
            let dur = rng.range_u64(10_000, 600_000);
            let base = rng.range_u64(0, dur);
            let rate = *rng.choose(&[44_100u32, 48_000, 96_000]);
            let latency_ms = rng.range_u32(0, 2_000);
            let played_frames = rng.range_u64(0, u64::from(rate) * 120);
            let seek_ms = rng.edge_u64();
            let pc_vol = rng.range_u8(0, 100);
            let ap_init = rng.range_u8(1, 100);
            let ap_raise = rng.range_u8(0, 100);
            (base, played_frames, rate, latency_ms, dur, seek_ms, pc_vol, ap_init, ap_raise)
        },
        no_shrink,
        |&(base, played_frames, rate, latency_ms, dur, seek_ms, pc_vol, ap_init, ap_raise)| {
            // B10: exact latency-adjusted position preservation on PC -> AirPlay switch
            let (got, expected) = audio_pb::engine::test_position_freeze_formula(
                base,
                played_frames,
                rate,
                latency_ms,
                dur,
                rt.handle(),
            )?;
            prop_eq!(got, expected, "B10: output-switch position freeze mismatch");

            // B36 + AD-10: seek clamp + Ended->seek->Paused + set_quality(same) no-op
            audio_pb::engine::test_seek_after_ended_quality_and_ad10(seek_ms, dur, rt.handle())?;

            // B29: AirPlay volume/mute memory across -144 dB polls and disconnect restore
            audio_pb::engine::test_b29_airplay_volume_memory(pc_vol, ap_init, ap_raise, rt.handle())?;
            Ok(())
        },
    );

    // B09, AD-07, AD-08: Concurrent non-deadlocking AirPlay disconnect + Loading failure recovery
    forall(
        "b09_ad07_ad08_disconnect_and_loading_recovery",
        10,
        |rng| (rng.range_u8(0, 100), rng.gen_bool()),
        no_shrink,
        |&(vol, muted)| {
            audio_pb::engine::test_b09_ad07_ad08_disconnect_and_loading_recovery(
                vol,
                muted,
                rt.handle(),
            )
        },
    );
}

// ============================================================================
// AD-12, AD-13, AD-14, AD-15, B39: `http_source` Range Math, 206 Span, Chunk 0, LRU, Poisoned Drop
// ============================================================================

/// AD-12, AD-13, AD-14, AD-15, B39: `format_range_header`, `chunk_byte_bounds`, `parse_content_range`,
/// `validate_206_range_span` (`bytes 0-N/*` truncation rejection), LRU eviction, negative/overflow seek,
/// short Chunk 0 rejection, and poisoned-mutex `InFlightGuard::drop` recovery.
#[test]
fn prop_ad12_ad13_ad14_ad15_b39_http_source_range_lru_and_poison_recovery() {
    // Must be multi_thread: `HttpRangeMediaSource` calls `Handle::block_on` internally,
    // which requires a runtime worker thread to drive Tokio's IO/timer reactor.
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();

    forall(
        "ad13_ad14_b39_http_range_math",
        500,
        |rng| {
            let chunk_idx = rng.edge_u64();
            let known_total = if rng.gen_bool() { Some(rng.edge_u64()) } else { None };
            let start = rng.edge_u64();
            let end = rng.edge_u64();
            let total = if rng.gen_bool() { Some(rng.edge_u64()) } else { None };
            let span_len = rng.range_u64(1, audio_pb::http_source::CHUNK_SIZE as u64);
            (chunk_idx, known_total, start, end, total, span_len)
        },
        no_shrink,
        |&(chunk_idx, known_total, start, end, total, span_len)| {
            // 1. AD-13: format_range_header never panics / overflows stack buffer
            let hdr = audio_pb::http_source::format_range_header(start, end);
            prop_eq!(hdr, format!("bytes={start}-{end}"));

            // 2. AD-13 / B39: chunk_byte_bounds overflow-free & start <= end < total
            let bounds = audio_pb::http_source::chunk_byte_bounds(chunk_idx, known_total);
            if let Some((s, e)) = bounds {
                prop_check!(s <= e, "chunk bounds inverted: {s} > {e}");
                prop_check!(e - s < audio_pb::http_source::CHUNK_SIZE as u64);
                if let Some(t) = known_total {
                    prop_check!(e < t, "chunk end {e} >= total {t}");
                }
            }

            // 3. B39: parse_content_range accepts IFF start <= end && (total.is_none() || end < total)
            let cr_str = match total {
                Some(t) => format!("bytes {start}-{end}/{t}"),
                None => format!("bytes {start}-{end}/*"),
            };
            let parsed = audio_pb::http_source::parse_content_range(&cr_str);
            let should_accept = start <= end && total.is_none_or(|t| end < t);
            prop_eq!(parsed.is_some(), should_accept, "parse_content_range mismatch on '{cr_str}'");

            // 4. AD-14: validate_206_range_span enforces declared span even for `bytes 0-N/*`!
            let req_start = 0u64;
            let req_end = audio_pb::http_source::CHUNK_SIZE as u64 - 1;
            let cr_end = span_len - 1;
            let valid_star = audio_pb::http_source::validate_206_range_span(
                req_start,
                Some(cr_end),
                None, // `bytes 0-cr_end/*`!
                req_start,
                req_end,
                None,
                audio_pb::http_source::CHUNK_SIZE,
            );
            let (cr_span, min_exp) = valid_star.ok_or("valid star 206 span rejected")?;
            prop_eq!(cr_span, span_len as usize);
            prop_eq!(min_exp, span_len as usize);

            // Mismatched start ALWAYS rejected (B39)
            prop_eq!(
                audio_pb::http_source::validate_206_range_span(
                    1,
                    Some(cr_end.max(1)),
                    None,
                    0,
                    req_end,
                    None,
                    audio_pb::http_source::CHUNK_SIZE,
                ),
                None
            );
            Ok(())
        },
    );

    // B39: LRU cache capacity & true-LRU eviction
    forall(
        "b39_lru_cache",
        200,
        |rng| {
            let cap = rng.range_usize(1, 16);
            let ops: Vec<(bool, u64)> = (0..rng.range_usize(5, 60))
                .map(|_| (rng.gen_bool(), rng.range_u64(0, 24)))
                .collect();
            (cap, ops)
        },
        no_shrink,
        |(cap, ops)| {
            let mut lru = audio_pb::http_source::TestLruCache::new(*cap);
            for &(is_insert, idx) in ops {
                if is_insert {
                    lru.insert(idx, vec![idx as u8]);
                } else {
                    let _ = lru.get(idx);
                }
                prop_check!(lru.len() <= *cap, "LRU exceeded capacity {}: {}", cap, lru.len());
            }
            Ok(())
        },
    );

    // AD-12 (short Chunk 0 rejected via instant local 403 fallback, full Chunk 0 accepted),
    // AD-15 (poisoned mutex drop recovery), B39 (Seek bounds)
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind loopback 403 server");
    let addr = listener.local_addr().unwrap();
    let stop_srv = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stop_flag = std::sync::Arc::clone(&stop_srv);
    let srv_thread = std::thread::spawn(move || {
        use std::io::{Read as _, Write as _};
        while let Ok((mut stream, _)) = listener.accept() {
            if stop_flag.load(std::sync::atomic::Ordering::Acquire) {
                break;
            }
            let mut buf = [0u8; 512];
            let _ = stream.read(&mut buf);
            let _ = stream.write_all(
                b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            );
            let _ = stream.flush();
        }
    });
    let forbidden_url = format!("http://{addr}/short");

    forall(
        "ad12_ad15_b39_chunk0_poison_seek",
        30,
        |rng| {
            let short_len = rng.range_usize(1, audio_pb::http_source::CHUNK_SIZE);
            let total = (audio_pb::http_source::CHUNK_SIZE as u64) + rng.range_u64(1, 500_000);
            let chunk_idx = rng.range_u64(0, 100);
            let neg_off = -rng.range_i64(1, 1000);
            (short_len, total, chunk_idx, neg_off)
        },
        no_shrink,
        |&(short_len, total, chunk_idx, neg_off)| {
            prop_check!(
                audio_pb::http_source::open_short_chunk0_rejected(
                    &forbidden_url,
                    short_len,
                    total,
                    rt.handle().clone()
                ),
                "AD-12: short Chunk 0 ({short_len} < CHUNK_SIZE for total={total}) was not rejected or full Chunk 0 failed!"
            );
            audio_pb::http_source::test_poisoned_inflight_guard_recovery(chunk_idx)?;
            let err_neg = audio_pb::http_source::test_seek_bounds(
                1024,
                SeekFrom::Current(neg_off),
                rt.handle().clone(),
            );
            prop_check!(err_neg.is_err(), "B39: negative seek must return Err");
            Ok(())
        },
    );
    stop_srv.store(true, std::sync::atomic::Ordering::Release);
    let _ = std::net::TcpStream::connect(addr);
    let _ = srv_thread.join();
}

// ============================================================================
// AD-17 & B38: OpusHead Parsing & Soft-Clipper
// ============================================================================

/// AD-17 & B38: RFC 7845 `OpusHead` parser validates magic/version/channels (`1..=8`) and extracts
/// exact `(channels, pre_skip, output_gain_q8)`; `sanitize_opus_sample` maps all `f32` monotonically
/// into `[-1.0, 1.0]`.
#[test]
fn prop_ad17_b38_opus_head_and_soft_clipper() {
    forall(
        "ad17_b38_opus",
        500,
        |rng| {
            let ch = rng.range_u8(0, 12);
            let ver = rng.range_u8(0, 32);
            let pre_skip = rng.range_u16(0, u16::MAX);
            let gain = rng.range_i32(i32::from(i16::MIN), i32::from(i16::MAX)) as i16;
            let raw_bytes = rng.bytes(24);
            let s1 = rng.adversarial_f32();
            let s2 = rng.adversarial_f32();
            (ch, ver, pre_skip, gain, raw_bytes, s1, s2)
        },
        no_shrink,
        |(ch, ver, pre_skip, gain, raw_bytes, s1, s2)| {
            // Random bytes never panic
            let _ = audio_pb::opus::parse_opus_head_summary(raw_bytes);

            let mut hdr = [0u8; 19];
            hdr[0..8].copy_from_slice(b"OpusHead");
            hdr[8] = *ver;
            hdr[9] = *ch;
            hdr[10..12].copy_from_slice(&pre_skip.to_le_bytes());
            hdr[16..18].copy_from_slice(&gain.to_le_bytes());
            let parsed = audio_pb::opus::parse_opus_head_summary(&hdr);
            let expect_ok = (*ver >> 4) == 0 && (1..=8).contains(ch);
            if expect_ok {
                prop_eq!(parsed, Some((usize::from(*ch), *pre_skip, *gain, 0)));
            } else {
                prop_eq!(parsed, None);
            }

            let o1 = audio_pb::opus::sanitize_opus_sample(*s1);
            prop_check!(o1.is_finite() && (-1.0..=1.0).contains(&o1), "AD-17 OOB sample: {o1}");
            if s1.is_finite() && s2.is_finite() && s1 <= s2 {
                let o2 = audio_pb::opus::sanitize_opus_sample(*s2);
                prop_check!(o1 <= o2 + 1e-6, "B38 soft clipper not monotone");
            }
            Ok(())
        },
    );
}

// ============================================================================
// B40 & AD-13: Resolver Format Ranking, Removed Codecs, Synthetic Cookies & Probe Ranges
// ============================================================================

/// B40 & AD-13: `is_symphonia_decodable_audio` rejects removed codecs (`mp3`/`flac`/`wav`/`alac`/`pcm`);
/// `rank_formats` deduplicates URLs and respects High/Normal/Low tier ordering; mobile profiles omit
/// web auth headers; synthetic SAPISID-only cookies aren't treated as signed-in; `secondary_probe_ranges`
/// stays in bounds without overflow across all `u64`.
#[test]
fn prop_b40_ad13_resolver_codecs_ranking_cookies_and_probe_ranges() {
    forall(
        "b40_ad13_resolver",
        400,
        |rng| {
            let total = rng.edge_u64();
            let sapisid = rng.token_str(8, 20);
            let other_val = rng.token_str(8, 20);
            let bad_codec = *rng.choose(&["mp3", "flac", "wav", "alac", "pcm", "none"]);
            let good_codec = *rng.choose(&["opus", "mp4a.40.2", "vorbis"]);
            let shuffle_seed = rng.next_u64();
            (total, sapisid, other_val, bad_codec.to_string(), good_codec.to_string(), shuffle_seed)
        },
        no_shrink,
        |(total, sapisid, other_val, bad_codec, good_codec, shuffle_seed)| {
            // 1. Removed codecs rejected; Opus/AAC/Vorbis accepted
            prop_check!(!audio_pb::resolver::is_symphonia_decodable_audio(
                None,
                &format!("audio/{bad_codec}"),
                Some(bad_codec),
            ));
            prop_check!(audio_pb::resolver::is_symphonia_decodable_audio(
                None,
                "audio/webm",
                Some(good_codec),
            ));

            // 2. rank_formats deduplicates URLs & enforces High (774/141 > 251 > 140) and Low (249/139 > 251)
            let mut specs = vec![
                (Some(774), "audio/webm".into(), Some("opus".into()), 256_000, "https://rr1.googlevideo.com/774".into()),
                (Some(251), "audio/webm".into(), Some("opus".into()), 160_000, "https://rr1.googlevideo.com/251".into()),
                (Some(251), "audio/webm".into(), Some("opus".into()), 160_000, "https://rr1.googlevideo.com/251".into()), // dup URL
                (Some(140), "audio/mp4".into(), Some("mp4a.40.2".into()), 128_000, "https://rr1.googlevideo.com/140".into()),
                (Some(249), "audio/webm".into(), Some("opus".into()), 50_000, "https://rr1.googlevideo.com/249".into()),
            ];
            let mut shuf = super::harness::Rng::new(*shuffle_seed);
            shuf.shuffle(&mut specs);

            let high = audio_pb::resolver::rank_format_itags(&specs, AudioQuality::High);
            prop_eq!(high.len(), 4, "duplicate URL not deduplicated");
            prop_eq!(high[0].0, Some(774));
            let normal = audio_pb::resolver::rank_format_itags(&specs, AudioQuality::Normal);
            prop_eq!(normal[0].0, Some(251));
            let low = audio_pb::resolver::rank_format_itags(&specs, AudioQuality::Low);
            prop_eq!(low[0].0, Some(249));

            // 3. Synthetic SAPISID-only cookie rejected; real multi-cookie accepted; mobile sends 0 web auth
            let synthetic = format!("SAPISID={sapisid}");
            prop_check!(!audio_pb::resolver::has_signed_in_session_cookies(&synthetic));
            let real_cookie = format!("SAPISID={sapisid}; HSID={other_val}; SID={other_val}");
            prop_check!(audio_pb::resolver::has_signed_in_session_cookies(&real_cookie));
            prop_check!(!audio_pb::resolver::mobile_profile_has_web_auth(&real_cookie));

            // 4. AD-13: secondary_probe_ranges overflow-free & strictly in bounds
            let ranges = audio_pb::resolver::secondary_probe_ranges(*total);
            for (s, e) in ranges {
                prop_check!(s <= e && e < *total, "AD-13 OOB probe range ({s}, {e}) for total={total}");
            }
            Ok(())
        },
    );
}

// ============================================================================
// A1, AD-16, B31: Cipher Bytecode `.qbc` Integrity, QuickJS Interrupt, Hook Slicing, Tracking Stack Formatters
// ============================================================================

/// A1, AD-16, B31: `.qbc` bytecode cache header/SHA-256 roundtrip & single-bit tamper rejection;
/// `strip_alr_param` idempotence; `find_decipher_hook_insertion` UTF-8 safety; QuickJS infinite
/// loop interrupt termination; and `tracking` stack formatters (`format_u64_into`, `format_seconds_ms_into`).
#[test]
fn prop_a1_ad16_b31_cipher_bytecode_quickjs_and_tracking_formatters() {
    forall(
        "a1_ad16_b31_cipher_and_tracking",
        250,
        |rng| {
            let base_js = rng.bytes(96);
            let payload = rng.bytes(128);
            let flip_byte = rng.range_usize(0, 200);
            let u = rng.edge_u64();
            let unicode_prefix = rng.unicode_str(24);
            (base_js, payload, flip_byte, u, unicode_prefix)
        },
        no_shrink,
        |(base_js, payload, flip_byte, u, unicode_prefix)| {
            // 1. A1: .qbc bytecode cache encodes/verifies exact payload and rejects any 1-bit tamper or wrong base_js hash
            let base_hash: [u8; 32] = Sha256::digest(base_js).into();
            let mut wrong_hash = base_hash;
            wrong_hash[0] ^= 0x80;
            let encoded = audio_pb::cipher::encode_bytecode_cache(&base_hash, payload);
            let path = std::env::temp_dir().join(format!(
                "melodesk-prop-qbc-{}-{}.qbc",
                std::process::id(),
                u
            ));
            std::fs::write(&path, &encoded).map_err(|e| e.to_string())?;
            if payload.is_empty() {
                // Empty payload is rejected by read_verified_bytecode_cache
                prop_eq!(audio_pb::cipher::read_verified_bytecode_cache(&path, &base_hash), None);
            } else {
                prop_eq!(
                    audio_pb::cipher::read_verified_bytecode_cache(&path, &base_hash).as_deref(),
                    Some(payload.as_slice())
                );
                // Wrong base_js hash -> rejected
                prop_eq!(audio_pb::cipher::read_verified_bytecode_cache(&path, &wrong_hash), None);
                // Single-bit flip anywhere in header or payload -> rejected (A1)
                let mut tampered = encoded.clone();
                let idx = *flip_byte % tampered.len();
                tampered[idx] ^= 0x01;
                std::fs::write(&path, &tampered).map_err(|e| e.to_string())?;
                prop_eq!(audio_pb::cipher::read_verified_bytecode_cache(&path, &base_hash), None);
            }
            let _ = std::fs::remove_file(&path);

            // 2. B31: strip_alr_param idempotent & strips alr without corrupting other params
            let raw_url = format!("https://rr1.googlevideo.com/videoplayback?id={u}&alr=yes&mime=audio");
            let s1 = audio_pb::cipher::strip_alr_param(&raw_url);
            let s2 = audio_pb::cipher::strip_alr_param(&s1);
            prop_eq!(s1, s2);
            prop_check!(!s1.contains("alr="));
            prop_check!(s1.contains(&format!("id={u}")));

            // 3. AD-16: find_decipher_hook_insertion never panics on arbitrary UTF-8
            let _ = audio_pb::cipher::find_decipher_hook_insertion(unicode_prefix);

            // 4. AD-16: tracking stack formatters never underflow/panic and match exact formatting
            prop_eq!(audio_pb::tracking::format_u64_to_string(*u), u.to_string());
            let sec_str = audio_pb::tracking::format_seconds_ms_to_string(*u);
            let expected_sec = format!("{}.{:03}", u / 1000, u % 1000);
            prop_eq!(sec_str, expected_sec);
            Ok(())
        },
    );

    // B31: QuickJS infinite loop MUST terminate via interrupt deadline (verified over 5 randomized loops)
    forall_shrink(
        "b31_quickjs_infinite_loop_interrupt",
        5,
        |rng| rng.range_u32(1, 1000),
        |&n| {
            let js = format!("var x = {n}; while (true) {{ x = (x + 1) | 0; }}");
            let start = std::time::Instant::now();
            let res = audio_pb::cipher::run_quickjs_eval_with_timeout(&js, Duration::from_millis(40));
            prop_check!(res.is_err(), "B31: infinite JS loop did not error on interrupt");
            prop_check!(
                start.elapsed() < Duration::from_secs(2),
                "B31: QuickJS interrupt took too long: {:?}",
                start.elapsed()
            );
            Ok(())
        },
    );
}

#[allow(dead_code)]
fn _use_pi() -> f64 {
    PI
}
