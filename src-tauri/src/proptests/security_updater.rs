//! Property-based tests for Security, SSRF, Auth/DPAPI, Bounded HTTP, InnerTube & Updater.
//!
//! Coverage:
//! - Historical bugs: B12, B13, B14, B15, B16, B18, B19, B20, B42
//! - Formal invariants: BE-08, BE-10, A7 (persisted profile)
//! - Note: `main.rs` `--wait-pid` property test (B19/B48) lives directly in `src-tauri/src/main.rs`.

use super::harness::{forall, forall_async, forall_shrink, no_shrink, prop_check, prop_eq};
use crate::account::{prop_bridge as acct_pb, AccountManager};
use crate::audio::{self, cipher, prop_bridge as audio_pb, smtc};
use crate::cache::LookupCache;
use crate::db::Database;
use crate::innertube::{self, prop_bridge as yt_pb};
use crate::prop_bridge as lib_pb;
use crate::suspend;
use crate::updater::{self, prop_bridge as upd_pb};
use sha1::{Digest as _, Sha1};
use sha2::Sha256;
use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering as AtomicOrdering};
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

// ============================================================================
// BE-08 & B15: SSRF IPv4/IPv6-transition, Redirects, Cookie Origins, External URLs & Allowlists
// ============================================================================

/// BE-08 & B15: `is_blocked_ipv4` / `is_blocked_ipv6` block every loopback, private, link-local,
/// CGNAT, RFC 6890 `192.0.0.0/24`, IPv4-mapped, IPv4-compatible, RFC 2765 IPv4-translated,
/// NAT64 (`64:ff9b::/96` & `64:ff9b:1::/48`), 6to4 (`2002::/16`), Discard, Teredo, ORCHID,
/// ULA, and multicast IP, while allowing genuine public IPs.
#[test]
fn prop_be08_b15_ssrf_ip_and_redirect_filter() {
    forall(
        "be08_b15_ssrf_ip_redirect",
        600,
        |rng| {
            let bad_v4 = rng.ipv4_blocked();
            let pub_v4 = rng.ipv4_public();
            let bad_v6 = rng.ipv6_blocked();
            let pub_v6 = rng.ipv6_public();
            let bad_port = rng.range_u16(1, 65535);
            let single_label = rng.alnum_str(3, 14);
            let adv_url = rng.adversarial_url();
            (bad_v4, pub_v4, bad_v6, pub_v6, bad_port, single_label, adv_url)
        },
        no_shrink,
        |(bad_v4, pub_v4, bad_v6, pub_v6, bad_port, single_label, adv_url)| {
            prop_check!(lib_pb::is_blocked_ipv4(*bad_v4), "blocked IPv4 allowed: {bad_v4}");
            prop_check!(!lib_pb::is_blocked_ipv4(*pub_v4), "public IPv4 blocked: {pub_v4}");
            prop_check!(lib_pb::is_blocked_ipv6(*bad_v6), "blocked IPv6 allowed: {bad_v6}");
            prop_check!(!lib_pb::is_blocked_ipv6(*pub_v6), "public IPv6 blocked: {pub_v6}");

            // Blocked IP URLs must never pass redirect filter
            let u_bad_v4 = url::Url::parse(&format!("https://{bad_v4}/")).unwrap();
            let u_bad_v6 = url::Url::parse(&format!("https://[{bad_v6}]/")).unwrap();
            prop_check!(!crate::is_allowed_redirect_target(&u_bad_v4));
            prop_check!(!crate::is_allowed_redirect_target(&u_bad_v6));

            // Public IP URLs pass ONLY on default HTTPS port 443 with no userinfo
            let u_pub_v4 = url::Url::parse(&format!("https://{pub_v4}/path")).unwrap();
            let u_pub_v6 = url::Url::parse(&format!("https://[{pub_v6}]/path")).unwrap();
            prop_check!(crate::is_allowed_redirect_target(&u_pub_v4));
            prop_check!(crate::is_allowed_redirect_target(&u_pub_v6));

            // Non-443 ports blocked (BE-08)
            if *bad_port != 443 {
                let u_port = url::Url::parse(&format!("https://{pub_v4}:{bad_port}/")).unwrap();
                prop_check!(
                    !crate::is_allowed_redirect_target(&u_port),
                    "non-443 port {bad_port} allowed"
                );
            }

            // Single-label intranet host & home.arpa & .local & .internal & leading/double dots blocked
            for forbidden in [
                format!("https://{single_label}/"),
                "https://home.arpa/".to_string(),
                format!("https://{single_label}.home.arpa/"),
                format!("https://{single_label}.local/"),
                format!("https://{single_label}.internal/"),
                format!("https://{single_label}.localhost/"),
                "https://.example.com/".to_string(),
                "https://a..example.com/".to_string(),
                format!("https://user:pass@{pub_v4}/"),
                format!("http://{pub_v4}/"),
            ] {
                if let Ok(u) = url::Url::parse(&forbidden) {
                    prop_check!(
                        !crate::is_allowed_redirect_target(&u),
                        "forbidden redirect target allowed: {forbidden}"
                    );
                }
            }

            // Adversarial URL fuzz must never panic on any allowlist
            if let Ok(u) = url::Url::parse(adv_url) {
                let _ = crate::is_allowed_redirect_target(&u);
                let _ = innertube::is_trusted_cookie_origin(&u);
                let _ = audio_pb::is_allowed_tracking_url(&u);
            }
            let _ = suspend::is_safe_external_url(adv_url);
            let _ = acct_pb::allowed_navigation(adv_url);
            let _ = audio::is_allowed_stream_url(adv_url);
            let _ = smtc::is_allowed_thumbnail_url(adv_url);
            let _ = cipher::resolve_and_validate_base_js_url(adv_url);
            Ok(())
        },
    );
}

