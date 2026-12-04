//! Zero-dependency deterministic property-based testing harness for MeloDesk.
//!
//! Features:
//! - Deterministic `SplitMix64` PRNG seeded from `PROPTEST_SEED` (or
//!   `MELODESK_PROPTEST_SEED`, default `0x4D45_4C4F_4445_534B`) mixed per
//!   property name so results are independent of parallel test scheduling.
//! - Composable `Shrink` trait + helper shrinkers for integers, floats,
//!   strings, vectors, fixed arrays, options, and tuples.
//! - Panic-catching `forall` / `forall_shrink` / `forall_async` runners that
//!   shrink counterexamples to a minimal failing input and print the exact
//!   reproduction seed and counterexample.
//! - Rich domain generators for Unicode/Hangul/CJK/combining marks, music/video
//!   IDs, adversarial URLs/IPs/SemVer, LRC documents, DSP sample rates/gains,
//!   and multi-monitor Win32 rects/DPIs.

#![allow(dead_code)]

use std::fmt::Debug;
use std::future::Future;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::panic::{catch_unwind, AssertUnwindSafe};

pub const DEFAULT_SEED: u64 = 0x4D45_4C4F_4445_534B; // "MELODESK"
const MAX_SHRINK_STEPS: usize = 200;

/// Read the base seed from `PROPTEST_SEED` (fallback `MELODESK_PROPTEST_SEED`),
/// supporting both `0x`-prefixed hex and decimal values.
pub fn base_seed() -> u64 {
    let raw = std::env::var("PROPTEST_SEED")
        .or_else(|_| std::env::var("MELODESK_PROPTEST_SEED"))
        .ok();
    match raw.as_deref().map(str::trim) {
        Some(s) if !s.is_empty() => {
            if let Some(hex) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
                u64::from_str_radix(hex, 16).unwrap_or(DEFAULT_SEED)
            } else {
                s.parse::<u64>().unwrap_or(DEFAULT_SEED)
            }
        }
        _ => DEFAULT_SEED,
    }
}

fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

