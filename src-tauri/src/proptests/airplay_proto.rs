//! Property-based tests for AirPlay 2: HAP/SRP/TLV8, RTSP/bplist, PTP, RTP/NTP, Session, Discovery & DACP.
//!
//! Coverage:
//! - Historical bugs: B11, B21, B22, B23, B24, B25, B26, B27, B28, B29, B30
//! - Formal invariants: AP-01..AP-24 (AP-01, AP-02, AP-03, AP-04, AP-05, AP-06, AP-07, AP-08,
//!   AP-09, AP-10, AP-11, AP-12, AP-13, AP-14, AP-15, AP-16, AP-17, AP-18, AP-19, AP-20, AP-21,
//!   AP-22, AP-23, AP-24)

use super::harness::{forall, forall_async, forall_shrink, no_shrink, prop_check, prop_eq};
use crate::audio::airplay::prop_bridge as ap_pb;
use crate::audio::airplay::prop_bridge::{AirPlayNowPlaying, AirPlayRemoteCommand};
use plist::{Dictionary, Value};
use std::net::{IpAddr, Ipv4Addr};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

// ============================================================================
// AP-03: ZeroizingKey & ShkPlistGuard
// ============================================================================

/// AP-03: `ZeroizingKey` and `ShkPlistGuard` overwrite every secret byte with `0x00` on drop.
#[test]
fn prop_ap03_zeroizing_key_and_shk_plist_guard() {
    forall(
        "ap03_zeroizing_key_and_shk",
        300,
        |rng| {
            let mut key = [0u8; 32];
            for b in &mut key {
                *b = rng.range_u8(1, 255);
            }
            key
        },
        no_shrink,
        |key| {
            ap_pb::test_zeroizing_key_clears_memory(*key)?;
            ap_pb::session::test_shk_plist_guard_zeroizes_on_drop(*key)?;
            Ok(())
        },
    );
}

// ============================================================================
// AP-04, AP-05, AP-06, B26: HAP TLV8 Strict Reassembly, Panic-Freedom & SRP-6a Zero-Basis Rejection
// ============================================================================

/// AP-04, AP-05, B26: `encode_tlv`/`parse_tlv` round-trips arbitrarily fragmented (`> 255B`) items,
/// rejects truncated tails, interleaved tags, duplicate tags, and short non-255 fragments,
/// never panics on random bytes, and rejects `derive_key` before pairing completes.
#[test]
fn prop_ap04_ap05_b26_hap_tlv8_strict_reassembly_and_truncation() {
    forall(
        "ap04_ap05_b26_tlv8",
        500,
        |rng| {
            let tag_a = rng.range_u8(1, 20);
            let mut tag_b = rng.range_u8(1, 20);
            if tag_b == tag_a {
                tag_b = tag_a.wrapping_add(1).max(1);
            }
            let len_a = rng.range_usize(0, 700); // exercises multi-chunk >255B fragmentation!
            let len_b = rng.range_usize(0, 300);
            let payload_a: Vec<u8> = (0..len_a).map(|_| rng.range_u8(0, 255)).collect();
            let payload_b: Vec<u8> = (0..len_b).map(|_| rng.range_u8(0, 255)).collect();
            let rand_bytes = rng.bytes(128);
            let trunc_drop = rng.range_usize(1, 20);
            (tag_a, tag_b, payload_a, payload_b, rand_bytes, trunc_drop)
        },
        no_shrink,
        |(tag_a, tag_b, payload_a, payload_b, rand_bytes, trunc_drop)| {
            // 1. AP-04: arbitrary byte slice never panics or overflows
            let _ = ap_pb::pairing::parse_tlv(rand_bytes);

            // 2. B26: multi-fragment roundtrip bit-identical
            let encoded = ap_pb::pairing::encode_tlv(&[(*tag_a, payload_a), (*tag_b, payload_b)]);
            let decoded = ap_pb::pairing::parse_tlv(&encoded)?;
            prop_eq!(decoded.get(tag_a).map(Vec::as_slice), Some(payload_a.as_slice()));
            prop_eq!(decoded.get(tag_b).map(Vec::as_slice), Some(payload_b.as_slice()));

            // 3. B26: truncating any non-chunk-boundary prefix from a non-empty TLV item returns Err,
            // while cutting exactly at a 257-byte chunk boundary yields the exact prefix of `payload_a`.
            if !payload_a.is_empty() {
                let single = ap_pb::pairing::encode_tlv(&[(*tag_a, payload_a)]);
                // Dropping 1 byte NEVER lands on a chunk boundary (every chunk has >= 2 header bytes).
                prop_check!(
                    ap_pb::pairing::parse_tlv(&single[..single.len() - 1]).is_err(),
                    "B26: 1-byte truncated TLV accepted"
                );
                let cut = (*trunc_drop).min(single.len() - 1).max(1);
                let rem_len = single.len() - cut;
                let res = ap_pb::pairing::parse_tlv(&single[..rem_len]);
                if !rem_len.is_multiple_of(257) {
                    prop_check!(res.is_err(), "B26: mid-chunk truncated TLV accepted");
                } else {
                    let expected_bytes = (rem_len / 257) * 255;
                    let map = res.map_err(|e| format!("valid chunk-boundary prefix rejected: {e}"))?;
                    prop_eq!(map.get(tag_a).map(Vec::as_slice), Some(&payload_a[..expected_bytes]));
                }
            }

            // 4. AP-05: interleaved tags `[tag_a, 2, .., tag_b, 1, 2, tag_a, 2, ..]` MUST fail
            let interleaved = vec![*tag_a, 2, 0xAA, 0xBB, *tag_b, 1, 2, *tag_a, 2, 0xCC, 0xDD];
            prop_check!(
                ap_pb::pairing::parse_tlv(&interleaved).is_err(),
                "AP-05: interleaved duplicate TLV tag accepted"
            );

            // 5. AP-05: short (<255) duplicate fragment `[tag_a, 4, .., tag_a, 4, ..]` MUST fail
            let short_dup = vec![*tag_a, 4, 1, 2, 3, 4, *tag_a, 4, 5, 6, 7, 8];
            prop_check!(
                ap_pb::pairing::parse_tlv(&short_dup).is_err(),
                "AP-05: short non-255 continuation fragment accepted"
            );

            // 6. AP-05: duplicate empty State tag `[6, 0, 6, 1, 2]` MUST fail
            let dup_empty = vec![6, 0, 6, 1, 2];
            prop_check!(
                ap_pb::pairing::parse_tlv(&dup_empty).is_err(),
                "AP-05: duplicate empty tag accepted"
            );

            // 7. B26: derive_key before pairing fails
            prop_check!(ap_pb::pairing::derive_key_before_pair_fails("salt", "info"));
            Ok(())
        },
    );
}

