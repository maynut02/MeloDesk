//! Property-based tests for Windows Mini-Player Geometry, Suspend/Tray, Taskbar Rasterizer & Backdrop.
//!
//! Coverage:
//! - Historical bugs: B48, B49, B50, B51
//! - Formal invariants: BE-11 (window_mode RAII), BE-12, BE-13, BE-15
//! - Wave 2A perf parity: A3 (taskbar cold rasterizer vs reference parity)

use super::harness::{forall, forall_shrink, no_shrink, prop_check, prop_eq};
use crate::suspend::{self, prop_bridge as suspend_pb};
use crate::taskbar::{self, prop_bridge as taskbar_pb};
use crate::tray::{self, prop_bridge as tray_pb};
use crate::window_mode::{
    self, prop_bridge as wm_pb, QueueSide, SavedWindowState, MINI_PAD_TOP, MINI_PAD_X,
    MINI_PILL_HEIGHT, MINI_QUEUE_GAP, MINI_QUEUE_PAD_TOP, MINI_QUEUE_PAD_X,
    MINI_QUEUE_PANEL_HEIGHT, MINI_WINDOW_HEIGHT, MIN_WINDOW_HEIGHT, MIN_WINDOW_WIDTH,
};

// ============================================================================
// BE-12, B48, B49: Geometry, Rounded Rect Hit-Testing, Multi-Monitor i64 Placement & Window State
// ============================================================================

/// BE-12: `point_in_rounded_rect` NEVER panics on any finite/non-finite/inverted/subnormal-epsilon
/// input, is symmetric, returns `false` outside bounding rect, and returns `true` at rect center.
#[test]
fn prop_be12_point_in_rounded_rect_no_panic_and_geometry() {
    forall(
        "be12_point_in_rounded_rect",
        600,
        |rng| {
            let x = rng.adversarial_f64();
            let y = rng.adversarial_f64();
            let left = rng.adversarial_f64();
            let top = rng.adversarial_f64();
            let right = rng.adversarial_f64();
            let bottom = rng.adversarial_f64();
            let radius = rng.adversarial_f64();
            // Also generate a clean valid box to check exact geometric invariants
            let bx = rng.range_f64(-2000.0, 2000.0);
            let by = rng.range_f64(-2000.0, 2000.0);
            let bw = rng.range_f64(1.0, 1200.0);
            let bh = rng.range_f64(1.0, 800.0);
            let br = rng.range_f64(0.0, 100.0);
            (x, y, left, top, right, bottom, radius, bx, by, bw, bh, br)
        },
        no_shrink,
        |&(x, y, left, top, right, bottom, radius, bx, by, bw, bh, br)| {
            // Arbitrary adversarial floats (including NaN/Inf/inverted/epsilon) NEVER panic
            let res = wm_pb::point_in_rounded_rect(x, y, left, top, right, bottom, radius);
            if !x.is_finite() || !y.is_finite() || !left.is_finite() || !right.is_finite()
                || !top.is_finite() || !bottom.is_finite() || right < left || bottom < top
            {
                prop_check!(!res, "invalid rect/point must return false");
            }

            // Valid box geometric invariants: center always inside, strictly outside bbox always false
            let cx = bx + bw * 0.5;
            let cy = by + bh * 0.5;
            prop_check!(
                wm_pb::point_in_rounded_rect(cx, cy, bx, by, bx + bw, by + bh, br),
                "box center must be inside rounded rect"
            );
            prop_check!(!wm_pb::point_in_rounded_rect(
                bx - 0.1,
                cy,
                bx,
                by,
                bx + bw,
                by + bh,
                br
            ));
            prop_check!(!wm_pb::point_in_rounded_rect(
                bx + bw + 0.1,
                cy,
                bx,
                by,
                bx + bw,
                by + bh,
                br
            ));
            // Exact BE-12 epsilon boundary regression check
            prop_check!(wm_pb::point_in_rounded_rect(
                0.5,
                0.0,
                -0.6 * f64::EPSILON,
                -10.0,
                1.0,
                10.0,
                10.0
            ));
            Ok(())
        },
    );
}

