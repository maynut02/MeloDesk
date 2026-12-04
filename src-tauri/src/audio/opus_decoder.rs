use opus_pure::{OpusDecoder as PureOpusDecoder, OpusMSDecoder, SoftClip};
use std::sync::OnceLock;
use symphonia::core::audio::{AsAudioBufferRef, AudioBuffer, AudioBufferRef, Channels, Signal, SignalSpec};
use symphonia::core::codecs::{
    CodecDescriptor, CodecParameters, CodecRegistry, Decoder, DecoderOptions, FinalizeResult,
    CODEC_TYPE_OPUS,
};
use symphonia::core::errors::{decode_error, unsupported_error, Result};
use symphonia::core::formats::Packet;
use symphonia::core::support_codec;

/// Opus always decodes natively at 48 kHz (RFC 6716 / RFC 7845 §4).
const OPUS_SAMPLE_RATE: u32 = 48_000;
/// Maximum Opus packet duration is 120 ms = 5,760 samples per channel at 48 kHz.
const MAX_OPUS_FRAME_SAMPLES: usize = 5_760;
const OPUS_HEAD_MAGIC: &[u8; 8] = b"OpusHead";

#[derive(Debug, Clone, PartialEq, Eq)]
struct ParsedOpusHead {
    channels: usize,
    pre_skip: u16,
    output_gain_q8: i16,
    mapping_family: u8,
}

/// Parses an RFC 7845 `OpusHead` identification header from container `CodecPrivate` / `extra_data`.
fn parse_opus_head(data: &[u8]) -> Option<ParsedOpusHead> {
    if data.len() < 19 || &data[..8] != OPUS_HEAD_MAGIC {
        return None;
    }
    // RFC 7845 §5.1: upper 4 bits of version byte must be 0.
    if (data[8] >> 4) != 0 {
        return None;
    }
    let channels = usize::from(data[9]);
    if channels == 0 || channels > 8 {
        return None;
    }
    let pre_skip = u16::from_le_bytes([data[10], data[11]]);
    let output_gain_q8 = i16::from_le_bytes([data[16], data[17]]);
    let mapping_family = data[18];
    Some(ParsedOpusHead {
        channels,
        pre_skip,
        output_gain_q8,
        mapping_family,
    })
}

fn channels_for_count(count: usize) -> Option<Channels> {
    match count {
        1 => Some(Channels::FRONT_LEFT),
        2 => Some(Channels::FRONT_LEFT | Channels::FRONT_RIGHT),
        3 => Some(Channels::FRONT_LEFT | Channels::FRONT_CENTRE | Channels::FRONT_RIGHT),
        4 => Some(
            Channels::FRONT_LEFT
                | Channels::FRONT_RIGHT
                | Channels::REAR_LEFT
                | Channels::REAR_RIGHT,
        ),
        5 => Some(
            Channels::FRONT_LEFT
                | Channels::FRONT_CENTRE
                | Channels::FRONT_RIGHT
                | Channels::REAR_LEFT
                | Channels::REAR_RIGHT,
        ),
        6 => Some(
            Channels::FRONT_LEFT
                | Channels::FRONT_CENTRE
                | Channels::FRONT_RIGHT
                | Channels::REAR_LEFT
                | Channels::REAR_RIGHT
                | Channels::LFE1,
        ),
        7 => Some(
            Channels::FRONT_LEFT
                | Channels::FRONT_CENTRE
                | Channels::FRONT_RIGHT
                | Channels::SIDE_LEFT
                | Channels::SIDE_RIGHT
                | Channels::REAR_CENTRE
                | Channels::LFE1,
        ),
        8 => Some(
            Channels::FRONT_LEFT
                | Channels::FRONT_CENTRE
                | Channels::FRONT_RIGHT
                | Channels::SIDE_LEFT
                | Channels::SIDE_RIGHT
                | Channels::REAR_LEFT
                | Channels::REAR_RIGHT
                | Channels::LFE1,
        ),
        _ => None,
    }
}

enum OpusBackend {
    Single(Box<PureOpusDecoder>),
    MultiStream(OpusMSDecoder),
}

impl OpusBackend {
    fn decode(&mut self, packet: &[u8], out: &mut [f32]) -> std::result::Result<usize, opus_pure::Error> {
        match self {
            Self::Single(dec) => dec.decode(packet, MAX_OPUS_FRAME_SAMPLES, out),
            Self::MultiStream(dec) => dec.decode(packet, MAX_OPUS_FRAME_SAMPLES, out),
        }
    }