/// BE-08 & B15: `is_trusted_cookie_origin`, `is_safe_external_url`, `allowed_navigation`,
/// `is_allowed_app_navigation_for`, `clean_ytcfg_field`, and audio URL allowlists enforce strict origins.
#[test]
fn prop_be08_b15_cookie_origin_external_nav_ytcfg_and_audio_allowlists() {
    forall(
        "be08_b15_allowlists_and_ytcfg",
        500,
        |rng| {
            let label = rng.alnum_str(2, 12).to_ascii_lowercase();
            let port = rng.range_u16(1, 65535);
            let ctrl = *rng.choose(&['\0', '\r', '\n', '\x1b', '\x7f']);
            let text = rng.unicode_str(20);
            let pub_v4 = rng.ipv4_public();
            (label, port, ctrl, text, pub_v4)
        },
        no_shrink,
        |(label, port, ctrl, text, pub_v4)| {
            // 1. is_trusted_cookie_origin: exact youtube.com / google.com & subdomains over HTTPS:443 only
            let good_yt = url::Url::parse(&format!("https://{label}.youtube.com/")).unwrap();
            let good_g = url::Url::parse(&format!("https://{label}.google.com/")).unwrap();
            prop_check!(innertube::is_trusted_cookie_origin(&good_yt));
            prop_check!(innertube::is_trusted_cookie_origin(&good_g));

            for bad in [
                format!("http://{label}.youtube.com/"),
                format!("https://{label}-youtube.com/"),
                "https://.youtube.com/".to_string(),
                format!("https://{label}..youtube.com/"),
                "https://youtube.com../".to_string(),
                format!("https://user@{label}.youtube.com/"),
                format!("https://{pub_v4}/"),
            ] {
                if let Ok(u) = url::Url::parse(&bad) {
                    prop_check!(
                        !innertube::is_trusted_cookie_origin(&u),
                        "trusted cookie origin accepted malformed URL: {bad}"
                    );
                }
            }
            if *port != 443 {
                let bad_port =
                    url::Url::parse(&format!("https://music.youtube.com:{port}/")).unwrap();
                prop_check!(!innertube::is_trusted_cookie_origin(&bad_port));
            }

            // 2. is_safe_external_url: blocks backslash, dot-segments, %00, non-443, foreign repos
            let good_repo = format!("https://github.com/maynut02/MeloDesk/releases/tag/{label}");
            prop_check!(suspend::is_safe_external_url(&good_repo).is_some());
            for bad_ext in [
                format!("https://github.com/maynut02/MeloDesk/../{label}"),
                format!("https://github.com/maynut02/MeloDesk\\..\\{label}"),
                format!("https://github.com/maynut02/MeloDesk/%00/{label}"),
                format!("https://github.com/{label}/MeloDesk"),
                "https://evil-github.com/maynut02/MeloDesk".to_string(),
                "https://github.com:8443/maynut02/MeloDesk".to_string(),
                format!("file:///C:/Windows/System32/{label}"),
                format!("javascript:alert({label})"),
                format!("https://github.com/maynut02/MeloDesk{ctrl}"),
            ] {
                prop_eq!(
                    suspend::is_safe_external_url(&bad_ext),
                    None,
                    "is_safe_external_url accepted forbidden URL: {bad_ext:?}"
                );
            }

            // 3. clean_ytcfg_field rejects any control char and trims clean strings
            let poisoned = format!("abc{ctrl}def");
            prop_eq!(yt_pb::clean_ytcfg_field(Some(poisoned)), None);
            let cleaned = yt_pb::clean_ytcfg_field(Some(text.clone()));
            if text.chars().any(char::is_control) || text.trim().is_empty() {
                prop_eq!(cleaned, None);
            } else {
                let c = cleaned.ok_or("valid ytcfg string rejected")?;
                prop_check!(!c.chars().any(char::is_control));
                prop_eq!(c, text.trim());
            }

            // 4. App navigation allowlist (release vs debug)
            let tauri_ok = url::Url::parse("http://tauri.localhost/index.html").unwrap();
            let dev_5173 = url::Url::parse("http://127.0.0.1:5173/").unwrap();
            let evil_user = url::Url::parse("http://u:p@tauri.localhost/").unwrap();
            prop_check!(lib_pb::is_allowed_app_navigation_for(&tauri_ok, false));
            prop_check!(lib_pb::is_allowed_app_navigation_for(&tauri_ok, true));
            prop_check!(!lib_pb::is_allowed_app_navigation_for(&dev_5173, false));
            prop_check!(lib_pb::is_allowed_app_navigation_for(&dev_5173, true));
            prop_check!(!lib_pb::is_allowed_app_navigation_for(&evil_user, true));

            // 5. Audio stream / base.js / thumbnail / tracking URL allowlists
            prop_check!(audio::is_allowed_stream_url(&format!(
                "https://{label}.googlevideo.com/videoplayback"
            )));
            prop_check!(!audio::is_allowed_stream_url(&format!(
                "http://{label}.googlevideo.com/videoplayback"
            )));
            prop_check!(!audio::is_allowed_stream_url(&format!(
                "https://user:pass@{label}.googlevideo.com/videoplayback"
            )));
            prop_check!(!audio::is_allowed_stream_url(&format!(
                "https://{label}-googlevideo.com/videoplayback"
            )));
            prop_check!(smtc::is_allowed_thumbnail_url(&format!(
                "https://{label}.googleusercontent.com/img.jpg"
            )));
            prop_check!(!smtc::is_allowed_thumbnail_url("file:///C:/secret.png"));
            prop_check!(
                cipher::resolve_and_validate_base_js_url(&format!("/s/player/{label}/base.js"))
                    .is_some()
            );
            prop_check!(
                cipher::resolve_and_validate_base_js_url(&format!("https://evil.com/{label}/base.js"))
                    .is_none()
            );
            Ok(())
        },
    );
}