/// BE-12 & B48: `compute_queue_placement`, `compute_default_mini_position`, and `tray::compute_placement`
/// never panic or overflow `i32` across extreme multi-monitor coordinates, ultra-short screens, and
/// arbitrary DPI scales; `compute_queue_placement` fits inside work area and prevents hysteresis jitter.
#[test]
fn prop_be12_b48_multi_monitor_i64_queue_and_tray_placement() {
    forall(
        "be12_b48_queue_placement",
        500,
        |rng| {
            let (wa_l, wa_t, wa_r, wa_b) = rng.monitor_rect();
            let scale = rng.dpi_scale();
            let mini_y = if rng.gen_prob(1, 5) {
                rng.edge_i32()
            } else {
                rng.range_i32(wa_t.saturating_sub(500), wa_b.saturating_add(500))
            };
            let pref = match rng.range_usize(0, 3) {
                0 => None,
                1 => Some(QueueSide::Down),
                _ => Some(QueueSide::Up),
            };
            let pill_w = rng.adversarial_f64();
            let tray_x = rng.adversarial_f64();
            let tray_y = rng.adversarial_f64();
            (wa_l, wa_t, wa_r, wa_b, scale, mini_y, pref, pill_w, tray_x, tray_y)
        },
        no_shrink,
        |&(wa_l, wa_t, wa_r, wa_b, scale, mini_y, pref, pill_w, tray_x, tray_y)| {
            // 1. Default mini position & tray placement never panic on extreme coords or non-finite scale
            let (def_x, def_y) = window_mode::compute_default_mini_position(
                wa_l,
                wa_t,
                wa_r.saturating_sub(wa_l),
                pill_w,
                scale,
            );
            prop_eq!(def_y, wa_t);
            let _ = def_x;
            let (tx, ty, tw, th) = tray_pb::compute_tray_placement(tray_x, tray_y, 240.0, 200.0, scale);
            prop_check!(tx.is_finite() && ty.is_finite() && tw == 240.0 && th == 200.0);

            // 2. B48 / BE-12: compute_queue_placement never panics
            let (side, q_win_y) =
                window_mode::compute_queue_placement(mini_y, scale, wa_t, wa_b, pref);
            let s = suspend::sanitize_scale(scale);
            let card_h = (MINI_QUEUE_PANEL_HEIGHT * s).round() as i64;
            let q_pad_top = (MINI_QUEUE_PAD_TOP * s).round() as i64;
            let pill_top = i64::from(mini_y) + (MINI_PAD_TOP * s).round() as i64;
            let pill_bottom = pill_top + (MINI_PILL_HEIGHT * s).round() as i64;
            let gap = (MINI_QUEUE_GAP * s).round() as i64;

            // Within normal (non-i32-clamped) screen coordinates, check exact geometry & hysteresis:
            if (-1_000_000..=1_000_000).contains(&wa_t)
                && (-1_000_000..=1_000_000).contains(&wa_b)
                && wa_b > wa_t
                && (-1_000_000..=1_000_000).contains(&mini_y)
            {
                let card_top = i64::from(q_win_y) + q_pad_top;
                let wa_h = i64::from(wa_b) - i64::from(wa_t);
                if wa_h >= card_h {
                    prop_check!(
                        card_top >= i64::from(wa_t) && card_top + card_h <= i64::from(wa_b),
                        "B48: queue card [{card_top}..{}] clipped outside [{wa_t}..{wa_b}]",
                        card_top + card_h
                    );
                } else {
                    // Ultra-short screen (< card_h): card_top == wa_top
                    prop_eq!(card_top, i64::from(wa_t), "B48: ultra-short screen must anchor at wa_top");
                }

                // Zero hysteresis jitter: if preferred_side still fits, side MUST NOT flip!
                if let Some(cur) = pref {
                    let cur_fits = match cur {
                        QueueSide::Down => {
                            let dt = pill_bottom + gap;
                            dt >= i64::from(wa_t) && dt + card_h <= i64::from(wa_b)
                        }
                        QueueSide::Up => {
                            let ut = pill_top - gap - card_h;
                            ut >= i64::from(wa_t) && ut + card_h <= i64::from(wa_b)
                        }
                    };
                    if cur_fits {
                        prop_eq!(side, cur, "B48: preferred side flipped while still fitting (jitter!)");
                    }
                }
            }
            Ok(())
        },
    );
}