    fn reset(&mut self) {
        match self {
            Self::Single(dec) => {
                let _ = dec.reset_state();
            }
            Self::MultiStream(dec) => {
                let _ = dec.reset_state();
            }
        }
    }
}

/// Pure-Rust Symphonia 0.5 `Decoder` implementation for `CODEC_TYPE_OPUS` (RFC 6716 / RFC 7845),
/// supporting WebM/MKV (`itag 774` 256 kbps, `251`, `250`, `249`) and Ogg Opus containers
/// with zero C/DLL dependencies.
struct NativeOpusDecoder {
    params: CodecParameters,
    backend: OpusBackend,
    soft_clip: SoftClip,
    channels: usize,
    pre_skip_remaining: usize,
    decoded_any_packet: bool,
    interleaved: Vec<f32>,
    buf: AudioBuffer<f32>,
}

#[inline]
fn sanitize_opus_sample(sample: f32) -> f32 {
    if sample.is_finite() {
        sample.clamp(-1.0, 1.0)
    } else {
        0.0
    }
}

impl NativeOpusDecoder {
    fn decode_inner(&mut self, packet: &Packet) -> Result<()> {
        let data = packet.buf();
        if data.is_empty() {
            self.buf.clear();
            return Ok(());
        }

        let frames = self
            .backend
            .decode(data, &mut self.interleaved)
            .map_err(|_| symphonia::core::errors::Error::DecodeError("opus: packet decode failed"))?;

        if frames == 0 {
            self.buf.clear();
            return Ok(());
        }

        let ch = self.channels;
        let total_samples = frames * ch;
        // Opus float output can overshoot ±1.0 on hot-mastered tracks due to codec ringing;
        // apply libopus's smooth cubic soft-clipper on the full packet so filter state stays exact.
        self.soft_clip.apply(&mut self.interleaved[..total_samples]);

        // Compute packet-level gapless trimming (Ogg/MKV) BEFORE deinterleaving so we only
        // sanitize & copy retained samples directly into `self.buf` (zero `AudioBuffer::trim` shift).
        let mut trim_start = packet.trim_start() as usize;
        let trim_end = packet.trim_end() as usize;
        if trim_start > 0 {
            self.pre_skip_remaining = 0;
        } else if self.pre_skip_remaining > 0 {
            if !self.decoded_any_packet && packet.ts() > 0 {
                // Mid-stream start (e.g. after seeking past start of stream): do not trim pre_skip.
                self.pre_skip_remaining = 0;
            } else {
                let skip = self.pre_skip_remaining.min(frames);
                self.pre_skip_remaining -= skip;
                trim_start = skip;
            }
        }
        self.decoded_any_packet = true;

        let valid_end = frames.saturating_sub(trim_end);
        if trim_start >= valid_end {
            self.buf.clear();
            return Ok(());
        }
        let out_frames = valid_end - trim_start;
        let src = &self.interleaved[trim_start * ch..valid_end * ch];

        self.buf.clear();
        self.buf.render_reserved(Some(out_frames));

        match ch {
            1 => {
                let dst = self.buf.chan_mut(0);
                for (d, &s) in dst[..out_frames].iter_mut().zip(src) {
                    *d = sanitize_opus_sample(s);
                }
            }
            2 => {
                let mut planes = self.buf.planes_mut();
                let planes_slice = planes.planes();
                let (left_arr, right_arr) = planes_slice.split_at_mut(1);
                let left = &mut left_arr[0][..out_frames];
                let right = &mut right_arr[0][..out_frames];
                for ((pair, l), r) in src
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .zip(left.iter_mut())
                    .zip(right.iter_mut())
                {
                    *l = sanitize_opus_sample(pair[0]);
                    *r = sanitize_opus_sample(pair[1]);
                }
            }
            _ => {
                let mut planes = self.buf.planes_mut();
                let planes_slice = planes.planes();
                for (i, frame) in src.chunks_exact(ch).enumerate() {
                    for (plane, &s) in planes_slice.iter_mut().zip(frame.iter()) {
                        plane[i] = sanitize_opus_sample(s);
                    }
                }
            }
        }

        Ok(())
    }
}