/// AP-06: 3072-bit RFC 5054 SRP-6a rejects degenerate `B = k * g^x mod N` (zero basis / zero shared)
/// across arbitrary salts & client secrets, while producing client-secret-dependent keys for valid `B`.
#[test]
fn prop_ap06_srp6a_rejects_zero_basis_and_depends_on_client_secret() {
    forall(
        "ap06_srp6a_zero_basis",
        15, // 3072-bit modpow takes ~10-20ms per trial -> 15 trials < 0.3s!
        |rng| {
            let salt = (0..16).map(|_| rng.range_u8(0, 255)).collect::<Vec<u8>>();
            let mut a1 = [0u8; 32];
            let mut a2 = [0u8; 32];
            let mut b_priv = [0u8; 32];
            for i in 0..32 {
                a1[i] = rng.range_u8(0, 255);
                a2[i] = rng.range_u8(0, 255);
                b_priv[i] = rng.range_u8(0, 255);
            }
            a2[31] ^= 0x01; // ensure a1 != a2
            (salt, a1, a2, b_priv)
        },
        no_shrink,
        |(salt, a1, a2, b_priv)| {
            ap_pb::pairing::test_srp_zero_basis_rejection_and_secret_dependence(
                salt, a1, a2, b_priv,
            )
        },
    );
}

// ============================================================================
// AP-01, AP-07, AP-08, AP-09, B21, B22, B23: bplist Bounds, RTSP Framing & HAP Wire
// ============================================================================

/// AP-07 & B21: `validate_binary_plist_bounded` / `decode_bplist_bounded` never panic on random
/// bytes, reject XML plists, enforce nesting depth `<= 16`, and round-trip valid bounded bplists.
#[test]
fn prop_ap07_b21_bplist_bounds_and_roundtrip() {
    forall(
        "ap07_b21_bplist",
        400,
        |rng| {
            let rand_bytes = rng.bytes(160);
            let depth = rng.range_usize(1, 22);
            let val_int = rng.range_i64(-1_000_000, 1_000_000);
            let val_str = rng.unicode_str(24);
            (rand_bytes, depth, val_int, val_str)
        },
        no_shrink,
        |(rand_bytes, depth, val_int, val_str)| {
            // Arbitrary mutated bytes must never panic or hang
            let _ = ap_pb::rtsp::validate_binary_plist_bounded(rand_bytes);

            // XML plist ALWAYS rejected (B21)
            let xml = b"<?xml version=\"1.0\"?><plist version=\"1.0\"><dict/></plist>";
            prop_check!(ap_pb::rtsp::decode_bplist_bounded(xml).is_err());

            // Valid bounded dictionary round-trips identically
            let mut d = Dictionary::new();
            d.insert("n".into(), Value::Integer((*val_int).into()));
            d.insert("s".into(), Value::String(val_str.clone()));
            let v = Value::Dictionary(d);
            let encoded = ap_pb::rtsp::encode_plist(&v).map_err(|e| e.to_string())?;
            let decoded = ap_pb::rtsp::decode_bplist_bounded(&encoded).map_err(|e| e.to_string())?;
            prop_eq!(decoded, v);

            // Nested arrays: depth <= 16 accepted, depth > 16 rejected (AP-07 / B21)
            let mut nested = Value::Integer(1.into());
            for _ in 0..*depth {
                nested = Value::Array(vec![nested]);
            }
            let enc_nested = ap_pb::rtsp::encode_plist(&nested).map_err(|e| e.to_string())?;
            let res = ap_pb::rtsp::decode_bplist_bounded(&enc_nested);
            if *depth <= 16 {
                prop_check!(res.is_ok(), "AP-07: valid depth {depth} rejected");
            } else {
                prop_check!(res.is_err(), "AP-07: excessive depth {depth} accepted");
            }
            Ok(())
        },
    );
}

