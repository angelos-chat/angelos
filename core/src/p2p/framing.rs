//! Versioned binary IPC framing shared between Rust core (`core/src/p2p/`) and
//! `p2p-worklet/src/protocol.cjs` over Bare Kit IPC.
//!
//! Frame layout (9-byte fixed header + payload):
//!   - byte 0:    `type: u8`
//!   - bytes 1..5: `stream_id: u32be` (0 for CONTROL; >= 1 for stream frames)
//!   - bytes 5..9: `len: u32be` (<= MAX_FRAME_PAYLOAD = 65_536)
//!   - bytes 9..: `payload` (`len` bytes)

use std::collections::VecDeque;

use serde_json::Value;

use crate::error::{HermesError, Result};

pub const IPC_PROTOCOL_VERSION: u32 = 1;
pub const FRAME_HEADER_LEN: usize = 9;
pub const MAX_FRAME_PAYLOAD: usize = 64 * 1024; // 64 KiB
pub const INITIAL_STREAM_WINDOW: u32 = 256 * 1024; // 256 KiB
pub const WINDOW_REFILL_THRESHOLD: u32 = 64 * 1024; // 64 KiB
pub const GLOBAL_WORKLET_BUFFER_CAP: usize = 8 * 1024 * 1024; // 8 MiB

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum FrameType {
    Control = 0x01,
    Data = 0x02,
    Eof = 0x03,
    Reset = 0x04,
    WindowUpdate = 0x05,
}