/// BE-12 & B49: `load_window_state` enforces coordinate bounds (`±1_000_000`) & clears OOB mini coords,
/// legacy JSON deserializes cleanly, `Moved` preserves `mini_width`, and dual-window interactive zones
/// keep the top seek corridor (`queue_open && Up`) & bottom 24px queue shadow strictly click-through.
#[test]
fn prop_be12_b49_window_state_bounds_moved_width_and_click_through_zones() {
    forall(
        "be12_b49_window_state_and_zones",
        300,
        |rng| {
            let x = rng.edge_i32();
            let y = rng.edge_i32();
            let w = rng.range_u32(100, 5000);
            let h = rng.range_u32(100, 3500);
            let mx = rng.edge_i32();
            let my = rng.edge_i32();
            let pill_w = rng.range_f64(420.0, 760.0);
            let test_x_frac = rng.range_f64(0.1, 0.9);
            let test_y_corridor = rng.range_f64(2.0, MINI_PAD_TOP - 2.0);
            let test_y_shadow = rng.range_f64(
                MINI_QUEUE_PAD_TOP + MINI_QUEUE_PANEL_HEIGHT + 3.0,
                MINI_QUEUE_PAD_TOP + MINI_QUEUE_PANEL_HEIGHT + 23.0,
            );
            (x, y, w, h, mx, my, pill_w, test_x_frac, test_y_corridor, test_y_shadow)
        },
        no_shrink,
        |&(x, y, w, h, mx, my, pill_w, test_x_frac, test_y_corridor, test_y_shadow)| {
            // 1. B49: Dual-window click-through overlap isolation
            let win_w = pill_w + 2.0 * MINI_PAD_X;
            let px = MINI_PAD_X + pill_w * test_x_frac;
            // When queue is open Up, top seek/volume corridor on mini-player MUST be click-through!
            prop_check!(
                !wm_pb::point_in_pill_interactive_zone(px, test_y_corridor, win_w, true, true),
                "B49: top corridor blocked queue clicks when queue_open && Up at y={test_y_corridor}"
            );
            // Bottom shadow strip on mini-queue MUST be strictly click-through!
            prop_check!(
                !wm_pb::point_in_queue_card(MINI_QUEUE_PAD_X + pill_w * test_x_frac, test_y_shadow, win_w),
                "B49: queue bottom shadow blocked pill top at y={test_y_shadow}"
            );
            // Center of pill & queue card MUST remain interactive
            prop_check!(wm_pb::point_in_pill_interactive_zone(
                px,
                MINI_PAD_TOP + MINI_PILL_HEIGHT * 0.5,
                win_w,
                true,
                true
            ));
            prop_check!(wm_pb::point_in_queue_card(
                MINI_QUEUE_PAD_X + pill_w * 0.5,
                MINI_QUEUE_PAD_TOP + MINI_QUEUE_PANEL_HEIGHT * 0.5,
                win_w
            ));
            let _ = MINI_WINDOW_HEIGHT;

            // 2. B49: Moved capture preserves saved mini_width
            let init_w = (pill_w.round() as u32).clamp(420, 760);
            let snap = wm_pb::test_moved_preserves_width(init_w, x, y)
                .ok_or("missing window snapshot")?;
            prop_eq!(snap, (Some(x), Some(y), Some(init_w)));

            // 3. BE-12 & B49: load_window_state validates main bounds & strips OOB mini coords
            let path = std::env::temp_dir().join(format!(
                "melodesk-prop-wm-{}-{}.json",
                std::process::id(),
                w
            ));
            let json = format!(
                r#"{{"x":{x},"y":{y},"width":{w},"height":{h},"maximized":false,"miniX":{mx},"miniY":{my}}}"#
            );
            std::fs::write(&path, &json).map_err(|e| e.to_string())?;
            let loaded = window_mode::load_window_state(&path);
            let _ = std::fs::remove_file(&path);
            let valid_main = window_mode::is_valid_window_bounds(w, h)
                && (-1_000_000..=1_000_000).contains(&x)
                && (-1_000_000..=1_000_000).contains(&y);
            prop_eq!(loaded.is_some(), valid_main, "load_window_state validity mismatch");
            if let Some(st) = loaded {
                let valid_mini = (-1_000_000..=1_000_000).contains(&mx)
                    && (-1_000_000..=1_000_000).contains(&my);
                if valid_mini {
                    prop_eq!(st.mini_x, Some(mx));
                    prop_eq!(st.mini_y, Some(my));
                } else {
                    prop_eq!(st.mini_x, None);
                    prop_eq!(st.mini_y, None);
                }
            }
            // Legacy JSON without mini fields always deserializes with None defaults
            let legacy: SavedWindowState = serde_json::from_str(&format!(
                r#"{{"x":0,"y":0,"width":{MIN_WINDOW_WIDTH},"height":{MIN_WINDOW_HEIGHT},"maximized":false}}"#
            ))
            .map_err(|e| e.to_string())?;
            prop_eq!(legacy.mini_x, None);
            prop_eq!(legacy.mini_width, None);
            Ok(())
        },
    );
}