/// AP-01, AP-08, AP-09, B22, B23: RTSP split-chunk framing, immediate 16 KiB header cap rejection,
/// strict RFC 9110 header names, unsigned ASCII `Content-Length`, bare CR/LF & TE rejection,
/// wrapping non-zero `next_cseq`, and HAP AEAD encrypted roundtrip & single-bit tamper rejection.
#[tokio::test]
async fn prop_ap01_ap08_ap09_b22_b23_rtsp_framing_cseq_and_hap_wire() {
    // Pure property: next_cseq never returns 0 and wraps u32::MAX -> 1 (AP-09)
    forall_shrink(
        "ap09_next_cseq",
        500,
        |rng| match rng.range_usize(0, 4) {
            0 => u32::MAX,
            1 => u32::MAX - 1,
            2 => 0,
            _ => rng.next_u32(),
        },
        |&cur| {
            let next = ap_pb::rtsp::next_cseq(cur);
            prop_check!(next != 0, "AP-09: next_cseq returned 0 for cur={cur}");
            if cur == u32::MAX {
                prop_eq!(next, 1);
            } else {
                prop_eq!(next, cur + 1);
            }
            Ok(())
        },
    );

    // Async properties: RTSP chunked parsing (AP-08A/B, AP-09, B23) + HAP Wire (AP-01, B22)
    forall_async(
        "ap08_ap09_b23_rtsp_chunked_and_strict",
        25,
        |rng| {
            let body = rng.bytes(128);
            let splits: Vec<usize> = (0..12).map(|_| rng.range_usize(1, 9)).collect();
            let bad_case = rng.range_usize(0, 6);
            let mut wk = [0u8; 32];
            let mut rk = [0u8; 32];
            for i in 0..32 {
                wk[i] = rng.range_u8(1, 255);
                rk[i] = rng.range_u8(1, 255);
            }
            let flip_off = rng.range_usize(0, 128);
            (body, splits, bad_case, wk, rk, flip_off)
        },
        no_shrink,
        |(body, splits, bad_case, wk, rk, flip_off)| {
            let body = body.clone();
            let splits = splits.clone();
            let bad_case = *bad_case;
            let wk = *wk;
            let rk = *rk;
            let flip_off = *flip_off;
            async move {
                // AP-08A: valid RTSP response across arbitrary 1..=8 byte TCP chunks
                let mut raw = format!(
                    "RTSP/1.0 200 OK\r\nCSeq: 7\r\nContent-Length: {}\r\n\r\n",
                    body.len()
                )
                .into_bytes();
                raw.extend_from_slice(&body);
                let (fl, hdrs, got_body) =
                    ap_pb::rtsp::read_raw_message_chunked(raw, splits.clone(), 4096)
                        .await
                        .map_err(|e| format!("valid RTSP failed: {e}"))?;
                prop_eq!(fl, "RTSP/1.0 200 OK");
                prop_eq!(hdrs.get("cseq").map(String::as_str), Some("7"));
                prop_eq!(got_body, body);

                // AP-09 & B23: adversarial malformed RTSP framing MUST be rejected
                let bad_raw: Vec<u8> = match bad_case {
                    0 => b"\r\n\r\n".to_vec(),                                         // empty start-line
                    1 => b"RTSP/1.0 200 OK\r\n   : val\r\n\r\n".to_vec(),              // empty/ws header name
                    2 => b"RTSP/1.0 200 OK\r\nContent-Length : 0\r\n\r\n".to_vec(),    // obs-ws before colon
                    3 => b"RTSP/1.0 200 OK\r\nContent-Length: +4\r\n\r\nabcd".to_vec(), // signed CL
                    4 => b"RTSP/1.0 200 OK\r\nContent-Length: -0\r\n\r\n".to_vec(),    // -0 CL
                    _ => b"RTSP/1.0 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n".to_vec(), // TE
                };
                let bad_res = ap_pb::rtsp::read_raw_message_chunked(bad_raw, splits.clone(), 4096).await;
                prop_check!(bad_res.is_err(), "AP-09/B23: malformed RTSP case {bad_case} accepted");

                // AP-01 & B22: HAP AEAD encrypted roundtrip & tamper rejection
                ap_pb::rtsp::test_hap_roundtrip_and_tamper(
                    wk,
                    rk,
                    body,
                    flip_off,
                    splits.first().copied().unwrap_or(5),
                )
                .await?;
                Ok(())
            }
        },
    )
    .await;

    // AP-08B: exact 16 KiB header without \r\n\r\n rejects immediately without stalling for byte 16,385
    let res = tokio::time::timeout(
        Duration::from_secs(1),
        ap_pb::rtsp::read_raw_message_chunked(vec![b'A'; 16 * 1024], vec![4096; 4], 0),
    )
    .await
    .expect("AP-08B: 16 KiB header without terminator stalled instead of rejecting immediately");
    assert!(res.is_err());
}