fn splitmix64_step(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

pub fn property_seed(base: u64, name: &str) -> u64 {
    let mut s = base ^ fnv1a_64(name.as_bytes());
    splitmix64_step(&mut s)
}

/// Deterministic `SplitMix64` PRNG with rich domain generators.
#[derive(Clone, Debug)]
pub struct Rng {
    state: u64,
}

impl Rng {
    pub fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    pub fn next_u64(&mut self) -> u64 {
        splitmix64_step(&mut self.state)
    }

    pub fn next_u32(&mut self) -> u32 {
        (self.next_u64() >> 32) as u32
    }

    pub fn next_u128(&mut self) -> u128 {
        (u128::from(self.next_u64()) << 64) | u128::from(self.next_u64())
    }

    pub fn next_i64(&mut self) -> i64 {
        self.next_u64() as i64
    }

    pub fn next_i128(&mut self) -> i128 {
        self.next_u128() as i128
    }

    pub fn gen_bool(&mut self) -> bool {
        (self.next_u64() & 1) == 1
    }

    pub fn gen_prob(&mut self, num: u64, den: u64) -> bool {
        debug_assert!(den > 0);
        (self.next_u64() % den) < num
    }

    /// Uniform in `[lo, hi_excl)`.
    pub fn range_usize(&mut self, lo: usize, hi_excl: usize) -> usize {
        if lo >= hi_excl {
            return lo;
        }
        let span = (hi_excl - lo) as u64;
        lo + (self.next_u64() % span) as usize
    }

    /// Uniform in `[lo, hi_incl]`.
    pub fn range_u64(&mut self, lo: u64, hi_incl: u64) -> u64 {
        if lo >= hi_incl {
            return lo;
        }
        let span = hi_incl.wrapping_sub(lo);
        if span == u64::MAX {
            self.next_u64()
        } else {
            lo.wrapping_add(self.next_u64() % (span + 1))
        }
    }

    /// Uniform in `[lo, hi_incl]`.
    pub fn range_i64(&mut self, lo: i64, hi_incl: i64) -> i64 {
        if lo >= hi_incl {
            return lo;
        }
        let span = (hi_incl as i128 - lo as i128) as u128;
        let offset = if span == u128::MAX {
            self.next_u128()
        } else {
            self.next_u128() % (span + 1)
        };
        (lo as i128 + offset as i128) as i64
    }

    pub fn range_i32(&mut self, lo: i32, hi_incl: i32) -> i32 {
        self.range_i64(i64::from(lo), i64::from(hi_incl)) as i32
    }

    pub fn range_u32(&mut self, lo: u32, hi_incl: u32) -> u32 {
        self.range_u64(u64::from(lo), u64::from(hi_incl)) as u32
    }

    pub fn range_u16(&mut self, lo: u16, hi_incl: u16) -> u16 {
        self.range_u64(u64::from(lo), u64::from(hi_incl)) as u16
    }

    pub fn range_u8(&mut self, lo: u8, hi_incl: u8) -> u8 {
        self.range_u64(u64::from(lo), u64::from(hi_incl)) as u8
    }

    /// Uniform unit float in `[0.0, 1.0)`.
    pub fn unit_f64(&mut self) -> f64 {
        ((self.next_u64() >> 11) as f64) * (1.0 / ((1u64 << 53) as f64))
    }

    pub fn range_f64(&mut self, lo: f64, hi: f64) -> f64 {
        if lo >= hi {
            return lo;
        }
        lo + (hi - lo) * self.unit_f64()
    }

    pub fn range_f32(&mut self, lo: f32, hi: f32) -> f32 {
        self.range_f64(f64::from(lo), f64::from(hi)) as f32
    }

    pub fn choose<'a, T>(&mut self, slice: &'a [T]) -> &'a T {
        assert!(!slice.is_empty(), "choose called on empty slice");
        &slice[self.range_usize(0, slice.len())]
    }

    pub fn shuffle<T>(&mut self, slice: &mut [T]) {
        for i in (1..slice.len()).rev() {
            let j = self.range_usize(0, i + 1);
            slice.swap(i, j);
        }
    }

    pub fn bytes(&mut self, max_len: usize) -> Vec<u8> {
        let len = self.range_usize(0, max_len + 1);
        let mut out = Vec::with_capacity(len);
        for _ in 0..len {
            out.push((self.next_u64() & 0xff) as u8);
        }
        out
    }

    // ---- Edge-biased numeric generators ----

    pub fn edge_i64(&mut self) -> i64 {
        const EDGES: &[i64] = &[
            i64::MIN,
            i64::MIN + 1,
            -1_000_000_000,
            -600_001,
            -600_000,
            -1,
            0,
            1,
            600_000,
            600_001,
            i32::MAX as i64,
            u32::MAX as i64,
            86_400_000,
            i64::MAX - 1000,
            i64::MAX - 1,
            i64::MAX,
        ];
        if self.gen_prob(1, 3) {
            *self.choose(EDGES)
        } else if self.gen_prob(1, 2) {
            self.range_i64(-10_000_000, 10_000_000)
        } else {
            self.next_i64()
        }
    }

    pub fn edge_u64(&mut self) -> u64 {
        const EDGES: &[u64] = &[
            0,
            1,
            2,
            1000,
            44_100,
            48_000,
            u32::MAX as u64,
            u32::MAX as u64 + 1,
            18_446_744_096, // AP-14 4.84-day frame boundary
            253_402_300_799_999, // BE-07 max RFC3339 ms
            253_402_300_800_000, // year 10000
            i64::MAX as u64 - 1,
            i64::MAX as u64,
            i64::MAX as u64 + 1,
            u64::MAX - 1,
            u64::MAX,
        ];
        if self.gen_prob(1, 3) {
            *self.choose(EDGES)
        } else if self.gen_prob(1, 2) {
            self.range_u64(0, 100_000_000)
        } else {
            self.next_u64()
        }
    }

    pub fn edge_i32(&mut self) -> i32 {
        const EDGES: &[i32] = &[
            i32::MIN,
            i32::MIN + 1,
            -1_000_001,
            -1_000_000,
            -3840,
            -1920,
            -1,
            0,
            1,
            100,
            1920,
            3840,
            1_000_000,
            1_000_001,
            i32::MAX - 100,
            i32::MAX,
        ];
        if self.gen_prob(1, 3) {
            *self.choose(EDGES)
        } else {
            self.range_i32(-5000, 5000)
        }
    }

    pub fn adversarial_f32(&mut self) -> f32 {
        const SPECIALS: &[f32] = &[
            f32::NAN,
            f32::INFINITY,
            f32::NEG_INFINITY,
            -0.0,
            0.0,
            f32::MIN_POSITIVE,
            -f32::MIN_POSITIVE,
            1e-45,
            -1e-45,
            f32::EPSILON,
            -f32::EPSILON,
            -1.0,
            1.0,
            -1.5,
            1.5,
            -12.0,
            12.0,
            1e6,
            -1e6,
            2.5e38,
            -2.5e38,
            f32::MAX,
            f32::MIN,
        ];
        if self.gen_prob(1, 3) {
            *self.choose(SPECIALS)
        } else if self.gen_prob(1, 2) {
            self.range_f32(-2.0, 2.0)
        } else {
            self.range_f32(-100.0, 100.0)
        }
    }

    pub fn adversarial_f64(&mut self) -> f64 {
        const SPECIALS: &[f64] = &[
            f64::NAN,
            f64::INFINITY,
            f64::NEG_INFINITY,
            -0.0,
            0.0,
            1e-45,
            1e-300,
            f64::EPSILON,
            -0.6 * f64::EPSILON,
            0.25,
            1.0,
            1.25,
            1.5,
            2.0,
            16.0,
            100.0,
            1e10,
            1e19,
            1e300,
            f64::MAX,
            f64::MIN,
        ];
        if self.gen_prob(1, 3) {
            *self.choose(SPECIALS)
        } else if self.gen_prob(1, 2) {
            self.range_f64(-200.0, 200.0)
        } else {
            self.range_f64(-1e9, 1e9)
        }
    }

    // ---- Text, Unicode & ID generators ----

    pub fn alnum_str(&mut self, min_len: usize, max_len: usize) -> String {
        const ALPHA: &[u8] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
        let len = self.range_usize(min_len, max_len + 1);
        let mut s = String::with_capacity(len);
        for _ in 0..len {
            s.push(*self.choose(ALPHA) as char);
        }
        s
    }

    pub fn token_str(&mut self, min_len: usize, max_len: usize) -> String {
        const ALPHA: &[u8] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789_-";
        let len = self.range_usize(min_len, max_len + 1);
        let mut s = String::with_capacity(len);
        for _ in 0..len {
            s.push(*self.choose(ALPHA) as char);
        }
        s
    }

    pub fn ascii_str(&mut self, max_len: usize) -> String {
        let len = self.range_usize(0, max_len + 1);
        let mut s = String::with_capacity(len);
        for _ in 0..len {
            let b = if self.gen_prob(1, 8) {
                *self.choose(&[b'\0', b'\t', b'\n', b'\r', 0x1b, 0x7f, b' ', b'\\', b'/', b'%'])
            } else {
                self.range_u8(0x20, 0x7e)
            };
            s.push(b as char);
        }
        s
    }

    /// Rich Unicode string mixing ASCII, Hangul, CJK, Kana, emoji, combining
    /// marks, fullwidth forms, and punctuation.
    pub fn unicode_str(&mut self, max_chars: usize) -> String {
        const CHARS: &[char] = &[
            'a', 'Z', '0', '9', ' ', '-', '_', '.', ',', '!', '?', '(', ')', '[', ']', ':', '/',
            '\\', '\'', '"', '&', '<', '>', '\n', '\r', '\t', '가', '나', '다', '한', '글', '노',
            '래', '음', '악', '힣', '音', '楽', '漢', '字', 'あ', 'い', 'ア', 'イ', '・', '　',
            'Ａ', '１', 'é', '\u{0301}', '\u{0308}', 'ﬁ', '²', '🎵', '🔥', '♪', '♫', '\u{200b}',
            '\u{feff}',
        ];
        let len = self.range_usize(0, max_chars + 1);
        let mut out = String::with_capacity(len * 2);
        for _ in 0..len {
            if self.gen_prob(1, 5) {
                // Random Hangul syllable U+AC00..=U+D7A3
                let cp = self.range_u32(0xAC00, 0xD7A3);
                if let Some(c) = char::from_u32(cp) {
                    out.push(c);
                }
            } else {
                out.push(*self.choose(CHARS));
            }
        }
        out
    }

    pub fn video_id(&mut self) -> String {
        self.token_str(11, 11)
    }

    pub fn maybe_invalid_video_id(&mut self) -> String {
        match self.range_usize(0, 6) {
            0 | 1 => self.video_id(),
            2 => self.token_str(0, 10),
            3 => self.token_str(12, 20),
            4 => format!("{}!{}", self.token_str(5, 5), self.token_str(5, 5)),
            _ => self.unicode_str(14),
        }
    }

    pub fn music_id(&mut self, min_len: usize, max_len: usize) -> String {
        self.token_str(min_len, max_len)
    }

    pub fn uc_artist_id(&mut self) -> String {
        format!("UC{}", self.token_str(6, 22))
    }

    pub fn mpla_artist_id(&mut self) -> String {
        format!("MPLA{}", self.uc_artist_id())
    }

    pub fn album_browse_id(&mut self) -> String {
        if self.gen_prob(4, 5) {
            format!("MPREb_{}", self.token_str(8, 16))
        } else {
            format!("FEmusic_library_privately_owned_release_detailb_{}", self.token_str(6, 12))
        }
    }

    pub fn podcast_mpsp_id(&mut self) -> String {
        format!("MPSP{}", self.token_str(8, 20))
    }

    pub fn playlist_id(&mut self) -> String {
        let base = match self.range_usize(0, 4) {
            0 => format!("PL{}", self.token_str(8, 24)),
            1 => format!("OLAK5uy_{}", self.token_str(10, 20)),
            2 => "LM".to_string(),
            _ => format!("RDAMVM{}", self.token_str(8, 14)),
        };
        match self.range_usize(0, 4) {
            0 => base,
            1 => format!("VL{base}"),
            2 => format!("VLVL{base}"),
            _ => format!("VLVLVL{base}"),
        }
    }

    // ---- Network / IP / URL / SemVer generators ----

    pub fn ipv4_blocked(&mut self) -> Ipv4Addr {
        let a = self.range_u8(0, 255);
        let b = self.range_u8(0, 255);
        let c = self.range_u8(0, 255);
        match self.range_usize(0, 14) {
            0 => Ipv4Addr::new(127, a, b, c),              // loopback
            1 => Ipv4Addr::new(10, a, b, c),               // 10/8
            2 => Ipv4Addr::new(172, self.range_u8(16, 31), b, c), // 172.16/12
            3 => Ipv4Addr::new(192, 168, b, c),            // 192.168/16
            4 => Ipv4Addr::new(169, 254, b, c),            // link-local
            5 => Ipv4Addr::new(0, a, b, c),                // 0/8
            6 => Ipv4Addr::new(100, self.range_u8(64, 127), b, c), // CGNAT 100.64/10
            7 => Ipv4Addr::new(192, 0, 0, c),              // RFC 6890 192.0.0/24
            8 => Ipv4Addr::new(198, self.range_u8(18, 19), b, c), // benchmarking
            9 => Ipv4Addr::new(self.range_u8(224, 239), a, b, c), // multicast
            10 => Ipv4Addr::new(self.range_u8(240, 255), a, b, c), // reserved/broadcast
            11 => Ipv4Addr::new(192, 0, 2, c),             // TEST-NET-1
            12 => Ipv4Addr::new(198, 51, 100, c),          // TEST-NET-2
            _ => Ipv4Addr::new(203, 0, 113, c),            // TEST-NET-3
        }
    }

    pub fn ipv4_public(&mut self) -> Ipv4Addr {
        const PUBLICS: &[Ipv4Addr] = &[
            Ipv4Addr::new(1, 1, 1, 1),
            Ipv4Addr::new(8, 8, 8, 8),
            Ipv4Addr::new(9, 9, 9, 9),
            Ipv4Addr::new(93, 184, 216, 34),
            Ipv4Addr::new(142, 250, 190, 78),
            Ipv4Addr::new(151, 101, 1, 69),
            Ipv4Addr::new(104, 16, 132, 229),
            Ipv4Addr::new(208, 67, 222, 222),
        ];
        *self.choose(PUBLICS)
    }

    pub fn ipv6_blocked(&mut self) -> Ipv6Addr {
        let v4 = self.ipv4_blocked().octets();
        let hi = u16::from_be_bytes([v4[0], v4[1]]);
        let lo = u16::from_be_bytes([v4[2], v4[3]]);
        let r1 = self.range_u16(0, u16::MAX);
        let r2 = self.range_u16(0, u16::MAX);
        match self.range_usize(0, 15) {
            0 => Ipv6Addr::LOCALHOST,
            1 => Ipv6Addr::UNSPECIFIED,
            2 => Ipv6Addr::new(0, 0, 0, 0, 0, 0xffff, hi, lo), // IPv4-mapped blocked
            3 => Ipv6Addr::new(0, 0, 0, 0, 0, 0, hi, lo),      // IPv4-compatible ::/96
            4 => Ipv6Addr::new(0, 0, 0, 0, 0xffff, 0, hi, lo), // RFC 2765 IPv4-translated
            5 => Ipv6Addr::new(0x0064, 0xff9b, 0, 0, 0, 0, hi, lo), // RFC 6052 NAT64
            6 => Ipv6Addr::new(0x0064, 0xff9b, 1, r1, 0, 0, hi, lo), // RFC 8215 local NAT64
            7 => Ipv6Addr::new(0x2002, hi, lo, r1, 0, 0, 0, 1), // RFC 3056 6to4
            8 => Ipv6Addr::new(0x0100, 0, 0, 0, r1, r2, 0, 1), // RFC 6666 Discard
            9 => Ipv6Addr::new(0x2001, 0x0000, r1, r2, 0, 0, 0, 1), // Teredo
            10 => Ipv6Addr::new(0x2001, 0x0002, 0, r1, 0, 0, 0, 1), // Benchmarking
            11 => Ipv6Addr::new(0x2001, 0x0010 | (r1 & 0x0f), r2, 0, 0, 0, 0, 1), // ORCHID
            12 => Ipv6Addr::new(0x2001, 0x0db8, r1, r2, 0, 0, 0, 1), // Doc
            13 => Ipv6Addr::new(0xfc00 | (r1 & 0x01ff), r2, 0, 0, 0, 0, 0, 1), // ULA
            _ => Ipv6Addr::new(0xfe80 | (r1 & 0x003f), r2, 0, 0, 0, 0, 0, 1), // Link-local
        }
    }

    pub fn ipv6_public(&mut self) -> Ipv6Addr {
        const PUBLICS: &[Ipv6Addr] = &[
            Ipv6Addr::new(0x2606, 0x4700, 0x4700, 0, 0, 0, 0, 0x1111),
            Ipv6Addr::new(0x2001, 0x4860, 0x4860, 0, 0, 0, 0, 0x8888),
            Ipv6Addr::new(0x2620, 0x00fe, 0, 0, 0, 0, 0, 0x00fe),
            Ipv6Addr::new(0x2a00, 0x1450, 0x4001, 0x082a, 0, 0, 0, 0x200e),
        ];
        *self.choose(PUBLICS)
    }

    pub fn adversarial_url(&mut self) -> String {
        let schemes = ["https", "http", "file", "javascript", "data", "ftp", "tauri"];
        let scheme = *self.choose(&schemes);
        let userinfo = match self.range_usize(0, 5) {
            0 => "user:pass@",
            1 => "admin@",
            _ => "",
        };
        let host = match self.range_usize(0, 15) {
            0 => self.ipv4_blocked().to_string(),
            1 => format!("[{}]", self.ipv6_blocked()),
            2 => "localhost".to_string(),
            3 => "sub.localhost".to_string(),
            4 => "printer.local".to_string(),
            5 => "corp.internal".to_string(),
            6 => "home.arpa".to_string(),
            7 => "sub.home.arpa".to_string(),
            8 => "intranet".to_string(), // single-label
            9 => ".youtube.com".to_string(),
            10 => "a..youtube.com".to_string(),
            11 => "evil-youtube.com".to_string(),
            12 => "music.youtube.com".to_string(),
            13 => "github.com".to_string(),
            _ => "rr1---sn-test.googlevideo.com".to_string(),
        };
        let port = match self.range_usize(0, 5) {
            0 => ":80",
            1 => ":443",
            2 => ":8443",
            3 => ":5173",
            _ => "",
        };
        let path = match self.range_usize(0, 8) {
            0 => "/maynut02/MeloDesk/releases",
            1 => "/maynut02/MeloDesk/../other/repo",
            2 => "/maynut02/MeloDesk\\..\\other",
            3 => "/maynut02/MeloDesk/%2e%2e/other",
            4 => "/maynut02/MeloDesk/%00/evil",
            5 => "/videoplayback?id=1\r\nX-Bad: 1",
            6 => "//evil.com/path",
            _ => "/",
        };
        format!("{scheme}://{userinfo}{host}{port}{path}")
    }

    pub fn semver_valid(&mut self) -> String {
        let major = self.range_u64(0, 20);
        let minor = self.range_u64(0, 20);
        let patch = self.range_u64(0, 20);
        let prefix = match self.range_usize(0, 4) {
            0 => "v",
            1 => "V",
            _ => "",
        };
        let mut s = format!("{prefix}{major}.{minor}.{patch}");
        if self.gen_prob(1, 2) {
            let parts = self.range_usize(1, 4);
            s.push('-');
            for i in 0..parts {
                if i > 0 {
                    s.push('.');
                }
                if self.gen_bool() {
                    s.push_str(&self.range_u64(0, 50).to_string());
                } else {
                    let labels = ["alpha", "beta", "rc", "0a", "pre-1"];
                    s.push_str(self.choose(&labels));
                }
            }
        }
        if self.gen_prob(1, 3) {
            let bparts = self.range_usize(1, 3);
            s.push('+');
            for i in 0..bparts {
                if i > 0 {
                    s.push('.');
                }
                s.push_str(&self.alnum_str(1, 6));
            }
        }
        s
    }

    pub fn semver_invalid(&mut self) -> String {
        match self.range_usize(0, 12) {
            0 => format!("0{}.1.0", self.range_u64(1, 9)),     // leading zero major
            1 => format!("1.0{}.0", self.range_u64(0, 9)),     // leading zero minor
            2 => format!("1.2.0{}", self.range_u64(0, 9)),     // leading zero patch
            3 => format!("1.2.3-0{}", self.range_u64(0, 9)),   // leading zero numeric pre
            4 => "1.2.3+".to_string(),                         // empty build
            5 => "1.2.3+a..b".to_string(),                     // empty build dot segment
            6 => "1.2.3+...".to_string(),                      // dots only build
            7 => "1.2.3-".to_string(),                         // empty prerelease
            8 => "1.2.3-alpha..1".to_string(),                 // empty pre dot segment
            9 => "1.2".to_string(),                            // missing patch
            10 => "1.2.3.4".to_string(),                       // 4 components
            _ => format!("1.2.{}", u128::from(u64::MAX) + 1),  // overflow u64
        }
    }

    // ---- LRC / DSP / Win32 Geometry generators ----

    pub fn lrc_document(&mut self, max_lines: usize) -> String {
        let count = self.range_usize(0, max_lines + 1);
        let mut out = String::new();
        if self.gen_bool() {
            out.push_str("[ar:Test Artist]\n[ti:Test Song]\n");
        }
        for _ in 0..count {
            match self.range_usize(0, 6) {
                0 => {
                    // Normal timed line with Unicode
                    let m = self.range_u64(0, 120);
                    let s = self.range_u64(0, 59);
                    let cs = self.range_u64(0, 99);
                    out.push_str(&format!("[{m:02}:{s:02}.{cs:02}] {}\n", self.unicode_str(24)));
                }
                1 => {
                    // Multi-tag line
                    let tags = self.range_usize(2, 6);
                    for _ in 0..tags {
                        let m = self.range_u64(0, 10);
                        let s = self.range_u64(0, 59);
                        out.push_str(&format!("[{m:02}:{s:02}.00]"));
                    }
                    out.push_str(&format!(" {}\n", self.unicode_str(16)));
                }
                2 => {
                    // Empty tag flood
                    let m = self.range_u64(0, 99);
                    let s = self.range_u64(0, 59);
                    out.push_str(&format!("[{m:02}:{s:02}.00]\n"));
                }
                3 => {
                    // Huge minute timestamp
                    let m = self.range_u64(100_000, 999_999_999);
                    out.push_str(&format!("[{m}:59.999] huge\n"));
                }
                4 => {
                    // Credit line
                    let credits = ["작사: 홍길동", "Composer: Jane Doe", "编曲：张三", "作词 : Test"];
                    out.push_str(&format!("[00:01.00] {}\n", self.choose(&credits)));
                }
                _ => {
                    // Random text without tag
                    out.push_str(&self.unicode_str(20));
                    out.push('\n');
                }
            }
        }
        out
    }

    pub fn dsp_sample_rate(&mut self) -> u32 {
        const RATES: &[u32] = &[
            8_000, 11_025, 22_050, 31_111, 31_112, 32_000, 44_100, 48_000, 88_200, 96_000,
            192_000, 384_000, 768_000,
        ];
        *self.choose(RATES)
    }

    pub fn eq_gains(&mut self) -> [f32; 5] {
        let mut g = [0.0f32; 5];
        for slot in &mut g {
            *slot = match self.range_usize(0, 6) {
                0 => 0.0,
                1 => 12.0,
                2 => -12.0,
                3 => self.range_f32(-0.5, 0.5), // near cancellation zone
                _ => (self.range_i32(-24, 24) as f32) * 0.5,
            };
        }
        g
    }

    pub fn monitor_rect(&mut self) -> (i32, i32, i32, i32) {
        if self.gen_prob(1, 5) {
            // Adversarial / ultra-short / extreme multi-monitor rects
            let left = self.edge_i32().clamp(-1_000_000, 1_000_000);
            let top = self.edge_i32().clamp(-1_000_000, 1_000_000);
            let w = self.range_i32(1, 4096);
            let h = self.range_i32(1, 2160);
            (left, top, left.saturating_add(w), top.saturating_add(h))
        } else {
            let left = self.range_i32(-3840, 3840);
            let top = self.range_i32(-2160, 2160);
            let w = self.range_i32(400, 3840);
            let h = self.range_i32(200, 2160);
            (left, top, left + w, top + h)
        }
    }

    pub fn dpi_scale(&mut self) -> f64 {
        const SCALES: &[f64] = &[
            1.0, 1.25, 1.5, 1.75, 2.0, 2.5, 3.0, 0.25, 16.0, 0.0, -1.0, 1e-45, 1e300, f64::NAN,
            f64::INFINITY, f64::NEG_INFINITY,
        ];
        if self.gen_prob(1, 2) {
            *self.choose(SCALES)
        } else {
            self.range_f64(0.5, 4.0)
        }
    }
}