// ============================================================================
// BE-13, BE-11 (Win32), B51: Suspend Generation Guard State Machine & Tray Label Matcher
// ============================================================================

/// BE-13, BE-11, B51: `SuspendController` `is_inactive == minimized || hidden_in_tray` across all
/// transitions; stale `suspend_gen` / `queue_suspend_gen` never freeze WebView2 after concurrent wakeup;
/// `tray::is_tray_window_label` accepts strictly `"tray-menu"` and `"tray-menu-<digits>"`.
#[test]
fn prop_be13_be11_b51_suspend_generation_and_tray_labels() {
    forall(
        "be13_b51_suspend_state_machine",
        300,
        |rng| {
            let n = rng.range_usize(1, 32);
            (0..n).map(|_| rng.range_u8(0, 10)).collect::<Vec<u8>>()
        },
        no_shrink,
        |ops| {
            suspend_pb::run_suspend_state_machine(ops)?;
            wm_pb::test_queue_suspend_gen_and_raii(ops)?;
            Ok(())
        },
    );
    wm_pb::test_atomic_flag_guard_unwind_safety().expect("BE-11 unwind safety failed");

    forall_shrink(
        "b51_tray_window_label",
        500,
        |rng| match rng.range_usize(0, 5) {
            0 => "tray-menu".to_string(),
            1 => format!("tray-menu-{}", rng.range_u64(0, 99_999)),
            2 => format!("tray-menu-{}", rng.alnum_str(1, 8)),
            3 => format!("tray-menu_{}", rng.range_u64(0, 100)),
            _ => rng.ascii_str(24),
        },
        |label| {
            let expected = label == "tray-menu"
                || label
                    .strip_prefix("tray-menu-")
                    .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()));
            prop_eq!(tray::is_tray_window_label(label), expected);
            Ok(())
        },
    );
}

// ============================================================================
// BE-15, A3, B50: Taskbar Image Resampling, Reference Parity, Iconic Cap, Letterbox Crop,
// Window Title, Toolbar Icons & Win11 Backdrop Scale / `QUEUE_EPOCH`
// ============================================================================