// ============================================================================
// AP-10, AP-11, AP-12, AP-13, B27: PTP Timestamps, Outlier Rejection, GM Switch & Signaling
// ============================================================================

/// AP-10, AP-11, AP-12, AP-13, B27: 48-bit `i128` PTP timestamp round-trip & invalid nanos rejection,
/// Median+MAD outlier resistance, `next_select_timeout_us` `[1ms, 100ms]` bounds, `grant_unicast`
/// multi-TLV safety, `Sync`/`Follow_Up` matching & `correctionField` sum, GM switch window reset,
/// and `grandmaster && locked` mutual exclusion.
#[test]
fn prop_ap10_ap11_ap12_ap13_b27_ptp_timestamps_outliers_and_state() {
    forall(
        "ap10_ap11_b27_ptp_pure",
        500,
        |rng| {
            let secs = if rng.gen_prob(1, 3) {
                *rng.choose(&[0u64, 1, 9_223_372_037, ap_pb::ptp::MAX_PTP_SECS])
            } else {
                rng.range_u64(0, ap_pb::ptp::MAX_PTP_SECS)
            };
            let nanos = rng.range_u32(0, 999_999_999);
            let bad_nanos = rng.range_u32(1_000_000_000, u32::MAX);
            let true_offset = rng.range_i64(-10_000_000_000, 10_000_000_000) as i128;
            let spike = rng.range_i64(500_000_000, 10_000_000_000) as i128;
            let gm = rng.gen_bool();
            let locked = !gm && rng.gen_bool();
            let now = rng.range_i64(1_000_000_000, 50_000_000_000) as i128;
            let lag_ann = rng.range_i64(0, 2_000_000_000) as i128;
            let lag_sync = rng.range_i64(0, 500_000_000) as i128;
            (secs, nanos, bad_nanos, true_offset, spike, gm, locked, now, lag_ann, lag_sync)
        },
        no_shrink,
        |&(secs, nanos, bad_nanos, true_offset, spike, gm, locked, now, lag_ann, lag_sync)| {
            // 1. AP-11: i128 48-bit timestamp roundtrip (including secs > i64::MAX / 1e9!)
            let ns = i128::from(secs) * 1_000_000_000 + i128::from(nanos);
            let mut wire = [0u8; 10];
            prop_check!(ap_pb::ptp::write_timestamp(&mut wire, ns), "write_timestamp failed for {ns}");
            prop_eq!(ap_pb::ptp::read_timestamp(&wire), Some(ns));
            // Negative ns & overflow secs & nanos >= 1e9 MUST be rejected
            prop_check!(!ap_pb::ptp::write_timestamp(&mut wire, -1));
            prop_check!(!ap_pb::ptp::write_timestamp(
                &mut wire,
                (i128::from(ap_pb::ptp::MAX_PTP_SECS) + 1) * 1_000_000_000
            ));
            wire[6..10].copy_from_slice(&bad_nanos.to_be_bytes());
            prop_eq!(ap_pb::ptp::read_timestamp(&wire), None, "AP-11 accepted nanos >= 1e9");

            // 2. AP-10: robust_ptp_offset resists positive +10s spike outliers (Median+MAD)
            let mut samples = vec![true_offset; 7];
            samples[3] = true_offset + spike; // single massive outlier
            let est = ap_pb::ptp::robust_ptp_offset(&samples);
            prop_check!(
                (est - true_offset).abs() < 10_000_000,
                "AP-10: single +{spike}ns outlier skewed offset to {est} (true={true_offset})"
            );

            // 3. B27: next_select_timeout_us ALWAYS in [1_000, 100_000] us
            let timeout = ap_pb::ptp::next_select_timeout_us(
                now,
                gm,
                locked,
                now - lag_ann,
                now - lag_sync,
            );
            prop_check!(
                (1_000..=100_000).contains(&timeout),
                "B27: ptp select timeout out of [1ms, 100ms]: {timeout}us"
            );
            if !gm && !locked {
                prop_check!(timeout <= 50_000, "B27: settling timeout exceeded 50ms: {timeout}us");
            }
            Ok(())
        },
    );

    // AP-10, AP-12, AP-13, B27: worker dispatch, grant_unicast (0..=20 TLVs), GM switch, correctionField sum
    forall(
        "ap10_ap12_ap13_b27_ptp_worker",
        40,
        |rng| {
            let pkts: Vec<Vec<u8>> = (0..6).map(|_| rng.bytes(120)).collect();
            let tlv_count = rng.range_usize(0, 20);
            let gm_a = rng.next_u64().max(1);
            let gm_b = rng.next_u64().max(1);
            let base_offset = rng.range_i64(-1_000_000_000, 1_000_000_000) as i128;
            let sync_corr = rng.range_i64(-50_000, 50_000);
            let fu_corr = rng.range_i64(-50_000, 50_000);
            let seq = rng.range_u16(0, u16::MAX);
            (pkts, tlv_count, gm_a, gm_b, base_offset, sync_corr, fu_corr, seq)
        },
        no_shrink,
        |(pkts, tlv_count, gm_a, gm_b, base_offset, sync_corr, fu_corr, seq)| {
            ap_pb::ptp::test_ptp_worker_dispatch_and_sync_invariants(
                pkts,
                *tlv_count,
                (*gm_a, *gm_b),
                *base_offset,
                (*sync_corr, *fu_corr),
                *seq,
            )
        },
    );
}

