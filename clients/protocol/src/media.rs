//! Binary media frames: `[1 byte kind][8 bytes float64 ts][4 bytes uint32 seq][payload]`,
//! header big endian (struct `>BdI`, 13 bytes).
//!
//! Payload byte order:
//! - `ScreenFrame` (`1`, client -> brain): JPEG bytes.
//! - `AudioIn` (`2`, client -> brain): PCM16LE 24 kHz mono.
//! - `VoiceOut` (`3`, brain -> client): PCM16LE 24 kHz mono.

pub const HEADER_BYTES: usize = 13;
pub const AUDIO_SAMPLE_RATE_HZ: u32 = 24_000;
pub const AUDIO_CHANNELS: u16 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum MediaKind {
    /// Client -> brain JPEG screen frame.
    ScreenFrame = 1,
    /// Client -> brain PCM16LE 24 kHz mono audio.
    AudioIn = 2,
    /// Brain -> client PCM16LE 24 kHz mono agent voice.
    VoiceOut = 3,
}

impl MediaKind {
    pub fn from_byte(b: u8) -> Option<MediaKind> {
        match b {
            1 => Some(MediaKind::ScreenFrame),
            2 => Some(MediaKind::AudioIn),
            3 => Some(MediaKind::VoiceOut),
            _ => None,
        }
    }

    pub fn as_byte(self) -> u8 {
        self as u8
    }

    /// The name used in `protocol/freefall-protocol.v1.json` (`x-media.kinds`).
    pub fn wire_name(self) -> &'static str {
        match self {
            MediaKind::ScreenFrame => "screen_frame",
            MediaKind::AudioIn => "audio_in",
            MediaKind::VoiceOut => "voice_out",
        }
    }
}

/// Owned binary media frame carrying header fields and raw payload bytes.
#[derive(Debug, Clone, PartialEq)]
pub struct MediaFrame {
    pub kind: MediaKind,
    pub ts: f64,
    pub seq: u32,
    pub payload: Vec<u8>,
}

impl MediaFrame {
    pub fn new(kind: MediaKind, ts: f64, seq: u32, payload: Vec<u8>) -> Self {
        MediaFrame { kind, ts, seq, payload }
    }

    pub fn screen_frame(ts: f64, seq: u32, jpeg: Vec<u8>) -> Self {
        Self::new(MediaKind::ScreenFrame, ts, seq, jpeg)
    }

    pub fn audio_in(ts: f64, seq: u32, pcm16le: Vec<u8>) -> Self {
        Self::new(MediaKind::AudioIn, ts, seq, pcm16le)
    }

    pub fn voice_out(ts: f64, seq: u32, pcm16le: Vec<u8>) -> Self {
        Self::new(MediaKind::VoiceOut, ts, seq, pcm16le)
    }

    pub fn encode(&self) -> Vec<u8> {
        encode(self.kind, self.ts, self.seq, &self.payload)
    }

    pub fn decode(frame: &[u8]) -> Result<Self, String> {
        let (kind, ts, seq, payload) = decode(frame)?;
        Ok(MediaFrame {
            kind,
            ts,
            seq,
            payload: payload.to_vec(),
        })
    }
}

pub fn encode(kind: MediaKind, ts: f64, seq: u32, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(HEADER_BYTES + payload.len());
    out.push(kind as u8);
    out.extend_from_slice(&ts.to_be_bytes());
    out.extend_from_slice(&seq.to_be_bytes());
    out.extend_from_slice(payload);
    out
}

pub fn decode(frame: &[u8]) -> Result<(MediaKind, f64, u32, &[u8]), String> {
    if frame.len() < HEADER_BYTES {
        return Err("short media frame".into());
    }
    let kind = MediaKind::from_byte(frame[0]).ok_or("unknown media kind")?;
    let ts = f64::from_be_bytes(frame[1..9].try_into().unwrap());
    let seq = u32::from_be_bytes(frame[9..13].try_into().unwrap());
    if !ts.is_finite() || ts < 0.0 {
        return Err("invalid media timestamp".into());
    }
    Ok((kind, ts, seq, &frame[HEADER_BYTES..]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_all_three_kinds_matching_python_struct_layout() {
        // struct.pack(">BdI", 1, 0.5, 17)
        let f = encode(MediaKind::ScreenFrame, 0.5, 17, b"jpeg");
        assert_eq!(&f[..13], &[1, 0x3f, 0xe0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 17]);
        assert_eq!(decode(&f).unwrap(), (MediaKind::ScreenFrame, 0.5, 17, &b"jpeg"[..]));

        // struct.pack(">BdI", 2, 1.25, 42) + 24 kHz PCM16LE samples
        let pcm_in: [u8; 4] = [0x01, 0x00, 0xff, 0x7f];
        let audio = MediaFrame::audio_in(1.25, 42, pcm_in.to_vec());
        let raw_audio = audio.encode();
        assert_eq!(&raw_audio[..13], &[2, 0x3f, 0xf4, 0, 0, 0, 0, 0, 0, 0, 0, 0, 42]);
        assert_eq!(MediaFrame::decode(&raw_audio).unwrap(), audio);

        // struct.pack(">BdI", 3, 3.5, 7) + 24 kHz PCM16LE voice out
        let pcm_out: [u8; 4] = [0x00, 0x80, 0x34, 0x12];
        let voice = MediaFrame::voice_out(3.5, 7, pcm_out.to_vec());
        let raw_voice = voice.encode();
        assert_eq!(&raw_voice[..13], &[3, 0x40, 0x0c, 0, 0, 0, 0, 0, 0, 0, 0, 0, 7]);
        assert_eq!(MediaFrame::decode(&raw_voice).unwrap(), voice);
    }

    #[test]
    fn rejects_invalid_headers() {
        assert!(decode(&[]).is_err());
        assert!(decode(&[1u8; 12]).is_err());
        for bad_kind in [0u8, 4, 255] {
            let mut bad = encode(MediaKind::ScreenFrame, 0.0, 1, b"");
            bad[0] = bad_kind;
            assert!(decode(&bad).is_err(), "kind {bad_kind}");
        }
        assert!(decode(&encode(MediaKind::VoiceOut, f64::NAN, 1, b"")).is_err());
        assert!(decode(&encode(MediaKind::AudioIn, f64::INFINITY, 1, b"")).is_err());
        assert!(decode(&encode(MediaKind::ScreenFrame, -0.01, 1, b"")).is_err());
    }
}