// ============================================================================
// B12, B13, B14, A7: AccountManager, DPAPI MDK1, Session Gen TOCTOU & Cookie Exact Match
// ============================================================================

/// B14: `extract_cookie_str` matches ONLY exact cookie names (never prefix/suffix decoys).
#[test]
fn prop_b14_extract_cookie_str_exact_match_no_suffix_confusion() {
    forall_shrink(
        "b14_extract_cookie_str",
        500,
        |rng| {
            let real_val = rng.token_str(8, 24);
            let decoy1 = rng.token_str(8, 24);
            let decoy2 = rng.token_str(8, 24);
            let include_real = rng.gen_bool();
            (real_val, decoy1, decoy2, include_real)
        },
        |(real_val, decoy1, decoy2, include_real)| {
            let mut parts = vec![
                format!("X_SAPISID={decoy1}"),
                format!("SAPISID_SUFFIX={decoy2}"),
                format!("__Secure-3PAPISID={decoy1}"),
            ];
            if *include_real {
                parts.insert(1, format!("SAPISID={real_val}"));
            }
            let header = parts.join("; ");
            let got = acct_pb::extract_cookie_str(&header, "SAPISID");
            if *include_real {
                prop_eq!(got, Some(real_val.as_str()));
            } else {
                prop_eq!(got, None);
            }
            Ok(())
        },
    );
}