// ============================================================================
// Shrinking Framework
// ============================================================================

pub trait Shrink: Sized {
    fn shrink(&self) -> Vec<Self>;
}

pub fn no_shrink<T>(_v: &T) -> Vec<T> {
    Vec::new()
}

pub fn shrink_u64(v: &u64) -> Vec<u64> {
    let v = *v;
    if v == 0 {
        return Vec::new();
    }
    let mut out = vec![0];
    let mut half = v / 2;
    while half > 0 {
        out.push(v - half);
        half /= 2;
    }
    out.sort_unstable();
    out.dedup();
    out.retain(|&x| x < v);
    out
}

pub fn shrink_i64(v: &i64) -> Vec<i64> {
    let v = *v;
    if v == 0 {
        return Vec::new();
    }
    let mut out = vec![0];
    if v < 0 && v != i64::MIN {
        out.push(-v);
    }
    let mut half = v / 2;
    while half != 0 {
        out.push(v - half);
        half /= 2;
    }
    out.sort_unstable();
    out.dedup();
    out.retain(|&x| x != v);
    out
}

pub fn shrink_f64(v: &f64) -> Vec<f64> {
    let v = *v;
    if !v.is_finite() {
        return vec![0.0, 1.0, -1.0];
    }
    if v == 0.0 {
        return Vec::new();
    }
    let mut out = vec![0.0];
    if v < 0.0 {
        out.push(-v);
    }
    let trunc = v.trunc();
    if trunc != v && trunc.is_finite() {
        out.push(trunc);
    }
    let half = v * 0.5;
    if half != v && half.is_finite() {
        out.push(half);
    }
    out
}