/// Reference unoptimized box/bilinear BGRA resampler (exact pre-Wave-2A baseline oracle for A3 parity).
fn reference_resample_bgra(src: &[u8], sw: usize, sh: usize, dw: usize, dh: usize) -> Vec<u8> {
    let mut dst = vec![0u8; dw * dh * 4];
    if sw == dw && sh == dh {
        for (d, s) in dst.as_chunks_mut::<4>().0.iter_mut().zip(src.as_chunks::<4>().0) {
            d[0] = s[0];
            d[1] = s[1];
            d[2] = s[2];
            d[3] = 255;
        }
        return dst;
    }
    let scale_x = sw as f32 / dw as f32;
    let scale_y = sh as f32 / dh as f32;
    if scale_x > 1.25 || scale_y > 1.25 {
        // Exact unoptimized 2D u64 box average matching the pre-Wave-2A baseline
        for dy in 0..dh {
            let y0 = (((dy as f32) * scale_y).floor() as usize).min(sh - 1);
            let y1 = ((((dy + 1) as f32) * scale_y).ceil() as usize)
                .min(sh)
                .max(y0 + 1);
            for dx in 0..dw {
                let x0 = (((dx as f32) * scale_x).floor() as usize).min(sw - 1);
                let x1 = ((((dx + 1) as f32) * scale_x).ceil() as usize)
                    .min(sw)
                    .max(x0 + 1);
                let mut sums = [0u64; 3];
                let count = ((y1 - y0) * (x1 - x0)) as u64;
                for y in y0..y1 {
                    for x in x0..x1 {
                        let i = (y * sw + x) * 4;
                        sums[0] += u64::from(src[i]);
                        sums[1] += u64::from(src[i + 1]);
                        sums[2] += u64::from(src[i + 2]);
                    }
                }
                let o = (dy * dw + dx) * 4;
                dst[o] = (sums[0] / count) as u8;
                dst[o + 1] = (sums[1] / count) as u8;
                dst[o + 2] = (sums[2] / count) as u8;
                dst[o + 3] = 255;
            }
        }
    } else {
        // Floating-point bilinear reference for upscaling / mild downscaling (<= 1.25x)
        let sx_f64 = f64::from(scale_x);
        let sy_f64 = f64::from(scale_y);
        for dy in 0..dh {
            let fy = ((dy as f64 + 0.5) * sy_f64 - 0.5).clamp(0.0, (sh - 1) as f64);
            let y0 = fy.floor() as usize;
            let y1 = (y0 + 1).min(sh - 1);
            let wy = fy - y0 as f64;
            for dx in 0..dw {
                let fx = ((dx as f64 + 0.5) * sx_f64 - 0.5).clamp(0.0, (sw - 1) as f64);
                let x0 = fx.floor() as usize;
                let x1 = (x0 + 1).min(sw - 1);
                let wx = fx - x0 as f64;
                let p00 = (y0 * sw + x0) * 4;
                let p10 = (y0 * sw + x1) * 4;
                let p01 = (y1 * sw + x0) * 4;
                let p11 = (y1 * sw + x1) * 4;
                let o = (dy * dw + dx) * 4;
                for c in 0..3 {
                    let top = f64::from(src[p00 + c]) * (1.0 - wx) + f64::from(src[p10 + c]) * wx;
                    let bot = f64::from(src[p01 + c]) * (1.0 - wx) + f64::from(src[p11 + c]) * wx;
                    dst[o + c] = (top * (1.0 - wy) + bot * wy).round().clamp(0.0, 255.0) as u8;
                }
                dst[o + 3] = 255;
            }
        }
    }
    dst
}