/// B12, B13, B14, A7: DPAPI `MDK1` roundtrip & fail-closed on bit-flip/truncation, logout
/// `session_generation` TOCTOU guard, `replace_cookies` event/write deduplication, and
/// persisted profile cold-start seeding.
#[test]
fn prop_b12_b13_b14_a7_dpapi_fail_closed_session_gen_and_persisted_profile() {
    forall(
        "b12_b13_b14_a7_account_security",
        30,
        |rng| {
            let mut cookies = BTreeMap::new();
            let sapisid = rng.token_str(16, 32);
            cookies.insert("SAPISID".to_string(), sapisid.clone());
            cookies.insert("HSID".to_string(), rng.token_str(12, 24));
            let flip_byte_idx = rng.range_usize(4, 32);
            let email = format!("{}@example.com", rng.alnum_str(3, 10));
            let name = format!("User {}", rng.unicode_str(8).replace('\0', ""));
            (cookies, sapisid, flip_byte_idx, email, name)
        },
        no_shrink,
        |(cookies, sapisid, flip_byte_idx, email, name)| {
            let dir = std::env::temp_dir().join(format!(
                "melodesk-prop-acct-{}-{}",
                std::process::id(),
                sapisid
            ));
            let _ = std::fs::remove_dir_all(&dir);

            // B12: DPAPI protect failure MUST fail closed (never plaintext fallback)
            #[cfg(windows)]
            {
                let err = acct_pb::encode_persisted_cookies_with(cookies, |_| None);
                prop_check!(err.is_err(), "DPAPI failure must fail closed");

                // Save via real Windows DPAPI -> MDK1 prefix, no raw secret substring, exact roundtrip
                acct_pb::save_persisted_cookies_locked(&dir, cookies).map_err(|e| e.to_string())?;
                let path = dir.join("account_cookies.dat");
                let raw = std::fs::read(&path).map_err(|e| e.to_string())?;
                prop_check!(raw.starts_with(acct_pb::COOKIE_BLOB_MAGIC));
                prop_check!(
                    !raw.windows(sapisid.len()).any(|w| w == sapisid.as_bytes()),
                    "ciphertext leaked raw SAPISID"
                );
                let loaded = acct_pb::load_persisted_cookies(&dir, false)
                    .ok_or("valid MDK1 failed to decrypt")?;
                prop_eq!(&loaded, cookies);

                // Authenticated-integrity check on MDK1 blob:
                // 1) Flipping any byte in the ciphertext/HMAC tail MUST fail closed (None).
                let mut tail_tampered = raw.clone();
                let tail_start = tail_tampered.len().saturating_sub(48).max(4);
                let tail_idx = tail_start + (*flip_byte_idx % (tail_tampered.len() - tail_start));
                tail_tampered[tail_idx] ^= 0x01;
                std::fs::write(&path, &tail_tampered).map_err(|e| e.to_string())?;
                prop_eq!(acct_pb::load_persisted_cookies(&dir, false), None);

                // 2) Flipping ANY random byte in the blob MUST NEVER return forged/mutated cookies.
                let mut any_tampered = raw.clone();
                let any_idx = 4 + (*flip_byte_idx % (any_tampered.len() - 4));
                any_tampered[any_idx] ^= 0x01;
                std::fs::write(&path, &any_tampered).map_err(|e| e.to_string())?;
                if let Some(got) = acct_pb::load_persisted_cookies(&dir, false) {
                    prop_eq!(&got, cookies, "DPAPI tamper returned forged cookies");
                }

                // 3) Forged MDK1 + plaintext JSON MUST fail closed (never fall back to plaintext).
                let mut forged = acct_pb::COOKIE_BLOB_MAGIC.to_vec();
                forged.extend_from_slice(br#"{"SAPISID":"forged"}"#);
                std::fs::write(&path, &forged).map_err(|e| e.to_string())?;
                prop_eq!(acct_pb::load_persisted_cookies(&dir, false), None);

                // 4) Truncated MDK1 blob MUST fail closed (None).
                std::fs::write(&path, &raw[..raw.len().min(10)]).map_err(|e| e.to_string())?;
                prop_eq!(acct_pb::load_persisted_cookies(&dir, false), None);
                let _ = std::fs::remove_file(&path);
            }

            // B13, B14, A7: AccountManager replace_cookies dedup + session_gen TOCTOU + persisted profile
            let db = Arc::new(Database::open_in_memory().map_err(|e| e.to_string())?);
            let cache = Arc::new(LookupCache::new(db));
            let acct = AccountManager::new(dir.clone());
            acct.attach_cache(Arc::clone(&cache));
            let emits = Arc::new(AtomicUsize::new(0));
            let e_cnt = Arc::clone(&emits);
            acct.set_callbacks(
                Arc::new(move |_| {
                    e_cnt.fetch_add(1, AtomicOrdering::SeqCst);
                }),
                Arc::new(|| {}),
            );

            acct_pb::replace_cookies(&acct, cookies.clone());
            let emits_after_1 = emits.load(AtomicOrdering::SeqCst);
            // B14: identical map produces 0 extra events
            acct_pb::replace_cookies(&acct, cookies.clone());
            prop_eq!(emits.load(AtomicOrdering::SeqCst), emits_after_1);

            let gen1 = acct.session_generation();
            // A7: set_cached_profile returns true on first set, false on duplicate unchanged profile
            prop_check!(acct.set_cached_profile(gen1, Some(email.clone()), Some(name.clone())));
            prop_check!(!acct.set_cached_profile(gen1, Some(email.clone()), Some(name.clone())));

            // B13: logout bumps session_gen; stale persist & stale profile attach MUST be rejected!
            acct_pb::simulate_disconnect(&acct);
            prop_check!(!acct.is_connected());
            prop_check!(acct.session_generation() > gen1);
            prop_check!(!acct_pb::persist_if_generation(&acct, gen1, cookies));
            prop_check!(!acct.set_cached_profile(gen1, Some(email.clone()), Some(name.clone())));
            prop_check!(
                !dir.join("account_cookies.dat").exists(),
                "stale persist resurrected cookie file after logout"
            );
            let st = acct.status();
            prop_check!(!st.connected && st.email.is_none() && st.name.is_none());

            let _ = std::fs::remove_dir_all(&dir);
            Ok(())
        },
    );
}

// ============================================================================
// B16: Bounded HTTP Body Reader
// ============================================================================

/// B16: `read_bounded_bytes` returns exact payload when `total <= limit` under arbitrary chunk splits,
/// and ALWAYS returns `Err` when `total > limit` (even without `Content-Length` via chunked transfer).
#[tokio::test]
async fn prop_b16_read_bounded_bytes_enforces_exact_cap_across_chunks() {
    forall_async(
        "b16_read_bounded_bytes",
        25,
        |rng| {
            let limit = rng.range_usize(16, 256);
            let over = rng.gen_bool();
            let total = if over {
                limit + rng.range_usize(1, 128)
            } else {
                rng.range_usize(0, limit + 1)
            };
            let body: Vec<u8> = (0..total).map(|_| rng.range_u8(0, 255)).collect();
            let chunk_sz = rng.range_usize(1, 37);
            (limit, body, chunk_sz, over)
        },
        no_shrink,
        |(limit, body, chunk_sz, over)| {
            let limit = *limit;
            let body = body.clone();
            let chunk_sz = *chunk_sz;
            let over = *over;
            async move {
                let listener = TcpListener::bind("127.0.0.1:0")
                    .await
                    .map_err(|e| e.to_string())?;
                let addr = listener.local_addr().map_err(|e| e.to_string())?;
                let body_srv = body.clone();
                let srv = tokio::spawn(async move {
                    if let Ok((mut sock, _)) = listener.accept().await {
                        let mut req = [0u8; 1024];
                        let _ = sock.read(&mut req).await;
                        let _ = sock
                            .write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n")
                            .await;
                        for piece in body_srv.chunks(chunk_sz) {
                            let hdr = format!("{:x}\r\n", piece.len());
                            if sock.write_all(hdr.as_bytes()).await.is_err()
                                || sock.write_all(piece).await.is_err()
                                || sock.write_all(b"\r\n").await.is_err()
                            {
                                return;
                            }
                        }
                        let _ = sock.write_all(b"0\r\n\r\n").await;
                    }
                });

                let client = reqwest::Client::new();
                let resp = client
                    .get(format!("http://{addr}/"))
                    .send()
                    .await
                    .map_err(|e| e.to_string())?;
                let res = crate::read_bounded_bytes(resp, limit).await;
                srv.abort();
                if over {
                    prop_check!(res.is_err(), "body of {} bytes exceeded limit {limit} but succeeded", body.len());
                } else {
                    let got = res.map_err(|e| format!("valid body rejected: {e}"))?;
                    prop_eq!(got, body);
                }
                Ok(())
            }
        },
    )
    .await;
}

// ============================================================================
// B20 & B42: WebView args idempotence, hashed ytcfg key, UTF-8 truncation, SAPISIDHASH
// ============================================================================

/// B20: `merge_webview_browser_args` inserts `--ui-disable-partial-swap` as a whole token
/// exactly once, preserves all existing tokens in order, and is idempotent.
#[test]
fn prop_b20_merge_webview_browser_args_exact_once_and_idempotent() {
    forall_shrink(
        "b20_merge_webview_args",
        500,
        |rng| {
            let n = rng.range_usize(0, 6);
            let mut toks = Vec::with_capacity(n);
            for _ in 0..n {
                let tok = match rng.range_usize(0, 4) {
                    0 => "--ui-disable-partial-swap".to_string(),
                    1 => "--ui-disable-partial-swap=0".to_string(), // prefix decoy, not whole token!
                    _ => format!("--flag-{}", rng.alnum_str(1, 8)),
                };
                toks.push(tok);
            }
            // Also deduplicate duplicate copies of the exact flag in generated input so exact-once holds cleanly.
            let mut seen_flag = false;
            toks.retain(|t| {
                if t == "--ui-disable-partial-swap" {
                    if seen_flag {
                        return false;
                    }
                    seen_flag = true;
                }
                true
            });
            toks.join("  ")
        },
        |raw| {
            let merged = lib_pb::merge_webview_browser_args(Some(raw));
            let count = merged
                .split_whitespace()
                .filter(|&t| t == "--ui-disable-partial-swap")
                .count();
            prop_eq!(count, 1, "expected flag exactly once in '{merged}'");
            // Idempotent
            prop_eq!(lib_pb::merge_webview_browser_args(Some(&merged)), merged);
            // Existing tokens preserved in order
            let orig_toks: Vec<&str> = raw.split_whitespace().collect();
            let merged_toks: Vec<&str> = merged.split_whitespace().collect();
            prop_check!(merged_toks.starts_with(&orig_toks));
            Ok(())
        },
    );
}

/// B42: `ytcfg_cache_key` never exposes raw `sapisid`; `truncate_utf8` never splits multibyte
/// UTF-8 chars; `append_sapisid_hash` matches SHA-1 spec bit-for-bit.
#[test]
fn prop_b42_ytcfg_key_truncate_utf8_and_sapisid_hash() {
    forall_shrink(
        "b42_innertube_helpers",
        500,
        |rng| {
            let sapisid = rng.token_str(8, 32);
            let text = rng.unicode_str(40);
            let max_bytes = rng.range_usize(0, 120);
            let ts = rng.range_u64(1_000_000_000, 2_000_000_000);
            (sapisid, text, max_bytes, ts)
        },
        |(sapisid, text, max_bytes, ts)| {
            // 1. Hashed ytcfg key determinism + non-leakage
            let k1 = yt_pb::ytcfg_cache_key(sapisid);
            let k2 = yt_pb::ytcfg_cache_key(sapisid);
            prop_eq!(k1, k2);
            prop_check!(k1.starts_with("ytcfg:v1:"));
            prop_check!(!k1.contains(sapisid.as_str()), "cache key leaked raw SAPISID");

            // 2. truncate_utf8 always returns valid prefix with len <= max_bytes and maximal valid boundary
            let cut = yt_pb::truncate_utf8(text, *max_bytes);
            prop_check!(cut.len() <= *max_bytes);
            prop_check!(text.starts_with(cut));
            if cut.len() < text.len() {
                let next_char = text[cut.len()..].chars().next().unwrap();
                prop_check!(
                    cut.len() + next_char.len_utf8() > *max_bytes,
                    "truncate_utf8 truncated shorter than maximal char boundary"
                );
            }

            // 3. SAPISIDHASH exact SHA-1 oracle
            let ts_str = ts.to_string();
            let origin = "https://music.youtube.com";
            let mut got = String::new();
            yt_pb::append_sapisid_hash(&mut got, "SAPISIDHASH", &ts_str, sapisid, origin);
            let mut hasher = Sha1::new();
            hasher.update(format!("{ts_str} {sapisid} {origin}").as_bytes());
            let expected = format!("SAPISIDHASH {ts_str}_{}", hex::encode(hasher.finalize()));
            prop_eq!(got, expected);
            Ok(())
        },
    );
}

// ============================================================================
// BE-10, B18, B19: Strict SemVer 2.0.0, Download URL Traversal, Tag/Filename Binding & SHA-256
// ============================================================================

/// BE-10 & B18: Strict SemVer 2.0.0 parsing (rejecting leading zeros & empty build dot-segments),
/// strict total order axioms, prerelease < release, build-metadata invariance, and `v`/`V` invariance.
#[test]
fn prop_be10_b18_semver_strict_validation_and_total_order() {
    forall(
        "be10_b18_semver",
        600,
        |rng| {
            let a = rng.semver_valid();
            let b = rng.semver_valid();
            let c = rng.semver_valid();
            let invalid = rng.semver_invalid();
            let maj = rng.range_u64(0, 50);
            let min = rng.range_u64(0, 50);
            let pat = rng.range_u64(0, 50);
            let b1 = rng.alnum_str(1, 8);
            let b2 = rng.alnum_str(1, 8);
            (a, b, c, invalid, maj, min, pat, b1, b2)
        },
        no_shrink,
        |(a, b, c, invalid, maj, min, pat, b1, b2)| {
            // Invalid SemVer 2.0.0 strings MUST fail closed
            prop_check!(
                !upd_pb::parse_semver_valid(invalid),
                "invalid SemVer accepted: '{invalid}'"
            );
            prop_check!(!updater::is_newer_version(a, invalid));
            prop_check!(!updater::is_newer_version(invalid, a));

            // Strict total order on valid semvers
            let ab = upd_pb::compare_semver(a, b).ok_or("valid semver failed parse")?;
            let ba = upd_pb::compare_semver(b, a).unwrap();
            let bc = upd_pb::compare_semver(b, c).unwrap();
            let ac = upd_pb::compare_semver(a, c).unwrap();
            prop_eq!(upd_pb::compare_semver(a, a), Some(Ordering::Equal));
            prop_eq!(ab, ba.reverse(), "antisymmetry violated for {a} vs {b}");
            if ab == Ordering::Less && bc == Ordering::Less {
                prop_eq!(ac, Ordering::Less, "transitivity violated for {a} < {b} < {c}");
            }
            if ab == Ordering::Equal && bc == Ordering::Equal {
                prop_eq!(ac, Ordering::Equal);
            }
            prop_eq!(updater::is_newer_version(a, b), ab == Ordering::Less);

            // Release strictly > prerelease; +build ignored; v/V prefix invariant
            let rel = format!("{maj}.{min}.{pat}");
            let pre = format!("{maj}.{min}.{pat}-rc.1");
            prop_check!(updater::is_newer_version(&pre, &rel));
            prop_check!(!updater::is_newer_version(&rel, &pre));
            prop_eq!(
                upd_pb::compare_semver(&format!("{rel}+{b1}"), &format!("{rel}+{b2}")),
                Some(Ordering::Equal)
            );
            prop_eq!(
                upd_pb::compare_semver(&format!("v{rel}"), &format!("V{rel}")),
                Some(Ordering::Equal)
            );
            Ok(())
        },
    );
}

/// BE-10 & B19: Updater download URL rejects traversal/backslash/percent-encoding/query/fragment,
/// `build_candidate` binds `<tag>` and `<filename>` strictly to `release.tag_name` & `asset.name`,
/// untrusted `html_url` falls back to `RELEASES_URL`, `parse_sha256_sums` + `constant_time_eq_32`
/// reject single-bit flips & conflicting duplicates, and `InstallFlagGuard` honors arm/disarm.
#[test]
fn prop_be10_b19_updater_url_binding_sha256_and_install_guard() {
    forall(
        "be10_b19_updater_integrity",
        500,
        |rng| {
            let tag = format!("v{}.{}.{}", rng.range_u64(1, 9), rng.range_u64(0, 9), rng.range_u64(0, 9));
            let wrong_tag = format!("v0.0.{}", rng.range_u64(1, 9));
            let file_bytes = rng.bytes(128);
            let flip_bit = rng.range_u8(0, 7);
            let flip_idx = rng.range_usize(0, 32);
            let disarm = rng.gen_bool();
            let bad_seg = rng.alnum_str(2, 8);
            (tag, wrong_tag, file_bytes, flip_bit, flip_idx, disarm, bad_seg)
        },
        no_shrink,
        |(tag, wrong_tag, file_bytes, flip_bit, flip_idx, disarm, bad_seg)| {
            // 1. Valid vs adversarial download URLs (BE-10)
            let exe = upd_pb::RELEASE_ASSET_NAME;
            let sums = upd_pb::SHA256SUMS_FILENAME;
            let good_exe_url =
                format!("https://github.com/maynut02/MeloDesk/releases/download/{tag}/{exe}");
            let good_sums_url =
                format!("https://github.com/maynut02/MeloDesk/releases/download/{tag}/{sums}");
            prop_eq!(
                upd_pb::parse_download_url_parts(&good_exe_url),
                Some((tag.as_str(), exe))
            );
            prop_check!(updater::is_valid_download_url(&good_exe_url));

            for bad_url in [
                format!("https://github.com/maynut02/MeloDesk/releases/download/{tag}\\..\\evil/{exe}"),
                format!("https://github.com/maynut02/MeloDesk/releases/download/{tag}%00/{exe}"),
                format!("https://github.com/maynut02/MeloDesk/releases/download/../{bad_seg}/{exe}"),
                format!("https://github.com/maynut02/MeloDesk/releases/download/{tag}/{exe}?x=1"),
                format!("https://github.com/maynut02/MeloDesk/releases/download/{tag}/{exe}#frag"),
                format!("http://github.com/maynut02/MeloDesk/releases/download/{tag}/{exe}"),
                format!("https://evil.com/maynut02/MeloDesk/releases/download/{tag}/{exe}"),
                format!("https://github.com/maynut02/MeloDesk/releases/download/{tag}/../{exe}"),
            ] {
                prop_check!(
                    !updater::is_valid_download_url(&bad_url),
                    "download URL allowlist accepted traversal/untrusted URL: {bad_url}"
                );
            }

            // 2. Tag & filename binding in build_candidate (BE-10)
            let mismatched_tag_url =
                format!("https://github.com/maynut02/MeloDesk/releases/download/{wrong_tag}/{exe}");
            let (res_mismatch, _, _) = upd_pb::build_candidate(
                "0.1.0",
                tag.clone(),
                Some("https://evil.example.com/phish".to_string()),
                vec![
                    (exe.to_string(), Some(100), mismatched_tag_url),
                    (sums.to_string(), Some(64), good_sums_url.clone()),
                ],
            );
            prop_check!(!res_mismatch.can_install, "cross-tag asset URL must not be installable");
            prop_eq!(res_mismatch.release_url, upd_pb::RELEASES_URL);

            let (res_good, a_url, s_url) = upd_pb::build_candidate(
                "0.1.0",
                tag.clone(),
                Some(format!("https://github.com/maynut02/MeloDesk/releases/tag/{tag}")),
                vec![
                    (exe.to_string(), Some(100), good_exe_url.clone()),
                    (sums.to_string(), Some(64), good_sums_url.clone()),
                ],
            );
            prop_check!(res_good.can_install);
            prop_eq!(a_url.as_deref(), Some(good_exe_url.as_str()));
            prop_eq!(s_url.as_deref(), Some(good_sums_url.as_str()));

            // Missing SHA256SUMS -> can_install == false
            let (res_no_sums, _, _) = upd_pb::build_candidate(
                "0.1.0",
                tag.clone(),
                None,
                vec![(exe.to_string(), Some(100), good_exe_url)],
            );
            prop_check!(!res_no_sums.can_install);

            // 3. SHA256SUMS parsing, constant-time equality, single-bit flip & conflicting duplicates
            let digest: [u8; 32] = Sha256::digest(file_bytes).into();
            let hex_hash = hex::encode(digest);
            let sums_txt = format!("{hex_hash}  *{exe}\n");
            prop_eq!(updater::parse_sha256_sums(&sums_txt, exe), Some(digest));

            let mut flipped = digest;
            flipped[*flip_idx] ^= 1u8 << *flip_bit;
            prop_check!(!updater::constant_time_eq_32(&digest, &flipped));
            prop_check!(updater::constant_time_eq_32(&digest, &digest));

            let conflict_txt = format!("{hex_hash}  {exe}\n{}  {exe}\n", hex::encode(flipped));
            prop_eq!(updater::parse_sha256_sums(&conflict_txt, exe), None);

            // Path traversal filenames rejected
            prop_check!(!updater::is_valid_asset_filename(&format!("../{bad_seg}")));
            prop_check!(!updater::is_valid_asset_filename(&format!("a\\{bad_seg}")));
            prop_check!(!updater::is_valid_asset_filename(&format!("a/{bad_seg}")));

            // 4. InstallFlagGuard armed vs disarmed
            let flag = Arc::new(AtomicBool::new(false));
            prop_check!(upd_pb::test_install_guard(&flag, *disarm));
            prop_eq!(flag.load(AtomicOrdering::SeqCst), *disarm);
            Ok(())
        },
    );
}