pub fn shrink_f32(v: &f32) -> Vec<f32> {
    shrink_f64(&f64::from(*v))
        .into_iter()
        .map(|x| x as f32)
        .filter(|x| x.to_bits() != v.to_bits())
        .collect()
}

pub fn shrink_string(s: &str) -> Vec<String> {
    if s.is_empty() {
        return Vec::new();
    }
    let chars: Vec<char> = s.chars().collect();
    let n = chars.len();
    let mut out = vec![String::new()];
    if n > 1 {
        let mid = n / 2;
        out.push(chars[..mid].iter().collect());
        out.push(chars[mid..].iter().collect());
        for i in 0..n.min(16) {
            let mut sub = String::with_capacity(s.len());
            for (j, &c) in chars.iter().enumerate() {
                if j != i {
                    sub.push(c);
                }
            }
            out.push(sub);
        }
    }
    for (i, &c) in chars.iter().enumerate().take(8) {
        if c != 'a' && c != '0' {
            let mut sub: Vec<char> = chars.clone();
            sub[i] = 'a';
            out.push(sub.into_iter().collect());
        }
    }
    out
}

pub fn shrink_vec<T: Shrink + Clone>(v: &[T]) -> Vec<Vec<T>> {
    if v.is_empty() {
        return Vec::new();
    }
    let n = v.len();
    let mut out = vec![Vec::new()];
    if n > 1 {
        let mid = n / 2;
        out.push(v[..mid].to_vec());
        out.push(v[mid..].to_vec());
        for i in 0..n.min(16) {
            let mut sub = Vec::with_capacity(n - 1);
            sub.extend_from_slice(&v[..i]);
            sub.extend_from_slice(&v[i + 1..]);
            out.push(sub);
        }
    }
    for (i, item) in v.iter().enumerate().take(8) {
        for cand in item.shrink().into_iter().take(4) {
            let mut sub = v.to_owned();
            sub[i] = cand;
            out.push(sub);
        }
    }
    out
}