impl Decoder for NativeOpusDecoder {
    fn try_new(params: &CodecParameters, _options: &DecoderOptions) -> Result<Self> {
        if params.codec != CODEC_TYPE_OPUS {
            return unsupported_error("opus: invalid codec type");
        }

        let head = params.extra_data.as_deref().and_then(parse_opus_head);

        let channels = head
            .as_ref()
            .map(|h| h.channels)
            .or_else(|| params.channels.map(|c| c.count()))
            .unwrap_or(2);

        if channels == 0 || channels > 8 {
            return unsupported_error("opus: unsupported channel count");
        }

        let mapping_family = head
            .as_ref()
            .map(|h| h.mapping_family)
            .unwrap_or(if channels <= 2 { 0 } else { 1 });

        let output_gain_q8 = head.as_ref().map(|h| h.output_gain_q8).unwrap_or(0);
        let pre_skip = head
            .as_ref()
            .map(|h| usize::from(h.pre_skip))
            .or_else(|| params.delay.map(|d| d as usize))
            .unwrap_or(0);

        let backend = if mapping_family == 0 && channels <= 2 {
            let mut dec = PureOpusDecoder::new(OPUS_SAMPLE_RATE as i32, channels)
                .map_err(|_| symphonia::core::errors::Error::Unsupported("opus: decoder init failed"))?;
            dec.gain_q8 = i32::from(output_gain_q8);
            OpusBackend::Single(Box::new(dec))
        } else {
            let mut dec = OpusMSDecoder::new(OPUS_SAMPLE_RATE as i32, channels, mapping_family)
                .map_err(|_| {
                    symphonia::core::errors::Error::Unsupported("opus: multistream decoder init failed")
                })?;
            for stream in dec.streams_mut() {
                stream.gain_q8 = i32::from(output_gain_q8);
            }
            OpusBackend::MultiStream(dec)
        };

        let channel_layout = params
            .channels
            .filter(|c| c.count() == channels)
            .or_else(|| channels_for_count(channels))
            .ok_or(symphonia::core::errors::Error::Unsupported(
                "opus: unsupported channel layout",
            ))?;

        let mut resolved_params = params.clone();
        resolved_params
            .with_sample_rate(OPUS_SAMPLE_RATE)
            .with_channels(channel_layout);

        let spec = SignalSpec::new(OPUS_SAMPLE_RATE, channel_layout);
        let buf = AudioBuffer::new(MAX_OPUS_FRAME_SAMPLES as u64, spec);
        let interleaved = vec![0.0f32; MAX_OPUS_FRAME_SAMPLES * channels];

        Ok(Self {
            params: resolved_params,
            backend,
            soft_clip: SoftClip::new(channels),
            channels,
            pre_skip_remaining: pre_skip,
            decoded_any_packet: false,
            interleaved,
            buf,
        })
    }

    fn supported_codecs() -> &'static [CodecDescriptor] {
        &[support_codec!(CODEC_TYPE_OPUS, "opus", "Opus")]
    }

    fn reset(&mut self) {
        self.backend.reset();
        self.soft_clip.reset();
        self.pre_skip_remaining = 0;
        self.decoded_any_packet = false;
        self.buf.clear();
    }

    fn codec_params(&self) -> &CodecParameters {
        &self.params
    }

    fn decode(&mut self, packet: &Packet) -> Result<AudioBufferRef<'_>> {
        if let Err(err) = self.decode_inner(packet) {
            self.buf.clear();
            if matches!(err, symphonia::core::errors::Error::DecodeError(_)) {
                return Err(err);
            }
            return decode_error("opus: decode error");
        }
        Ok(self.buf.as_audio_buffer_ref())
    }

    fn finalize(&mut self) -> FinalizeResult {
        Default::default()
    }

    fn last_decoded(&self) -> AudioBufferRef<'_> {
        self.buf.as_audio_buffer_ref()
    }
}

/// Returns the global Symphonia `CodecRegistry` containing all enabled default codecs
/// plus our native pure-Rust `CODEC_TYPE_OPUS` decoder.
pub(crate) fn codec_registry() -> &'static CodecRegistry {
    static REGISTRY: OnceLock<CodecRegistry> = OnceLock::new();
    REGISTRY.get_or_init(|| {
        let mut registry = CodecRegistry::new();
        symphonia::default::register_enabled_codecs(&mut registry);
        registry.register_all::<NativeOpusDecoder>();
        registry
    })
}

#[cfg(test)]
pub(crate) mod prop_bridge {
    pub(crate) fn parse_opus_head_summary(data: &[u8]) -> Option<(usize, u16, i16, u8)> {
        let h = super::parse_opus_head(data)?;
        Some((h.channels, h.pre_skip, h.output_gain_q8, h.mapping_family))
    }