/// BE-15, A3, B50: `resample_bgra_opaque` matches baseline oracle within `<= 1/255` (exact `0/255`
/// on downscale) and uses `u64` sums (no overflow even at `4200x4200 -> 1x1`); `fit_dimensions`
/// preserves aspect in `[1, max]`; `crop_letterboxed_thumbnail` preserves squares and crops 4:3 bars;
/// `format_window_title`, `compose_album_art_card` (capped at `MAX_ICONIC_DIM`), and `rounded_rect_sdf`
/// hold across randomized inputs; `mini_backdrop` validates `f32` scale and bumps `QUEUE_EPOCH`.
#[test]
fn prop_be15_a3_b50_taskbar_rasterizer_parity_iconic_cap_and_backdrop() {
    forall(
        "be15_a3_b50_taskbar",
        250,
        |rng| {
            let sw = rng.range_u32(1, 64);
            let sh = rng.range_u32(1, 64);
            let dw = rng.range_u32(1, 80);
            let dh = rng.range_u32(1, 80);
            let mut bgra = vec![0u8; (sw * sh * 4) as usize];
            for px in bgra.as_chunks_mut::<4>().0 {
                px[0] = rng.range_u8(0, 255);
                px[1] = rng.range_u8(0, 255);
                px[2] = rng.range_u8(0, 255);
                px[3] = 255;
            }
            let fit_sw = rng.range_u32(1, 4096);
            let fit_sh = rng.range_u32(1, 4096);
            let fit_mw = rng.range_u32(1, 1024);
            let fit_mh = rng.range_u32(1, 1024);
            let title = rng.unicode_str(18);
            let artist = rng.unicode_str(18);
            let scale = rng.dpi_scale();
            (sw, sh, dw, dh, bgra, fit_sw, fit_sh, fit_mw, fit_mh, title, artist, scale)
        },
        no_shrink,
        |(sw, sh, dw, dh, bgra, fit_sw, fit_sh, fit_mw, fit_mh, title, artist, scale)| {
            // 1. A3 & BE-15: Cold resample parity vs reference oracle (<= 1/255, exact 0/255 on downscale)
            let got = taskbar_pb::resample_bgra_opaque(*sw, *sh, bgra.clone(), *dw, *dh);
            let expected =
                reference_resample_bgra(bgra, *sw as usize, *sh as usize, *dw as usize, *dh as usize);
            prop_eq!(got.len(), (*dw as usize) * (*dh as usize) * 4);
            let is_downscale = (*sw as f32 / *dw as f32) > 1.25 || (*sh as f32 / *dh as f32) > 1.25;
            let max_tol: i32 = if is_downscale || (*sw == *dw && *sh == *dh) { 0 } else { 1 };
            for (i, (&a, &b)) in got.iter().zip(expected.iter()).enumerate() {
                if i % 4 == 3 {
                    prop_eq!(a, 255, "BE-15: output pixel not opaque");
                } else {
                    let diff = (i32::from(a) - i32::from(b)).abs();
                    prop_check!(
                        diff <= max_tol,
                        "A3 parity mismatch at ({sw}x{sh} -> {dw}x{dh}) byte {i}: got={a}, ref={b}, diff={diff}"
                    );
                }
            }

            // 2. B50: fit_dimensions always in [1, max]
            let (fw, fh) = taskbar_pb::fit_dimensions(*fit_sw, *fit_sh, *fit_mw, *fit_mh);
            prop_check!(fw >= 1 && fw <= *fit_mw && fh >= 1 && fh <= *fit_mh);

            // 3. B50: crop_letterboxed_thumbnail NEVER alters square cover art regardless of pixel darkness
            let sq = (*sw).max(16);
            let sq_buf = vec![0u8; (sq * sq * 4) as usize]; // even solid black!
            let (cw, ch, _) = taskbar_pb::crop_letterboxed_bgra(sq, sq, sq_buf);
            prop_eq!((cw, ch), (sq, sq), "B50: square album cover was cropped!");

            // And 4:3 image with black top/bottom bars IS cropped to ~16:9 content height
            let (w43, h43) = (64u32, 48u32);
            let mut lb = vec![0u8; (w43 * h43 * 4) as usize];
            for y in 0..h43 {
                for x in 0..w43 {
                    let i = ((y * w43 + x) * 4) as usize;
                    let bright = if (6..42).contains(&y) { 200u8 } else { 0u8 };
                    lb[i] = bright;
                    lb[i + 1] = bright;
                    lb[i + 2] = bright;
                    lb[i + 3] = 255;
                }
            }
            let (lw, lh, _) = taskbar_pb::crop_letterboxed_bgra(w43, h43, lb);
            prop_eq!(lw, w43);
            prop_check!(lh < h43 && lh >= 34, "B50: 4:3 letterbox bars not stripped (got h={lh})");

            // 4. B50: format_window_title invariants
            let formatted = taskbar::format_window_title(title, artist);
            let t = title.trim();
            let a = artist.trim();
            if t.is_empty() && a.is_empty() {
                prop_eq!(formatted, "MeloDesk");
            } else if !t.is_empty() && !a.is_empty() {
                prop_eq!(formatted, format!("{t} - {a}"));
            } else if !t.is_empty() {
                prop_eq!(formatted, t);
            } else {
                prop_eq!(formatted, a);
            }

            // 5. B50: compose_album_art_card produces exact opaque w*h*4 bytes & respects MAX_ICONIC_DIM
            let (aw, ah, card) = taskbar_pb::compose_album_art_card(*sw, *sh, bgra.clone(), *dw, *dh);
            prop_eq!((aw, ah), (*dw, *dh));
            prop_eq!(card.len(), (*dw as usize) * (*dh as usize) * 4);
            prop_check!(card.as_chunks::<4>().0.iter().all(|p| p[3] == 255));

            // 6. A3: corner-only sqrt rounded_rect_sdf matches exact hypot within 1e-4
            let px = (*dw as f32) * 0.13;
            let py = (*dh as f32) * 0.27;
            let w_f = (*dw as f32).max(10.0);
            let h_f = (*dh as f32).max(10.0);
            let r_f = 4.0f32.min(w_f * 0.5).min(h_f * 0.5);
            let fast = taskbar_pb::rounded_rect_sdf(px, py, w_f, h_f, r_f);
            let qx = (px - w_f * 0.5).abs() - (w_f * 0.5 - r_f);
            let qy = (py - h_f * 0.5).abs() - (h_f * 0.5 - r_f);
            let exact = qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - r_f;
            prop_check!((fast - exact).abs() < 1e-4, "SDF mismatch: fast={fast} exact={exact}");

            // 7. BE-15: sanitize_scale & sanitize_scale_f32 ALWAYS return finite value in [0.25, 16.0]
            let s64 = suspend::sanitize_scale(*scale);
            prop_check!(s64.is_finite() && (0.25..=16.0).contains(&s64));
            #[cfg(windows)]
            {
                let s32 = suspend::sanitize_scale_f32(*scale);
                prop_check!(s32.is_finite() && (0.25..=16.0).contains(&s32));
            }
            Ok(())
        },
    );

    // BE-15 exact counterexamples:
    // (1) u64 box-filter accumulator does NOT overflow at 4200x4200 -> 1x1 white!
    let huge_white = vec![255u8; 4200 * 4200 * 4];
    let one_px = taskbar_pb::resample_bgra_opaque(4200, 4200, huge_white, 1, 1);
    assert_eq!(one_px, vec![255, 255, 255, 255], "BE-15: u64 sum overflowed on 4200x4200 -> 1x1");

    // (2) MAX_ICONIC_DIM caps bogus 65535x65535 iconic thumbnail requests (prevents 17 GiB OOM)
    let (cw, ch, fb) = taskbar_pb::compose_fallback_card(65_535, 65_535);
    assert_eq!((cw, ch), (taskbar_pb::MAX_ICONIC_DIM, taskbar_pb::MAX_ICONIC_DIM));
    assert_eq!(fb.len(), (taskbar_pb::MAX_ICONIC_DIM as usize).pow(2) * 4);

    // (3) B50: light/dark toolbar glyph polarity opposite
    let dark_bar = taskbar_pb::rasterize_play_glyph(32, false);
    let light_bar = taskbar_pb::rasterize_play_glyph(32, true);
    let dark_ink = dark_bar.as_chunks::<4>().0.iter().find(|p| p[3] > 200).unwrap();
    let light_ink = light_bar.as_chunks::<4>().0.iter().find(|p| p[3] > 200).unwrap();
    assert!(dark_ink[0] > 180 && light_ink[0] < 80, "B50: toolbar icon ink polarity inverted");

    // (4) BE-15: Win11 mini_backdrop QUEUE_EPOCH & BACKDROP_EPOCH advance monotonically on detach
    #[cfg(windows)]
    {
        let q0 = crate::mini_backdrop::queue_epoch_for_test();
        crate::mini_backdrop::detach_queue_on_ui_thread();
        assert_eq!(crate::mini_backdrop::queue_epoch_for_test(), q0.wrapping_add(1));
        let b0 = crate::mini_backdrop::backdrop_epoch_for_test();
        crate::mini_backdrop::detach_all_on_ui_thread();
        assert_eq!(crate::mini_backdrop::backdrop_epoch_for_test(), b0.wrapping_add(1));
        assert_eq!(crate::mini_backdrop::queue_epoch_for_test(), q0.wrapping_add(2));
    }
}