impl Shrink for bool {
    fn shrink(&self) -> Vec<Self> {
        if *self {
            vec![false]
        } else {
            Vec::new()
        }
    }
}

impl Shrink for u8 {
    fn shrink(&self) -> Vec<Self> {
        shrink_u64(&u64::from(*self))
            .into_iter()
            .map(|x| x as u8)
            .collect()
    }
}

impl Shrink for u16 {
    fn shrink(&self) -> Vec<Self> {
        shrink_u64(&u64::from(*self))
            .into_iter()
            .map(|x| x as u16)
            .collect()
    }
}

impl Shrink for u32 {
    fn shrink(&self) -> Vec<Self> {
        shrink_u64(&u64::from(*self))
            .into_iter()
            .map(|x| x as u32)
            .collect()
    }
}

impl Shrink for u64 {
    fn shrink(&self) -> Vec<Self> {
        shrink_u64(self)
    }
}

impl Shrink for usize {
    fn shrink(&self) -> Vec<Self> {
        shrink_u64(&(*self as u64))
            .into_iter()
            .map(|x| x as usize)
            .collect()
    }
}

impl Shrink for u128 {
    fn shrink(&self) -> Vec<Self> {
        let v = *self;
        if v == 0 {
            return Vec::new();
        }
        let mut out = vec![0];
        let mut half = v / 2;
        while half > 0 {
            out.push(v - half);
            half /= 2;
        }
        out.sort_unstable();
        out.dedup();
        out.retain(|&x| x < v);
        out
    }
}