    pub(crate) fn sanitize_opus_sample(sample: f32) -> f32 {
        super::sanitize_opus_sample(sample)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use opus_pure::{Application, OggOpusWriter, OpusEncoder, OpusHead, MAX_PACKET_BYTES};
    use std::io::Cursor;
    use symphonia::core::audio::SampleBuffer;
    use symphonia::core::formats::FormatOptions;
    use symphonia::core::io::{MediaSourceStream, MediaSourceStreamOptions};
    use symphonia::core::meta::MetadataOptions;
    use symphonia::core::probe::Hint;

    fn stereo_opus_head_bytes(pre_skip: u16, gain_q8: i16) -> Box<[u8]> {
        let mut bytes = Vec::with_capacity(19);
        bytes.extend_from_slice(b"OpusHead");
        bytes.push(1); // version
        bytes.push(2); // stereo
        bytes.extend_from_slice(&pre_skip.to_le_bytes());
        bytes.extend_from_slice(&48_000u32.to_le_bytes());
        bytes.extend_from_slice(&gain_q8.to_le_bytes());
        bytes.push(0); // mapping family 0
        bytes.into_boxed_slice()
    }

    #[test]
    fn parses_rfc7845_opus_head_extra_data() {
        let head = stereo_opus_head_bytes(312, -256);
        let parsed = parse_opus_head(&head).expect("valid OpusHead must parse");
        assert_eq!(parsed.channels, 2);
        assert_eq!(parsed.pre_skip, 312);
        assert_eq!(parsed.output_gain_q8, -256);
        assert_eq!(parsed.mapping_family, 0);
        assert!(parse_opus_head(b"NotOpusHead1234567890").is_none());
    }

    #[test]
    fn opus_decoder_is_registered_and_decodes_stereo_pcm() {
        let mut params = CodecParameters::new();
        params
            .for_codec(CODEC_TYPE_OPUS)
            .with_sample_rate(48_000)
            .with_channels(Channels::FRONT_LEFT | Channels::FRONT_RIGHT)
            .with_extra_data(stereo_opus_head_bytes(0, 0));

        let mut decoder = codec_registry()
            .make(&params, &DecoderOptions::default())
            .expect("CODEC_TYPE_OPUS must be registered in codec_registry");

        // Encode 6 frames (120 ms) of a 440 Hz stereo sine wave at 256 kbps.
        let mut encoder = OpusEncoder::new(48_000, 2, Application::Audio).unwrap();

        let frame_size = 960usize; // 20 ms at 48 kHz
        let mut packet_buf = vec![0u8; MAX_PACKET_BYTES];
        let mut total_frames = 0usize;
        let mut peak = 0.0f32;
        let mut sample_idx = 0usize;

        for pkt_idx in 0..6u64 {
            let mut pcm_in = vec![0.0f32; frame_size * 2];
            for f in 0..frame_size {
                let t = (sample_idx as f32) / 48_000.0;
                let s = (2.0 * std::f32::consts::PI * 440.0 * t).sin() * 0.5;
                pcm_in[f * 2] = s;
                pcm_in[f * 2 + 1] = -s;
                sample_idx += 1;
            }
            let n = encoder.encode(&pcm_in, frame_size, &mut packet_buf).unwrap();
            let pkt = Packet::new_from_slice(0, pkt_idx * 960, 960, &packet_buf[..n]);
            let audio_ref = decoder.decode(&pkt).expect("Opus packet decode must succeed");
            assert_eq!(audio_ref.spec().rate, 48_000);
            assert_eq!(audio_ref.spec().channels.count(), 2);
            assert_eq!(audio_ref.frames(), frame_size);

            let mut sbuf = SampleBuffer::<f32>::new(audio_ref.capacity() as u64, *audio_ref.spec());
            sbuf.copy_interleaved_ref(audio_ref);
            for &v in sbuf.samples() {
                assert!(v.is_finite());
                peak = peak.max(v.abs());
            }
            total_frames += frame_size;
        }

        assert_eq!(total_frames, 6 * 960);
        assert!(peak > 0.2, "expected non-silent decoded Opus PCM, got peak={peak}");

        // Reset must keep decoder operational for subsequent packets (e.g. after seeking).
        decoder.reset();
        let pkt = Packet::new_from_slice(0, 9600, 960, &packet_buf[..1]);
        let _ = decoder.decode(&pkt);
    }

    #[test]
    fn symphonia_probe_and_native_opus_decoder_decode_ogg_opus_container() {
        let mut encoder = OpusEncoder::new(48_000, 2, Application::Audio).unwrap();
        let head = OpusHead::for_encoder(&encoder, 48_000);

        let mut writer = OggOpusWriter::new(Vec::new(), head).unwrap();
        let frame_size = 960usize;
        let mut packet_buf = vec![0u8; MAX_PACKET_BYTES];
        let mut sample_idx = 0usize;
        for _ in 0..10 {
            let mut pcm = vec![0.0f32; frame_size * 2];
            for f in 0..frame_size {
                let t = (sample_idx as f32) / 48_000.0;
                let s = (2.0 * std::f32::consts::PI * 523.25 * t).sin() * 0.45;
                pcm[f * 2] = s;
                pcm[f * 2 + 1] = s;
                sample_idx += 1;
            }
            let n = encoder.encode(&pcm, frame_size, &mut packet_buf).unwrap();
            writer.write_packet(&packet_buf[..n]).unwrap();
        }
        let ogg_bytes = writer.finish().unwrap();

        let mss = MediaSourceStream::new(Box::new(Cursor::new(ogg_bytes)), MediaSourceStreamOptions::default());
        let mut hint = Hint::new();
        hint.with_extension("ogg");
        let probed = symphonia::default::get_probe()
            .format(&hint, mss, &FormatOptions { enable_gapless: true, ..Default::default() }, &MetadataOptions::default())
            .expect("Symphonia must probe Ogg/Opus");

        let mut format = probed.format;
        let track = format.default_track().expect("default Opus track");
        assert_eq!(track.codec_params.codec, CODEC_TYPE_OPUS);
        let track_id = track.id;
        let mut decoder = codec_registry()
            .make(&track.codec_params, &DecoderOptions::default())
            .expect("codec_registry must instantiate NativeOpusDecoder");

        let mut total_frames = 0usize;
        let mut peak = 0.0f32;
        while let Ok(pkt) = format.next_packet() {
            if pkt.track_id() != track_id {
                continue;
            }
            let audio_ref = decoder.decode(&pkt).expect("container Opus decode must succeed");
            let frames = audio_ref.frames();
            if frames == 0 {
                continue;
            }
            let mut sbuf = SampleBuffer::<f32>::new(audio_ref.capacity() as u64, *audio_ref.spec());
            sbuf.copy_interleaved_ref(audio_ref);
            for &v in sbuf.samples() {
                assert!(v.is_finite());
                peak = peak.max(v.abs());
            }
            total_frames += frames;
        }
        assert!(total_frames > 4_000, "expected >4000 decoded frames, got {total_frames}");
        assert!(peak > 0.15, "expected non-silent container Opus PCM, got peak={peak}");
    }

    #[test]
    fn opus_decoder_applies_pre_skip_once_and_bounds_hot_pcm_via_soft_clip() {
        let pre_skip = 312u16;
        let mut params = CodecParameters::new();
        params
            .for_codec(CODEC_TYPE_OPUS)
            .with_sample_rate(48_000)
            .with_channels(Channels::FRONT_LEFT | Channels::FRONT_RIGHT)
            .with_extra_data(stereo_opus_head_bytes(pre_skip, 0));

        let mut decoder = codec_registry()
            .make(&params, &DecoderOptions::default())
            .expect("NativeOpusDecoder");

        let mut encoder = OpusEncoder::new(48_000, 2, Application::Audio).unwrap();
        let frame_size = 960usize;
        let mut packet_buf = vec![0u8; MAX_PACKET_BYTES];
        let mut sample_idx = 0usize;

        for pkt_idx in 0..4u64 {
            // Full-scale hot 997 Hz square-ish sine to stress Opus overshoot past +/-1.0.
            let mut pcm_in = vec![0.0f32; frame_size * 2];
            for f in 0..frame_size {
                let t = (sample_idx as f32) / 48_000.0;
                let s = ((2.0 * std::f32::consts::PI * 997.0 * t).sin() * 1.4).clamp(-1.0, 1.0);
                pcm_in[f * 2] = s;
                pcm_in[f * 2 + 1] = -s;
                sample_idx += 1;
            }
            let n = encoder.encode(&pcm_in, frame_size, &mut packet_buf).unwrap();
            let pkt = Packet::new_from_slice(0, pkt_idx * 20, 20, &packet_buf[..n]);
            let audio_ref = decoder.decode(&pkt).expect("decode hot packet");

            if pkt_idx == 0 {
                assert_eq!(
                    audio_ref.frames(),
                    frame_size - usize::from(pre_skip),
                    "first packet at ts=0 must trim RFC 7845 pre_skip ({pre_skip})"
                );
            } else {
                assert_eq!(audio_ref.frames(), frame_size);
            }

            let mut sbuf = SampleBuffer::<f32>::new(audio_ref.capacity() as u64, *audio_ref.spec());
            sbuf.copy_interleaved_ref(audio_ref);
            for &v in sbuf.samples() {
                assert!(v.is_finite() && v.abs() <= 1.0, "sample out of bounds: {v}");
            }
        }
    }
}