impl FrameType {
    pub fn from_u8(b: u8) -> Option<Self> {
        match b {
            0x01 => Some(Self::Control),
            0x02 => Some(Self::Data),
            0x03 => Some(Self::Eof),
            0x04 => Some(Self::Reset),
            0x05 => Some(Self::WindowUpdate),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub kind: FrameType,
    pub stream_id: u32,
    pub payload: Vec<u8>,
}

/// Encode a single binary frame, enforcing framing invariants.
pub fn encode_frame(kind: FrameType, stream_id: u32, payload: &[u8]) -> Result<Vec<u8>> {
    if payload.len() > MAX_FRAME_PAYLOAD {
        return Err(HermesError::Protocol {
            message: format!(
                "P2P IPC frame payload {} exceeds max {}",
                payload.len(),
                MAX_FRAME_PAYLOAD
            ),
        });
    }
    match kind {
        FrameType::Control if stream_id != 0 => {
            return Err(HermesError::Protocol {
                message: "CONTROL frame must use stream_id 0".into(),
            });
        }
        FrameType::Data | FrameType::Eof | FrameType::Reset | FrameType::WindowUpdate
            if stream_id == 0 =>
        {
            return Err(HermesError::Protocol {
                message: format!("{kind:?} frame must use stream_id > 0"),
            });
        }
        FrameType::Eof if !payload.is_empty() => {
            return Err(HermesError::Protocol {
                message: "EOF frame must have empty payload".into(),
            });
        }
        FrameType::WindowUpdate if payload.len() != 4 => {
            return Err(HermesError::Protocol {
                message: "WINDOW_UPDATE frame must have 4-byte payload".into(),
            });
        }
        _ => {}
    }

    let mut out = Vec::with_capacity(FRAME_HEADER_LEN + payload.len());
    out.push(kind as u8);
    out.extend_from_slice(&stream_id.to_be_bytes());
    out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    out.extend_from_slice(payload);
    Ok(out)
}

/// Encode a JSON control message on stream 0.
pub fn encode_control(msg: &Value) -> Result<Vec<u8>> {
    let bytes = serde_json::to_vec(msg)?;
    encode_frame(FrameType::Control, 0, &bytes)
}

/// Encode a `WINDOW_UPDATE` frame granting `delta` bytes on `stream_id`.
pub fn encode_window_update(stream_id: u32, delta: u32) -> Result<Vec<u8>> {
    encode_frame(FrameType::WindowUpdate, stream_id, &delta.to_be_bytes())
}

/// Encode a `RESET` frame with an optional short UTF-8 reason.
pub fn encode_reset(stream_id: u32, reason: &str) -> Result<Vec<u8>> {
    let bytes = reason.as_bytes();
    let truncated = &bytes[..bytes.len().min(512)];
    encode_frame(FrameType::Reset, stream_id, truncated)
}

/// Encode an `EOF` (half-close) frame.
pub fn encode_eof(stream_id: u32) -> Result<Vec<u8>> {
    encode_frame(FrameType::Eof, stream_id, &[])
}

/// Incremental binary frame decoder for byte-oriented IPC streams (Bare.IPC).
#[derive(Debug, Default)]
pub struct FrameDecoder {
    buf: VecDeque<u8>,
}

impl FrameDecoder {
    pub fn new() -> Self {
        Self::default()
    }

    /// Append incoming IPC bytes and drain every complete frame.
    /// Returns `Err` on malformed header / oversized frame (caller should treat the worklet
    /// generation as broken and restart).
    pub fn push(&mut self, chunk: &[u8]) -> Result<Vec<Frame>> {
        if self.buf.len().saturating_add(chunk.len()) > GLOBAL_WORKLET_BUFFER_CAP + MAX_FRAME_PAYLOAD
        {
            return Err(HermesError::Protocol {
                message: "P2P IPC decoder buffer exceeded cap".into(),
            });
        }
        self.buf.extend(chunk);
        let mut frames = Vec::new();
        while self.buf.len() >= FRAME_HEADER_LEN {
            let mut hdr = [0u8; FRAME_HEADER_LEN];
            for (i, slot) in hdr.iter_mut().enumerate() {
                *slot = self.buf[i];
            }
            let kind = FrameType::from_u8(hdr[0]).ok_or_else(|| HermesError::Protocol {
                message: format!("unknown P2P IPC frame type 0x{:02x}", hdr[0]),
            })?;
            let stream_id = u32::from_be_bytes([hdr[1], hdr[2], hdr[3], hdr[4]]);
            let len = u32::from_be_bytes([hdr[5], hdr[6], hdr[7], hdr[8]]) as usize;
            if len > MAX_FRAME_PAYLOAD {
                return Err(HermesError::Protocol {
                    message: format!("P2P IPC frame length {len} exceeds max {MAX_FRAME_PAYLOAD}"),
                });
            }
            // Validate header invariants before waiting for full payload.
            match kind {
                FrameType::Control if stream_id != 0 => {
                    return Err(HermesError::Protocol {
                        message: "CONTROL frame received with non-zero stream_id".into(),
                    });
                }
                FrameType::Data | FrameType::Eof | FrameType::Reset | FrameType::WindowUpdate
                    if stream_id == 0 =>
                {
                    return Err(HermesError::Protocol {
                        message: format!("{kind:?} frame received with stream_id 0"),
                    });
                }
                FrameType::Eof if len != 0 => {
                    return Err(HermesError::Protocol {
                        message: format!("EOF frame received with non-empty length {len}"),
                    });
                }
                FrameType::WindowUpdate if len != 4 => {
                    return Err(HermesError::Protocol {
                        message: format!("WINDOW_UPDATE frame received with length {len} != 4"),
                    });
                }
                _ => {}
            }
            if self.buf.len() < FRAME_HEADER_LEN + len {
                break;
            }
            self.buf.drain(..FRAME_HEADER_LEN);
            let payload: Vec<u8> = self.buf.drain(..len).collect();
            frames.push(Frame {
                kind,
                stream_id,
                payload,
            });
        }
        Ok(frames)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn framing_roundtrips_across_arbitrary_splits() {
        let f1 = encode_control(&json!({"op": "ready", "proto": 1})).unwrap();
        let f2 = encode_frame(FrameType::Data, 7, b"hello world").unwrap();
        let f3 = encode_window_update(7, 65_536).unwrap();
        let f4 = encode_eof(7).unwrap();
        let f5 = encode_reset(9, "boom").unwrap();

        let mut combined = Vec::new();
        combined.extend_from_slice(&f1);
        combined.extend_from_slice(&f2);
        combined.extend_from_slice(&f3);
        combined.extend_from_slice(&f4);
        combined.extend_from_slice(&f5);

        let mut dec = FrameDecoder::new();
        let mut out = Vec::new();
        // Feed 3 bytes at a time to exercise split headers and split payloads.
        for chunk in combined.chunks(3) {
            out.extend(dec.push(chunk).unwrap());
        }
        assert_eq!(out.len(), 5);
        assert_eq!(out[0].kind, FrameType::Control);
        assert_eq!(out[0].stream_id, 0);
        assert_eq!(out[1].kind, FrameType::Data);
        assert_eq!(out[1].stream_id, 7);
        assert_eq!(out[1].payload, b"hello world");
        assert_eq!(out[2].kind, FrameType::WindowUpdate);
        assert_eq!(u32::from_be_bytes(out[2].payload.as_slice().try_into().unwrap()), 65_536);
        assert_eq!(out[3].kind, FrameType::Eof);
        assert_eq!(out[4].kind, FrameType::Reset);
        assert_eq!(out[4].payload, b"boom");
    }

    #[test]
    fn framing_rejects_oversized_and_invalid_headers() {
        let mut dec = FrameDecoder::new();
        let mut bad = vec![FrameType::Data as u8];
        bad.extend_from_slice(&1u32.to_be_bytes());
        bad.extend_from_slice(&((MAX_FRAME_PAYLOAD as u32) + 1).to_be_bytes());
        assert!(dec.push(&bad).is_err());

        let mut dec2 = FrameDecoder::new();
        let mut bad_ctrl = vec![FrameType::Control as u8];
        bad_ctrl.extend_from_slice(&1u32.to_be_bytes());
        bad_ctrl.extend_from_slice(&0u32.to_be_bytes());
        assert!(dec2.push(&bad_ctrl).is_err());
    }
}