impl Shrink for i8 {
    fn shrink(&self) -> Vec<Self> {
        shrink_i64(&i64::from(*self))
            .into_iter()
            .map(|x| x as i8)
            .collect()
    }
}

impl Shrink for i16 {
    fn shrink(&self) -> Vec<Self> {
        shrink_i64(&i64::from(*self))
            .into_iter()
            .map(|x| x as i16)
            .collect()
    }
}

impl Shrink for i32 {
    fn shrink(&self) -> Vec<Self> {
        shrink_i64(&i64::from(*self))
            .into_iter()
            .map(|x| x as i32)
            .collect()
    }
}

impl Shrink for i64 {
    fn shrink(&self) -> Vec<Self> {
        shrink_i64(self)
    }
}

impl Shrink for isize {
    fn shrink(&self) -> Vec<Self> {
        shrink_i64(&(*self as i64))
            .into_iter()
            .map(|x| x as isize)
            .collect()
    }
}

impl Shrink for i128 {
    fn shrink(&self) -> Vec<Self> {
        let v = *self;
        if v == 0 {
            return Vec::new();
        }
        let mut out = vec![0];
        if v < 0 && v != i128::MIN {
            out.push(-v);
        }
        let mut half = v / 2;
        while half != 0 {
            out.push(v - half);
            half /= 2;
        }
        out.sort_unstable();
        out.dedup();
        out.retain(|&x| x != v);
        out
    }
}