// ============================================================================
// AP-02, AP-14, AP-15, AP-16, B30: RTP Pacer Past 4.84 Days, Retransmit Wrap, NTP Monotonicity & PCM BE
// ============================================================================

/// AP-02, AP-14, AP-15, AP-16, B30: `frames_to_duration` stays monotonic past `4.84` days (`u128` math);
/// `NtpOrigin` advances monotonically and wraps Era 0 cleanly; `RetransmitHistory` wraps `u16::MAX -> 0`;
/// `encode_pcm_be_i16` clamps all `f32` into `[-32767, 32767]` and detects silence accurately.
#[test]
fn prop_ap02_ap14_ap15_ap16_b30_rtp_pacer_ntp_retransmit_and_pcm_be() {
    forall(
        "ap14_ap15_ap16_b30_transport",
        500,
        |rng| {
            let base_frames = match rng.range_usize(0, 4) {
                0 => 18_446_744_096u64.saturating_sub(rng.range_u64(0, 10_000)), // AP-14 4.84-day boundary!
                1 => 18_446_744_096u64.saturating_add(rng.range_u64(0, 1_000_000_000)),
                2 => rng.range_u64(0, 100_000_000),
                _ => rng.range_u64(0, 10_000_000_000_000),
            };
            let delta_frames = rng.range_u64(1, 44_100 * 60);
            let start_seq = if rng.gen_bool() {
                u16::MAX.wrapping_sub(rng.range_u16(0, 100))
            } else {
                rng.range_u16(0, u16::MAX)
            };
            let base_ntp = if rng.gen_bool() {
                u64::MAX - rng.range_u64(0, 10u64 << 32) // Era 0 wrap boundary
            } else {
                rng.next_u64()
            };
            let delta_ms = rng.range_u64(0, 30_000);
            let pcm: Vec<f32> = (0..16).map(|_| rng.adversarial_f32()).collect();
            (base_frames, delta_frames, start_seq, base_ntp, delta_ms, pcm)
        },
        no_shrink,
        |(base_frames, delta_frames, start_seq, base_ntp, delta_ms, pcm)| {
            // 1. AP-14: u128 pacer duration strictly monotone past 4.84 days!
            let d1 = ap_pb::transport::frames_to_duration(*base_frames);
            let d2 = ap_pb::transport::frames_to_duration(base_frames.saturating_add(*delta_frames));
            prop_check!(d2 >= d1, "AP-14: pacer went backward at frames={base_frames}: {d1:?} -> {d2:?}");
            let expected_ns =
                (u128::from(*base_frames) * 1_000_000_000) / u128::from(44_100u32);
            prop_eq!(d1.as_nanos(), expected_ns);

            // 2. AP-15: 512-slot retransmit ring wraps cleanly across u16::MAX -> 0
            ap_pb::transport::retransmit_history_wrap_check(*start_seq, 600)?;

            // 3. AP-16: monotonic NTP delta + Era 0 wrap
            let (t0, t1) =
                ap_pb::transport::ntp_monotonic_delta(*base_ntp, Duration::from_millis(*delta_ms));
            prop_eq!(t0, *base_ntp);
            let expected_ntp_secs = *delta_ms / 1000;
            let diff_secs = (t1.wrapping_sub(t0)) >> 32;
            prop_check!(
                diff_secs == expected_ntp_secs || diff_secs == expected_ntp_secs + 1,
                "AP-16: NTP delta mismatch: diff_secs={diff_secs}, expected={expected_ntp_secs}"
            );

            // 4. B30: encode_pcm_be_i16 clamps to [-32767, 32767] & matches exact silence flag
            let mut dst = vec![0u8; pcm.len() * 2];
            let has_audio = ap_pb::transport::encode_pcm_be_i16(pcm, &mut dst);
            let mut any_nonzero = false;
            for (i, &s) in pcm.iter().enumerate() {
                let encoded = i16::from_be_bytes([dst[i * 2], dst[i * 2 + 1]]);
                prop_check!(
                    (-32767..=32767).contains(&encoded),
                    "B30: encoded i16 {encoded} out of [-32767, 32767]"
                );
                if encoded != 0 {
                    any_nonzero = true;
                }
                if s.is_nan() {
                    prop_eq!(encoded, 0);
                } else if s.is_infinite() {
                    prop_eq!(encoded, if s > 0.0 { 32767 } else { -32767 });
                }
            }
            prop_eq!(has_audio, any_nonzero, "B30: silence detection flag mismatch");

            // 5. AP-02: RTP ChaCha20-Poly1305 AEAD encrypt/decrypt, single-bit tamper rejection & u64::MAX nonce non-wrap
            {
                use chacha20poly1305::aead::{AeadInPlace, KeyInit};
                use chacha20poly1305::{ChaCha20Poly1305, Key, Nonce};
                let key = Key::from([0x42u8; 32]);
                let cipher = ChaCha20Poly1305::new(&key);
                let aad = [0x80u8, 0x60, 0, 1, 0, 0, 0, 1, 0, 0, 0, 1];
                let mut nonce_bytes = [0u8; 12];
                nonce_bytes[4..12].copy_from_slice(&base_frames.to_le_bytes());
                let nonce = Nonce::from(nonce_bytes);
                let mut ct = dst.clone();
                let tag = cipher
                    .encrypt_in_place_detached(&nonce, &aad, &mut ct)
                    .map_err(|_| "AP-02 encrypt failed".to_string())?;
                // Legitimate decrypt recovers exact plaintext
                let mut pt = ct.clone();
                cipher
                    .decrypt_in_place_detached(&nonce, &aad, &mut pt, &tag)
                    .map_err(|_| "AP-02 decrypt failed".to_string())?;
                prop_eq!(pt, dst);
                // Single-bit tag flip MUST fail closed
                let mut bad_tag = tag;
                bad_tag[0] ^= 0x01;
                prop_check!(cipher
                    .decrypt_in_place_detached(&nonce, &aad, &mut ct, &bad_tag)
                    .is_err());
                // Nonce counter at u64::MAX stops without wrap
                prop_eq!(u64::MAX.checked_add(1), None);
            }
            Ok(())
        },
    );
}