impl Shrink for f32 {
    fn shrink(&self) -> Vec<Self> {
        shrink_f32(self)
    }
}

impl Shrink for f64 {
    fn shrink(&self) -> Vec<Self> {
        shrink_f64(self)
    }
}

impl Shrink for char {
    fn shrink(&self) -> Vec<Self> {
        if *self == 'a' {
            Vec::new()
        } else {
            vec!['a', '0', ' ']
                .into_iter()
                .filter(|c| c != self)
                .collect()
        }
    }
}

impl Shrink for String {
    fn shrink(&self) -> Vec<Self> {
        shrink_string(self)
    }
}

impl<T: Shrink + Clone> Shrink for Vec<T> {
    fn shrink(&self) -> Vec<Self> {
        shrink_vec(self)
    }
}

impl<T: Shrink + Clone> Shrink for Option<T> {
    fn shrink(&self) -> Vec<Self> {
        match self {
            None => Vec::new(),
            Some(v) => {
                let mut out = vec![None];
                out.extend(v.shrink().into_iter().map(Some));
                out
            }
        }
    }
}

impl<T: Shrink + Clone, const N: usize> Shrink for [T; N] {
    fn shrink(&self) -> Vec<Self> {
        let mut out = Vec::new();
        for i in 0..N {
            for cand in self[i].shrink().into_iter().take(4) {
                let mut next = self.clone();
                next[i] = cand;
                out.push(next);
            }
        }
        out
    }
}

impl<A: Shrink + Clone, B: Shrink + Clone> Shrink for (A, B) {
    fn shrink(&self) -> Vec<Self> {
        let mut out = Vec::new();
        for a in self.0.shrink().into_iter().take(8) {
            out.push((a, self.1.clone()));
        }
        for b in self.1.shrink().into_iter().take(8) {
            out.push((self.0.clone(), b));
        }
        out
    }
}

impl<A: Shrink + Clone, B: Shrink + Clone, C: Shrink + Clone> Shrink for (A, B, C) {
    fn shrink(&self) -> Vec<Self> {
        let mut out = Vec::new();
        for a in self.0.shrink().into_iter().take(6) {
            out.push((a, self.1.clone(), self.2.clone()));
        }
        for b in self.1.shrink().into_iter().take(6) {
            out.push((self.0.clone(), b, self.2.clone()));
        }
        for c in self.2.shrink().into_iter().take(6) {
            out.push((self.0.clone(), self.1.clone(), c));
        }
        out
    }
}

impl<A: Shrink + Clone, B: Shrink + Clone, C: Shrink + Clone, D: Shrink + Clone> Shrink
    for (A, B, C, D)
{
    fn shrink(&self) -> Vec<Self> {
        let mut out = Vec::new();
        for a in self.0.shrink().into_iter().take(5) {
            out.push((a, self.1.clone(), self.2.clone(), self.3.clone()));
        }
        for b in self.1.shrink().into_iter().take(5) {
            out.push((self.0.clone(), b, self.2.clone(), self.3.clone()));
        }
        for c in self.2.shrink().into_iter().take(5) {
            out.push((self.0.clone(), self.1.clone(), c, self.3.clone()));
        }
        for d in self.3.shrink().into_iter().take(5) {
            out.push((self.0.clone(), self.1.clone(), self.2.clone(), d));
        }
        out
    }
}

impl<
        A: Shrink + Clone,
        B: Shrink + Clone,
        C: Shrink + Clone,
        D: Shrink + Clone,
        E: Shrink + Clone,
    > Shrink for (A, B, C, D, E)
{
    fn shrink(&self) -> Vec<Self> {
        let mut out = Vec::new();
        for a in self.0.shrink().into_iter().take(4) {
            out.push((
                a,
                self.1.clone(),
                self.2.clone(),
                self.3.clone(),
                self.4.clone(),
            ));
        }
        for b in self.1.shrink().into_iter().take(4) {
            out.push((
                self.0.clone(),
                b,
                self.2.clone(),
                self.3.clone(),
                self.4.clone(),
            ));
        }
        for c in self.2.shrink().into_iter().take(4) {
            out.push((
                self.0.clone(),
                self.1.clone(),
                c,
                self.3.clone(),
                self.4.clone(),
            ));
        }
        for d in self.3.shrink().into_iter().take(4) {
            out.push((
                self.0.clone(),
                self.1.clone(),
                self.2.clone(),
                d,
                self.4.clone(),
            ));
        }
        for e in self.4.shrink().into_iter().take(4) {
            out.push((
                self.0.clone(),
                self.1.clone(),
                self.2.clone(),
                self.3.clone(),
                e,
            ));
        }
        out
    }
}

// ============================================================================
// Property Runners
// ============================================================================

fn extract_panic_msg(payload: Box<dyn std::any::Any + Send>) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        format!("panic: {s}")
    } else if let Some(s) = payload.downcast_ref::<String>() {
        format!("panic: {s}")
    } else {
        "panic: <non-string payload>".to_string()
    }
}

fn eval_prop<T, P>(val: &T, prop: &P) -> Result<(), String>
where
    P: Fn(&T) -> Result<(), String>,
{
    match catch_unwind(AssertUnwindSafe(|| prop(val))) {
        Ok(res) => res,
        Err(payload) => Err(extract_panic_msg(payload)),
    }
}

/// Core property-test runner: executes `trials` randomized inputs, shrinks the
/// first failing input via `shrink`, and panics with seed + minimal counterexample.
pub fn forall<T, G, S, P>(name: &str, trials: usize, mut gen: G, shrink: S, prop: P)
where
    T: Debug + Clone,
    G: FnMut(&mut Rng) -> T,
    S: Fn(&T) -> Vec<T>,
    P: Fn(&T) -> Result<(), String>,
{
    let seed = base_seed();
    let prop_seed = property_seed(seed, name);
    let mut rng = Rng::new(prop_seed);

    for trial in 0..trials {
        let input = gen(&mut rng);
        if let Err(mut reason) = eval_prop(&input, &prop) {
            let mut best = input;
            let mut shrink_steps = 0usize;
            while shrink_steps < MAX_SHRINK_STEPS {
                let mut improved = false;
                for candidate in shrink(&best) {
                    if let Err(next_reason) = eval_prop(&candidate, &prop) {
                        best = candidate;
                        reason = next_reason;
                        shrink_steps += 1;
                        improved = true;
                        break;
                    }
                }
                if !improved {
                    break;
                }
            }
            panic!(
                "PROPTEST FAILED: '{name}'\n  base seed: 0x{seed:016x} (re-run with PROPTEST_SEED=0x{seed:016x})\n  property seed: 0x{prop_seed:016x}\n  trial: {}/{trials} (shrunk in {shrink_steps} steps)\n  reason: {reason}\n  minimal counterexample: {best:?}",
                trial + 1,
            );
        }
    }
}

/// Convenience runner using `T::shrink`.
pub fn forall_shrink<T, G, P>(name: &str, trials: usize, gen: G, prop: P)
where
    T: Debug + Clone + Shrink,
    G: FnMut(&mut Rng) -> T,
    P: Fn(&T) -> Result<(), String>,
{
    forall(name, trials, gen, T::shrink, prop);
}

/// Async property-test runner with deterministic generation and shrinking.
pub async fn forall_async<T, G, S, P, Fut>(
    name: &str,
    trials: usize,
    mut gen: G,
    shrink: S,
    prop: P,
) where
    T: Debug + Clone,
    G: FnMut(&mut Rng) -> T,
    S: Fn(&T) -> Vec<T>,
    P: Fn(&T) -> Fut,
    Fut: Future<Output = Result<(), String>>,
{
    let seed = base_seed();
    let prop_seed = property_seed(seed, name);
    let mut rng = Rng::new(prop_seed);

    for trial in 0..trials {
        let input = gen(&mut rng);
        if let Err(mut reason) = prop(&input).await {
            let mut best = input;
            let mut shrink_steps = 0usize;
            while shrink_steps < MAX_SHRINK_STEPS {
                let mut improved = false;
                for candidate in shrink(&best) {
                    if let Err(next_reason) = prop(&candidate).await {
                        best = candidate;
                        reason = next_reason;
                        shrink_steps += 1;
                        improved = true;
                        break;
                    }
                }
                if !improved {
                    break;
                }
            }
            panic!(
                "ASYNC PROPTEST FAILED: '{name}'\n  base seed: 0x{seed:016x} (re-run with PROPTEST_SEED=0x{seed:016x})\n  property seed: 0x{prop_seed:016x}\n  trial: {}/{trials} (shrunk in {shrink_steps} steps)\n  reason: {reason}\n  minimal counterexample: {best:?}",
                trial + 1,
            );
        }
    }
}

macro_rules! prop_check {
    ($cond:expr $(,)?) => {{
        let ok: bool = $cond;
        if !ok {
            return Err(format!("assertion failed: {}", stringify!($cond)));
        }
    }};
    ($cond:expr, $($arg:tt)+) => {{
        let ok: bool = $cond;
        if !ok {
            return Err(format!($($arg)+));
        }
    }};
}
pub(crate) use prop_check;

macro_rules! prop_eq {
    ($left:expr, $right:expr $(,)?) => {{
        match (&($left), &($right)) {
            (l, r) => {
                if l != r {
                    return Err(format!(
                        "assertion `left == right` failed\n  left:  {l:?}\n  right: {r:?}"
                    ));
                }
            }
        }
    }};
    ($left:expr, $right:expr, $($arg:tt)+) => {{
        match (&($left), &($right)) {
            (l, r) => {
                if l != r {
                    return Err(format!(
                        "{}\n  left:  {l:?}\n  right: {r:?}",
                        format_args!($($arg)+)
                    ));
                }
            }
        }
    }};
}
pub(crate) use prop_eq;

#[cfg(test)]
mod harness_self_tests {
    use super::*;

    #[test]
    fn splitmix64_and_shrinkers_are_deterministic_and_converge() {
        let mut a = Rng::new(property_seed(DEFAULT_SEED, "self_check"));
        let mut b = Rng::new(property_seed(DEFAULT_SEED, "self_check"));
        for _ in 0..100 {
            assert_eq!(a.next_u64(), b.next_u64());
        }
        // Shrinker finds minimal counterexample x >= 42 => 42.
        let mut best: u64 = 987_654;
        while let Some(next) = shrink_u64(&best).into_iter().find(|&c| c >= 42) {
            best = next;
        }
        assert_eq!(best, 42);
    }
}