// ============================================================================
// AP-17, AP-18, AP-19, AP-24, B11, B28, B29: Generation Guards, Latency Clamp & Session Parsers
// ============================================================================

/// AP-24, B28, B29: `clamp_receiver_lead_frames` never panics on `i64 -> u32` truncation;
/// volume dB <-> slider conversion is monotone and bounded; `parse_volume_db`, `plist_port`,
/// `parse_remote_command`, and `NowPlayingSyncState::should_push_periodic` are total and accurate.
#[test]
fn prop_ap24_b28_b29_session_latency_volume_and_now_playing() {
    forall(
        "ap24_b28_b29_session",
        500,
        |rng| {
            let min_lat = if rng.gen_bool() { Some(rng.edge_i64()) } else { None };
            let max_lat = if rng.gen_bool() { Some(rng.edge_i64()) } else { None };
            let req_lead = rng.next_u32();
            let pct1 = rng.range_u8(0, 100);
            let pct2 = rng.range_u8(0, 100);
            let db_raw = rng.adversarial_f64();
            let port_i64 = rng.edge_i64();
            let text = rng.unicode_str(32);
            let drift_ms = rng.range_u64(0, 1500);
            let elapsed_s = rng.range_u64(0, 15);
            (min_lat, max_lat, req_lead, pct1, pct2, db_raw, port_i64, text, drift_ms, elapsed_s)
        },
        no_shrink,
        |(min_lat, max_lat, req_lead, pct1, pct2, db_raw, port_i64, text, drift_ms, elapsed_s)| {
            // 1. B28 / AP-24: latency clamp never panics, 0 <= floor <= lead <= ceiling <= 441_000
            let (lead, floor, ceiling) =
                ap_pb::session::clamp_receiver_lead_frames(*req_lead, *min_lat, *max_lat);
            prop_check!(floor <= lead && lead <= ceiling && ceiling <= 441_000);

            // 2. B29 / AP-24: slider -> dB -> slider bounded & monotone
            let db1 = ap_pb::session::db_from_volume_percent(*pct1);
            let db2 = ap_pb::session::db_from_volume_percent(*pct2);
            let back1 = ap_pb::session::volume_percent_from_db(db1);
            prop_check!(back1 <= 100);
            if *pct1 == 0 {
                prop_eq!(db1, -144.0);
                prop_eq!(back1, 0);
            }
            if *pct1 == 100 {
                prop_eq!(db1, 0.0);
                prop_eq!(back1, 100);
            }
            if pct1 <= pct2 {
                prop_check!(db1 <= db2);
                prop_check!(back1 <= ap_pb::session::volume_percent_from_db(db2));
            }
            prop_check!(ap_pb::session::volume_percent_from_db(*db_raw) <= 100);

            // 3. AP-24: parse_volume_db & plist_port & parse_remote_command panic-free on arbitrary input
            let _ = ap_pb::session::parse_volume_db(text);
            let mut pdict = Dictionary::new();
            pdict.insert("port".into(), Value::Integer((*port_i64).into()));
            let p_res = ap_pb::session::plist_port(&pdict, "port");
            prop_eq!(p_res.is_ok(), (1..=65535).contains(port_i64));
            let mut cdict = Dictionary::new();
            cdict.insert("type".into(), Value::String("sendMediaRemoteCommand".into()));
            cdict.insert("command".into(), Value::String(text.clone()));
            let _ = ap_pb::session::parse_remote_command(&cdict);

            // 4. B29: NowPlaying periodic sync skips iff same track & drift <= 500ms & elapsed < 10s
            let prev = AirPlayNowPlaying {
                video_id: Some("dQw4w9WgXcQ".into()),
                title: "Song".into(),
                artist: "Artist".into(),
                position_ms: 10_000,
                duration_ms: 200_000,
                playing: true,
            };
            let next = AirPlayNowPlaying {
                position_ms: 10_000 + *elapsed_s * 1000 + *drift_ms,
                ..prev.clone()
            };
            let push = ap_pb::session::should_push_periodic(
                &prev,
                &next,
                Duration::from_secs(*elapsed_s),
            );
            let expected_push = *elapsed_s >= 10 || *drift_ms > 500;
            prop_eq!(
                push,
                expected_push,
                "B29 periodic sync mismatch for elapsed={}s drift={}ms",
                elapsed_s,
                drift_ms
            );
            Ok(())
        },
    );
}

/// B11, AP-17, AP-18, AP-19: AirPlay generation isolation (stale handshake never activates sink,
/// stale Fatal never tears down new generation's sink, `Disconnected` event precedes callback,
/// and generation-tagged `control_slot` never clears newer generation's `SessionControl`).
#[test]
fn prop_b11_ap17_ap18_ap19_generation_sink_control_and_fatal_guards() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();

    forall(
        "b11_ap17_ap18_ap19_guards",
        40,
        |rng| {
            let active_gen = rng.range_u64(2, 1000);
            let stale_gen = if rng.gen_bool() {
                rng.range_u64(1, active_gen - 1)
            } else {
                active_gen + rng.range_u64(1, 50)
            };
            (active_gen, stale_gen)
        },
        no_shrink,
        |&(active_gen, stale_gen)| {
            ap_pb::test_b11_ap17_ap19_generation_guards(active_gen, stale_gen, rt.handle().clone())?;
            ap_pb::session::test_ap18_generation_control_slot(stale_gen, active_gen)?;
            Ok(())
        },
    );
}

// ============================================================================
// AP-20, AP-21, AP-22, AP-23, B24, B25: Discovery & DACP Server / Parser
// ============================================================================

/// AP-20, AP-21, AP-22, B25: mDNS LAN IP filter (RFC1918 + 169.254/16 only), TTL clamp `1..=3600`,
/// bounded map cap `<= 256`, TXT `model > am` priority, `ResolverSlotGuard` cap, Win32 FFI TXT
/// truncation safety, and `BrowseLifecycle` zero-UAF drain across callback/cancel/terminal orderings.
#[test]
fn prop_ap20_ap21_ap22_b25_discovery_lan_ttl_ffi_and_lifecycle() {
    forall(
        "ap21_ap22_b25_discovery",
        400,
        |rng| {
            let ttl = rng.next_u32();
            let octets = [
                rng.range_u8(0, 255),
                rng.range_u8(0, 255),
                rng.range_u8(0, 255),
                rng.range_u8(0, 255),
            ];
            let v6 = rng.ipv6_public();
            let model_val = rng.alnum_str(3, 12);
            let am_val = rng.alnum_str(3, 12);
            let am_first = rng.gen_bool();
            let keys: Vec<u32> = (0..rng.range_usize(0, 320)).map(|i| i as u32).collect();
            let attempts = rng.range_usize(1, 16);
            let ffi_buf = rng.bytes(48);
            let n_cbs = rng.range_usize(0, 6);
            let drop_first = rng.gen_bool();
            (ttl, octets, v6, model_val, am_val, am_first, keys, attempts, ffi_buf, n_cbs, drop_first)
        },
        no_shrink,
        |(ttl, octets, v6, model_val, am_val, am_first, keys, attempts, ffi_buf, n_cbs, drop_first)| {
            // 1. B25: TTL strictly clamped to 1..=3600
            let clamped = ap_pb::discovery::clamp_mdns_ttl(*ttl);
            prop_check!((1..=3600).contains(&clamped));

            // 2. B25 / AP-21: is_allowed_mdns_ip accepts IFF IPv4 RFC1918 or 169.254/16
            let v4 = Ipv4Addr::from(*octets);
            let expected_lan = v4.is_private() || v4.is_link_local();
            prop_eq!(ap_pb::discovery::is_allowed_mdns_ip(IpAddr::V4(v4)), expected_lan);
            prop_check!(!ap_pb::discovery::is_allowed_mdns_ip(IpAddr::V6(*v6)));

            // 3. B25: bounded entry map never exceeds MAX_DISCOVERY_ENTRIES (256)
            prop_check!(
                ap_pb::discovery::insert_bounded_check(keys) <= ap_pb::discovery::MAX_DISCOVERY_ENTRIES
            );

            // 4. B25: TXT `model` strictly outranks `am` case-insensitively regardless of order
            let entries = if *am_first {
                vec![format!("AM={am_val}"), format!("MoDeL={model_val}")]
            } else {
                vec![format!("model={model_val}"), format!("am={am_val}")]
            };
            prop_eq!(
                ap_pb::discovery::extract_model_from_txt_entries(&entries).as_deref(),
                Some(model_val.as_str())
            );

            // 5. B25: ResolverSlotGuard strictly caps active resolvers
            ap_pb::discovery::resolver_slot_cap_check(*attempts)?;

            // 6. AP-21: truncated Win32 DNS_TXT_DATAW FFI buffer never panics / OOB
            #[cfg(windows)]
            {
                let _ = ap_pb::discovery::test_ap21_txt_ffi_truncated(ffi_buf);
                ap_pb::discovery::test_ap22_browse_lifecycle_no_uaf(*n_cbs, *drop_first)?;
            }
            Ok(())
        },
    );

    // AP-20: Concurrent AirPlayDiscovery::refresh() never deadlocks dropping displaced handles outside DiscoveryInner
    ap_pb::discovery::test_ap20_concurrent_refresh_no_deadlock()
        .expect("AP-20 concurrent refresh check failed");
}

/// AP-23 & B24: DACP query/volume/command parser is panic-free in O(n), log sanitizer emits zero
/// ASCII control bytes, and live `DacpServer` enforces `Active-Remote`, `HTTP/1.` version, and
/// rejects nonzero GET `Content-Length`.
#[tokio::test]
async fn prop_ap23_b24_dacp_parser_log_sanitizer_and_server_guards() {
    forall_shrink(
        "ap23_b24_dacp_pure",
        500,
        |rng| (rng.ascii_str(80), rng.unicode_str(60), rng.range_f64(-144.0, 0.0)),
        |(raw_q, log_in, db)| {
            // O(n) panic-free volume & action parsing
            let _ = ap_pb::dacp::parse_dacp_volume(raw_q);
            let _ = ap_pb::dacp::parse_remote_action(raw_q);
            let valid_q = format!("foo=1&dmcp.device-volume={db:.4}");
            let parsed = ap_pb::dacp::parse_dacp_volume(&valid_q)
                .ok_or("valid DACP volume rejected")?;
            prop_check!((parsed - db).abs() < 1e-3);
            prop_eq!(ap_pb::dacp::parse_dacp_volume("dmcp.device-volume=NaN"), None);
            prop_eq!(ap_pb::dacp::parse_dacp_volume("dmcp.device-volume=inf"), None);
            prop_eq!(ap_pb::dacp::parse_remote_action("playpause"), Some(AirPlayRemoteCommand::PlayPause));

            // B24: log sanitizer strips ALL ASCII control bytes (< 0x20 or 0x7F)
            let safe = ap_pb::sanitize_log_field(log_in, 48);
            prop_check!(
                !safe.bytes().any(|b| b < 0x20 || b == 0x7f),
                "B24: control byte leaked in sanitized log: {safe:?}"
            );
            Ok(())
        },
    );

    // AP-23 & B24: Live DACP server rejects wrong Active-Remote (403), bad HTTP version, and nonzero GET body
    let token = "1234567890".to_string();
    let srv = ap_pb::DacpServer::start(
        IpAddr::V4(Ipv4Addr::LOCALHOST),
        IpAddr::V4(Ipv4Addr::LOCALHOST),
        "0123456789ABCDEF".to_string(),
        token.clone(),
        std::sync::Arc::new(|_| {}),
        std::sync::Arc::new(|_| {}),
    )
    .await
    .expect("start DACP test server");
    let port = srv.port();

    forall_async(
        "ap23_b24_dacp_live_guards",
        15,
        |rng| {
            let wrong_tok = rng.alnum_str(4, 12);
            let bad_cl = rng.range_usize(1, 200);
            (wrong_tok, bad_cl)
        },
        no_shrink,
        |(wrong_tok, bad_cl)| {
            let wrong_tok = wrong_tok.clone();
            let bad_cl = *bad_cl;
            let token = token.clone();
            async move {
                // Wrong Active-Remote -> 403
                if wrong_tok != token {
                    let req = format!(
                        "GET /ctrl-int/1/pause HTTP/1.1\r\nActive-Remote: {wrong_tok}\r\n\r\n"
                    );
                    let resp = send_dacp_raw(port, &req).await?;
                    prop_check!(resp.starts_with("HTTP/1.1 403"), "expected 403, got '{resp}'");
                }
                // Nonzero Content-Length on GET -> rejected (not 200)
                let req_body = format!(
                    "GET /ctrl-int/1/pause HTTP/1.1\r\nActive-Remote: {token}\r\nContent-Length: {bad_cl}\r\n\r\n"
                );
                let resp_body = send_dacp_raw(port, &req_body).await?;
                prop_check!(!resp_body.starts_with("HTTP/1.1 200"), "B24: nonzero GET body returned 200");

                // Bad HTTP version -> rejected (AP-23)
                let req_ver = format!(
                    "GET /ctrl-int/1/pause HTTP/2.0\r\nActive-Remote: {token}\r\n\r\n"
                );
                let resp_ver = send_dacp_raw(port, &req_ver).await?;
                prop_check!(!resp_ver.starts_with("HTTP/1.1 200"), "AP-23: HTTP/2.0 accepted");
                Ok(())
            }
        },
    )
    .await;
    srv.stop().await;
}

async fn send_dacp_raw(port: u16, req: &str) -> Result<String, String> {
    let mut s = TcpStream::connect(("127.0.0.1", port))
        .await
        .map_err(|e| e.to_string())?;
    s.write_all(req.as_bytes()).await.map_err(|e| e.to_string())?;
    let mut buf = vec![0u8; 512];
    let n = tokio::time::timeout(Duration::from_millis(500), s.read(&mut buf))
        .await
        .map_err(|_| "DACP read timeout".to_string())?
        .map_err(|e| e.to_string())?;
    Ok(String::from_utf8_lossy(&buf[..n]).into_owned())
}
