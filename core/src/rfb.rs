//! A view-only RFB 3.8 client (RFC 6143) for the Bot Screen, fed the raw bytes the gateway's
//! `/api/display/ws` bridge copies from the bot's TigerVNC Xvnc (`-SecurityTypes None`).
//!
//! The bridge's filter (`tools/bot_desktop/rfb_filter.py`) reads the client stream by position:
//! exactly 12 bytes of version, 1 byte of security choice, a 1-byte `ClientInit`, then whole
//! messages it can frame. So this client sends only `SetPixelFormat` (0), `SetEncodings` (2) and
//! `FramebufferUpdateRequest` (3), never input (4, 5, 6) or anything an advertised
//! pseudo-encoding would make the server expect (no Fence, Xvp, continuous updates, QEMU keys).
//!
//! Pixels: 32 bpp, depth 24, true colour, little-endian, red shift 16, green 8, blue 0. A pixel
//! then lands in memory as `B G R X`, which this module stores with `X = 0xFF`: CoreGraphics reads
//! it as `byteOrder32Little | noneSkipFirst` ([`crate::screen::ScreenPixelFormat`] turns it into
//! `R G B X` for Android as frames are handed over). Decoders: Raw, CopyRect, ZRLE (one zlib
//! stream for the whole connection), DesktopSize, ExtendedDesktopSize and LastRect.
//!
//! [`RfbClient::feed`] is synchronous and incremental: hand it each WebSocket payload as it comes
//! (RFB messages do not line up with frames); it decodes every whole message and returns the bytes
//! to send back.

use flate2::{Decompress, FlushDecompress};

/// The version this client speaks (and the only one it accepts from a server).
pub const PROTOCOL_VERSION: &[u8; 12] = b"RFB 003.008\n";
pub const SECURITY_NONE: u8 = 1;

pub const ENC_RAW: i32 = 0;
pub const ENC_COPY_RECT: i32 = 1;
pub const ENC_ZRLE: i32 = 16;
pub const ENC_LAST_RECT: i32 = -224;
pub const ENC_DESKTOP_SIZE: i32 = -223;
pub const ENC_EXTENDED_DESKTOP_SIZE: i32 = -308;
/// `SetEncodings`, in order of preference. Nothing here makes the server expect a client message
/// the bridge would refuse.
pub const ENCODINGS: [i32; 6] = [ENC_ZRLE, ENC_COPY_RECT, ENC_RAW, ENC_DESKTOP_SIZE, ENC_EXTENDED_DESKTOP_SIZE, ENC_LAST_RECT];

/// The largest framebuffer side accepted (Xvnc's own limit is far above any real geometry).
const MAX_SIDE: u32 = 8192;
/// The largest zlib payload one ZRLE rectangle may carry.
const MAX_ZRLE_BYTES: usize = 64 * 1024 * 1024;
/// A `ServerCutText` larger than this is refused (the screen runs `-SendCutText=0` anyway).
const MAX_CUT_TEXT: usize = 16 * 1024 * 1024;
const TILE: u32 = 64;

/// What went wrong with the server's stream. Ends the connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RfbError(pub String);

impl std::fmt::Display for RfbError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

fn fail<T>(message: impl Into<String>) -> Result<T, RfbError> {
    Err(RfbError(message.into()))
}

/// A rectangle in framebuffer pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl Rect {
    fn union(self, other: Rect) -> Rect {
        let x = self.x.min(other.x);
        let y = self.y.min(other.y);
        let right = (self.x + self.width).max(other.x + other.width);
        let bottom = (self.y + self.height).max(other.y + other.height);
        Rect { x, y, width: right - x, height: bottom - y }
    }
}

/// The decoded screen, `B G R 0xFF` per pixel, with the region changed since the last
/// [`Framebuffer::take_dirty`].
#[derive(Debug, Default)]
pub struct Framebuffer {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
    dirty: Option<Rect>,
}

impl Framebuffer {
    fn resize(&mut self, width: u32, height: u32) {
        self.width = width;
        self.height = height;
        self.pixels = [0u8, 0, 0, 0xFF].repeat((width * height) as usize);
        // The whole new screen, and nothing of the old one (it may have been larger).
        self.dirty = Some(Rect { x: 0, y: 0, width, height });
    }

    /// `rect` clipped to the framebuffer, or `None` when nothing of it is inside.
    fn clip(&self, rect: Rect) -> Option<Rect> {
        if rect.x >= self.width || rect.y >= self.height || rect.width == 0 || rect.height == 0 {
            return None;
        }
        let width = rect.width.min(self.width - rect.x);
        let height = rect.height.min(self.height - rect.y);
        Some(Rect { x: rect.x, y: rect.y, width, height })
    }

    fn mark(&mut self, rect: Rect) {
        if let Some(rect) = self.clip(rect) {
            self.dirty = Some(self.dirty.map_or(rect, |d| d.union(rect)));
        }
    }

    /// Copy `src` (`rect.width × rect.height` pixels, 4 bytes each, rows packed) in at `rect`,
    /// clipped to the framebuffer.
    fn blit(&mut self, rect: Rect, src: &[u8]) {
        let Some(clipped) = self.clip(rect) else { return };
        let src_stride = (rect.width * 4) as usize;
        let len = (clipped.width * 4) as usize;
        for row in 0..clipped.height {
            let from = row as usize * src_stride;
            let to = (((clipped.y + row) * self.width + clipped.x) * 4) as usize;
            self.pixels[to..to + len].copy_from_slice(&src[from..from + len]);
        }
        self.mark(clipped);
    }

    fn copy_rect(&mut self, src_x: u32, src_y: u32, dest: Rect) {
        let Some(from) = self.clip(Rect { x: src_x, y: src_y, ..dest }) else { return };
        let Some(to) = self.clip(Rect { width: from.width, height: from.height, ..dest }) else { return };
        let len = (to.width * 4) as usize;
        // Rows in an order that never reads a row this copy already overwrote.
        let rows: Box<dyn Iterator<Item = u32>> = if to.y > from.y { Box::new((0..to.height).rev()) } else { Box::new(0..to.height) };
        for row in rows {
            let a = (((from.y + row) * self.width + from.x) * 4) as usize;
            let b = (((to.y + row) * self.width + to.x) * 4) as usize;
            self.pixels.copy_within(a..a + len, b);
        }
        self.mark(to);
    }

    /// Mark the whole screen changed (the next [`Framebuffer::take_dirty`] covers all of it).
    pub fn mark_all(&mut self) {
        self.mark(Rect { x: 0, y: 0, width: self.width, height: self.height });
    }

    /// The changed region and its pixels (rows packed), clearing it.
    pub fn take_dirty(&mut self) -> Option<(Rect, Vec<u8>)> {
        let rect = self.dirty.take()?;
        Some((rect, self.region(rect)))
    }

    /// The pixels of `rect` (which must lie inside), rows packed.
    pub fn region(&self, rect: Rect) -> Vec<u8> {
        let len = (rect.width * 4) as usize;
        let mut out = Vec::with_capacity(len * rect.height as usize);
        for row in 0..rect.height {
            let at = (((rect.y + row) * self.width + rect.x) * 4) as usize;
            out.extend_from_slice(&self.pixels[at..at + len]);
        }
        out
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Version,
    SecurityTypes,
    SecurityResult,
    ServerInit,
    /// Between server messages.
    Idle,
    /// Inside a `FramebufferUpdate`, this many rectangles still to come (`None`: until `LastRect`).
    Update { remaining: Option<u16> },
}

/// The client's side of one RFB connection.
pub struct RfbClient {
    buf: Vec<u8>,
    at: usize,
    phase: Phase,
    zlib: Decompress,
    pub framebuffer: Framebuffer,
    /// The desktop's name from `ServerInit`.
    pub name: String,
    /// Complete `FramebufferUpdate`s decoded so far.
    pub updates: u64,
}

impl Default for RfbClient {
    fn default() -> Self {
        Self::new()
    }
}

impl RfbClient {
    pub fn new() -> Self {
        Self {
            buf: Vec::new(),
            at: 0,
            phase: Phase::Version,
            zlib: Decompress::new(true),
            framebuffer: Framebuffer::default(),
            name: String::new(),
            updates: 0,
        }
    }

    /// `ServerInit` arrived: the framebuffer has its size and updates are flowing.
    pub fn is_ready(&self) -> bool {
        matches!(self.phase, Phase::Idle | Phase::Update { .. })
    }

    pub fn size(&self) -> (u32, u32) {
        (self.framebuffer.width, self.framebuffer.height)
    }

    /// Take the server's next bytes; decode every whole message; return what to send back.
    pub fn feed(&mut self, data: &[u8]) -> Result<Vec<u8>, RfbError> {
        self.buf.extend_from_slice(data);
        let mut out = Vec::new();
        while self.step(&mut out)? {}
        // Drop what was consumed (the buffer only ever holds one unfinished message).
        if self.at > 0 {
            self.buf.drain(..self.at);
            self.at = 0;
        }
        Ok(out)
    }

    fn available(&self) -> &[u8] {
        &self.buf[self.at..]
    }

    /// One message (or handshake step) if its bytes are all here; `false` when more are needed.
    fn step(&mut self, out: &mut Vec<u8>) -> Result<bool, RfbError> {
        let data = self.available();
        match self.phase {
            Phase::Version => {
                let Some(head) = data.get(..12) else { return Ok(false) };
                if !head.starts_with(b"RFB ") || head[7] != b'.' || head[11] != b'\n' {
                    return fail("The screen did not answer as a VNC server.");
                }
                let number = |s: &[u8]| std::str::from_utf8(s).ok().and_then(|s| s.parse::<u32>().ok());
                let (major, minor) = (number(&head[4..7]), number(&head[8..11]));
                if major != Some(3) || minor.is_none_or(|m| m < 8) {
                    return fail(format!("The screen speaks {}, and this viewer needs RFB 3.8.", String::from_utf8_lossy(&head[..11])));
                }
                self.at += 12;
                out.extend_from_slice(PROTOCOL_VERSION);
                self.phase = Phase::SecurityTypes;
            }
            Phase::SecurityTypes => {
                let Some(&count) = data.first() else { return Ok(false) };
                if count == 0 {
                    let Some(reason) = reason_string(&data[1..]) else { return Ok(false) };
                    return fail(format!("The screen refused the connection: {reason}"));
                }
                let Some(types) = data.get(1..1 + count as usize) else { return Ok(false) };
                if !types.contains(&SECURITY_NONE) {
                    return fail("The screen asks for a password, and this viewer offers none.");
                }
                self.at += 1 + count as usize;
                out.push(SECURITY_NONE);
                self.phase = Phase::SecurityResult;
            }
            Phase::SecurityResult => {
                let Some(result) = data.get(..4) else { return Ok(false) };
                if u32_at(result, 0) != 0 {
                    let Some(reason) = reason_string(&data[4..]) else { return Ok(false) };
                    return fail(format!("The screen refused the connection: {reason}"));
                }
                self.at += 4;
                // ClientInit: shared, so the agent's own session is never disconnected.
                out.push(1);
                self.phase = Phase::ServerInit;
            }
            Phase::ServerInit => {
                let Some(head) = data.get(..24) else { return Ok(false) };
                let (width, height) = (u32::from(u16_at(head, 0)), u32::from(u16_at(head, 2)));
                let name_len = u32_at(head, 20) as usize;
                if name_len > 64 * 1024 {
                    return fail("The screen sent an oversized desktop name.");
                }
                let Some(name) = data.get(24..24 + name_len) else { return Ok(false) };
                self.name = String::from_utf8_lossy(name).into_owned();
                check_size(width, height)?;
                self.at += 24 + name_len;
                self.framebuffer.resize(width, height);
                out.extend_from_slice(&set_pixel_format());
                out.extend_from_slice(&set_encodings(&ENCODINGS));
                out.extend_from_slice(&update_request(false, width, height));
                self.phase = Phase::Idle;
            }
            Phase::Idle => return self.server_message(),
            Phase::Update { remaining: Some(0) } => {
                self.phase = Phase::Idle;
                self.updates += 1;
                let (width, height) = self.size();
                out.extend_from_slice(&update_request(true, width, height));
            }
            Phase::Update { remaining } => return self.rectangle(remaining),
        }
        Ok(true)
    }

    fn server_message(&mut self) -> Result<bool, RfbError> {
        let data = self.available();
        let Some(&kind) = data.first() else { return Ok(false) };
        let consumed = match kind {
            // FramebufferUpdate
            0 => {
                let Some(head) = data.get(..4) else { return Ok(false) };
                let count = u16_at(head, 2);
                self.phase = Phase::Update { remaining: if count == 0xFFFF { None } else { Some(count) } };
                4
            }
            // SetColourMapEntries: not sent to a true-colour client; framed and skipped.
            1 => {
                let Some(head) = data.get(..6) else { return Ok(false) };
                let len = 6 + 6 * u16_at(head, 4) as usize;
                if data.len() < len {
                    return Ok(false);
                }
                len
            }
            // Bell
            2 => 1,
            // ServerCutText: ignored (a viewer has no clipboard to fill).
            3 => {
                let Some(head) = data.get(..8) else { return Ok(false) };
                let len = (u32_at(head, 4) as i32).unsigned_abs() as usize;
                if len > MAX_CUT_TEXT {
                    return fail("The screen sent an oversized clipboard.");
                }
                if data.len() < 8 + len {
                    return Ok(false);
                }
                8 + len
            }
            // EndOfContinuousUpdates (TigerVNC): only after a request this client never sends.
            150 => 1,
            // ServerFence: likewise; framed so it cannot desynchronise the stream.
            248 => {
                let Some(head) = data.get(..9) else { return Ok(false) };
                let len = 9 + head[8] as usize;
                if data.len() < len {
                    return Ok(false);
                }
                len
            }
            other => return fail(format!("The screen sent an unknown message ({other}).")),
        };
        self.at += consumed;
        Ok(true)
    }

    fn rectangle(&mut self, remaining: Option<u16>) -> Result<bool, RfbError> {
        let data = self.available();
        let Some(head) = data.get(..12) else { return Ok(false) };
        let rect = Rect { x: u32::from(u16_at(head, 0)), y: u32::from(u16_at(head, 2)), width: u32::from(u16_at(head, 4)), height: u32::from(u16_at(head, 6)) };
        let encoding = u32_at(head, 8) as i32;
        let body = &data[12..];
        let area = rect.width as usize * rect.height as usize;
        let fb_area = self.framebuffer.width as usize * self.framebuffer.height as usize;
        let consumed = match encoding {
            ENC_RAW => {
                if area > fb_area {
                    return fail("The screen sent a rectangle larger than the screen.");
                }
                let Some(pixels) = body.get(..area * 4) else { return Ok(false) };
                let mut pixels = pixels.to_vec();
                for px in pixels.as_chunks_mut::<4>().0 {
                    px[3] = 0xFF;
                }
                self.framebuffer.blit(rect, &pixels);
                12 + area * 4
            }
            ENC_COPY_RECT => {
                let Some(src) = body.get(..4) else { return Ok(false) };
                self.framebuffer.copy_rect(u32::from(u16_at(src, 0)), u32::from(u16_at(src, 2)), rect);
                16
            }
            ENC_ZRLE => {
                let Some(len) = body.get(..4).map(|b| u32_at(b, 0) as usize) else { return Ok(false) };
                if len > MAX_ZRLE_BYTES || area > fb_area {
                    return fail("The screen sent an oversized ZRLE rectangle.");
                }
                let Some(compressed) = body.get(4..4 + len) else { return Ok(false) };
                let compressed = compressed.to_vec();
                self.zrle(rect, &compressed)?;
                16 + len
            }
            ENC_DESKTOP_SIZE => {
                check_size(rect.width, rect.height)?;
                self.framebuffer.resize(rect.width, rect.height);
                12
            }
            ENC_EXTENDED_DESKTOP_SIZE => {
                let Some(&screens) = body.first() else { return Ok(false) };
                let len = 4 + 16 * screens as usize;
                if body.len() < len {
                    return Ok(false);
                }
                // `y` is the status: non-zero answers a resize request (never sent here); the size
                // it names is still the current one.
                if (rect.width, rect.height) != self.size() && rect.width > 0 && rect.height > 0 {
                    check_size(rect.width, rect.height)?;
                    self.framebuffer.resize(rect.width, rect.height);
                }
                12 + len
            }
            ENC_LAST_RECT => {
                self.at += 12;
                self.phase = Phase::Update { remaining: Some(0) };
                return Ok(true);
            }
            other => return fail(format!("The screen used an encoding this viewer did not ask for ({other}).")),
        };
        self.at += consumed;
        self.phase = Phase::Update { remaining: remaining.map(|n| n - 1) };
        Ok(true)
    }

    /// One ZRLE rectangle: inflate its bytes on the connection's zlib stream, then paint its
    /// 64×64 tiles left to right, top to bottom.
    fn zrle(&mut self, rect: Rect, compressed: &[u8]) -> Result<(), RfbError> {
        let tiles = rect.width.div_ceil(TILE) as usize * rect.height.div_ceil(TILE) as usize;
        // The most a well-formed rectangle can inflate to: per tile its subencoding byte, a
        // 127-colour palette, and (plain RLE's worst case) 4 bytes a pixel.
        let limit = tiles * (1 + 127 * 3) + 4 * rect.width as usize * rect.height as usize;
        let data = self.inflate(compressed, limit)?;
        let mut cursor = Cursor { data: &data, at: 0 };
        let mut tile = Vec::with_capacity((TILE * TILE * 4) as usize);
        let mut ty = 0;
        while ty < rect.height {
            let th = TILE.min(rect.height - ty);
            let mut tx = 0;
            while tx < rect.width {
                let tw = TILE.min(rect.width - tx);
                zrle_tile(&mut cursor, tw, th, &mut tile)?;
                self.framebuffer.blit(Rect { x: rect.x + tx, y: rect.y + ty, width: tw, height: th }, &tile);
                tx += TILE;
            }
            ty += TILE;
        }
        Ok(())
    }

    fn inflate(&mut self, input: &[u8], limit: usize) -> Result<Vec<u8>, RfbError> {
        let mut out: Vec<u8> = Vec::with_capacity((input.len() * 4).max(4096).min(limit + 1));
        let mut used = 0;
        loop {
            if out.len() == out.capacity() {
                if out.len() > limit {
                    return fail("The screen sent a ZRLE rectangle that inflates past its size.");
                }
                let more = out.capacity().max(4096).min(limit + 1 - out.len());
                out.reserve_exact(more);
            }
            let (before_in, before_out) = (self.zlib.total_in(), self.zlib.total_out());
            self.zlib
                .decompress_vec(&input[used..], &mut out, FlushDecompress::Sync)
                .map_err(|e| RfbError(format!("The screen's ZRLE data is corrupt ({e}).")))?;
            let took = (self.zlib.total_in() - before_in) as usize;
            let made = (self.zlib.total_out() - before_out) as usize;
            used += took;
            if out.len() > limit {
                return fail("The screen sent a ZRLE rectangle that inflates past its size.");
            }
            if used >= input.len() && out.len() < out.capacity() {
                return Ok(out);
            }
            if took == 0 && made == 0 {
                if used >= input.len() {
                    return Ok(out);
                }
                return fail("The screen's ZRLE data stopped making progress.");
            }
        }
    }
}

struct Cursor<'a> {
    data: &'a [u8],
    at: usize,
}

impl Cursor<'_> {
    fn take(&mut self, n: usize) -> Result<&[u8], RfbError> {
        let Some(bytes) = self.data.get(self.at..self.at + n) else {
            return fail("The screen's ZRLE rectangle ended early.");
        };
        self.at += n;
        Ok(bytes)
    }

    fn byte(&mut self) -> Result<u8, RfbError> {
        Ok(self.take(1)?[0])
    }

    /// A CPIXEL of this pixel format: the 3 low bytes, `B G R`.
    fn cpixel(&mut self) -> Result<[u8; 4], RfbError> {
        let b = self.take(3)?;
        Ok([b[0], b[1], b[2], 0xFF])
    }

    /// A run length: one more than the sum of its bytes, each 255 but the last.
    fn run_length(&mut self, left: usize) -> Result<usize, RfbError> {
        let mut len = 1usize;
        loop {
            let b = self.byte()?;
            len += b as usize;
            if len > left {
                return fail("The screen's ZRLE run overflows its tile.");
            }
            if b != 255 {
                return Ok(len);
            }
        }
    }
}

/// Decode one tile (`tw × th`) into `out` (`B G R X`, rows packed).
fn zrle_tile(c: &mut Cursor, tw: u32, th: u32, out: &mut Vec<u8>) -> Result<(), RfbError> {
    let count = (tw * th) as usize;
    out.clear();
    let sub = c.byte()?;
    match sub {
        // Raw CPIXELs.
        0 => {
            for _ in 0..count {
                out.extend_from_slice(&c.cpixel()?);
            }
        }
        // Solid.
        1 => {
            let px = c.cpixel()?;
            for _ in 0..count {
                out.extend_from_slice(&px);
            }
        }
        // Packed palette: indices of 1, 2 or 4 bits, most significant first, rows byte-aligned.
        2..=16 => {
            let palette = (0..sub).map(|_| c.cpixel()).collect::<Result<Vec<_>, _>>()?;
            let bits = match sub {
                2 => 1,
                3 | 4 => 2,
                _ => 4,
            };
            let row_bytes = (tw as usize * bits).div_ceil(8);
            for _ in 0..th {
                let row = c.take(row_bytes)?;
                for x in 0..tw as usize {
                    let bit = x * bits;
                    let index = (row[bit / 8] >> (8 - bits - bit % 8)) & ((1 << bits) - 1);
                    let Some(px) = palette.get(index as usize) else {
                        return fail("The screen's ZRLE palette index is out of range.");
                    };
                    out.extend_from_slice(px);
                }
            }
        }
        // Plain RLE: CPIXEL then its run length.
        128 => {
            while out.len() < count * 4 {
                let px = c.cpixel()?;
                let len = c.run_length(count - out.len() / 4)?;
                for _ in 0..len {
                    out.extend_from_slice(&px);
                }
            }
        }
        // Palette RLE: an index byte; with its top bit set, a run length follows.
        130..=255 => {
            let palette = (0..sub - 128).map(|_| c.cpixel()).collect::<Result<Vec<_>, _>>()?;
            while out.len() < count * 4 {
                let index = c.byte()?;
                let len = if index & 0x80 != 0 { c.run_length(count - out.len() / 4)? } else { 1 };
                let Some(px) = palette.get((index & 0x7F) as usize) else {
                    return fail("The screen's ZRLE palette index is out of range.");
                };
                for _ in 0..len {
                    out.extend_from_slice(px);
                }
            }
        }
        other => return fail(format!("The screen used an unknown ZRLE tile type ({other}).")),
    }
    Ok(())
}

fn check_size(width: u32, height: u32) -> Result<(), RfbError> {
    if width == 0 || height == 0 || width > MAX_SIDE || height > MAX_SIDE {
        return fail(format!("The screen reported an unusable size ({width}×{height})."));
    }
    Ok(())
}

/// A `u32` length then that many bytes of text; `None` until all of it is here.
fn reason_string(data: &[u8]) -> Option<String> {
    let len = (u32_at(data.get(..4)?, 0) as usize).min(64 * 1024);
    Some(String::from_utf8_lossy(data.get(4..4 + len)?).trim().to_owned())
}

fn u16_at(b: &[u8], at: usize) -> u16 {
    u16::from_be_bytes([b[at], b[at + 1]])
}

fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_be_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

/// `SetPixelFormat` (20 bytes): 32 bpp, depth 24, little-endian true colour, shifts 16 / 8 / 0.
pub fn set_pixel_format() -> [u8; 20] {
    let mut m = [0u8; 20];
    m[4] = 32; // bits per pixel
    m[5] = 24; // depth
    m[6] = 0; // big-endian: no
    m[7] = 1; // true colour
    for at in [8, 10, 12] {
        m[at..at + 2].copy_from_slice(&255u16.to_be_bytes());
    }
    m[14] = 16; // red shift
    m[15] = 8; // green shift
    m[16] = 0; // blue shift
    m
}

/// `SetEncodings` (4 + 4n bytes).
pub fn set_encodings(encodings: &[i32]) -> Vec<u8> {
    let mut m = vec![2, 0];
    m.extend_from_slice(&(encodings.len() as u16).to_be_bytes());
    for e in encodings {
        m.extend_from_slice(&e.to_be_bytes());
    }
    m
}

/// `FramebufferUpdateRequest` (10 bytes) for the whole screen.
pub fn update_request(incremental: bool, width: u32, height: u32) -> [u8; 10] {
    let mut m = [0u8; 10];
    m[0] = 3;
    m[1] = u8::from(incremental);
    m[6..8].copy_from_slice(&(width.min(0xFFFF) as u16).to_be_bytes());
    m[8..10].copy_from_slice(&(height.min(0xFFFF) as u16).to_be_bytes());
    m
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::{Compress, Compression, FlushCompress};

    fn handshake(client: &mut RfbClient, width: u16, height: u16) -> Vec<u8> {
        let mut sent = client.feed(b"RFB 003.008\n").unwrap();
        sent.extend(client.feed(&[1, SECURITY_NONE]).unwrap());
        sent.extend(client.feed(&[0, 0, 0, 0]).unwrap());
        let mut init = Vec::new();
        init.extend_from_slice(&width.to_be_bytes());
        init.extend_from_slice(&height.to_be_bytes());
        init.extend_from_slice(&[32, 24, 0, 1, 0, 255, 0, 255, 0, 255, 16, 8, 0, 0, 0, 0]);
        init.extend_from_slice(&4u32.to_be_bytes());
        init.extend_from_slice(b"bot1");
        sent.extend(client.feed(&init).unwrap());
        sent
    }

    fn rect_header(x: u16, y: u16, w: u16, h: u16, enc: i32) -> Vec<u8> {
        let mut m = Vec::new();
        for v in [x, y, w, h] {
            m.extend_from_slice(&v.to_be_bytes());
        }
        m.extend_from_slice(&enc.to_be_bytes());
        m
    }

    fn px(fb: &Framebuffer, x: u32, y: u32) -> [u8; 4] {
        let at = ((y * fb.width + x) * 4) as usize;
        fb.pixels[at..at + 4].try_into().unwrap()
    }

    #[test]
    fn the_handshake_is_the_fixed_sequence_the_bridge_frames() {
        let mut client = RfbClient::new();
        let sent = handshake(&mut client, 4, 2);
        // 12 version + 1 security + 1 ClientInit (shared) + SetPixelFormat + SetEncodings + FBUR.
        assert_eq!(&sent[..12], PROTOCOL_VERSION);
        assert_eq!(sent[12..14], [SECURITY_NONE, 1]);
        assert_eq!(sent[14], 0);
        assert_eq!(sent[34], 2);
        let n = u16::from_be_bytes([sent[36], sent[37]]) as usize;
        assert_eq!(n, ENCODINGS.len());
        assert_eq!(&sent[38 + 4 * n..], &update_request(false, 4, 2));
        assert!(client.is_ready() && client.size() == (4, 2) && client.name == "bot1");
    }

    #[test]
    fn a_server_without_none_security_or_an_old_version_is_refused() {
        assert!(RfbClient::new().feed(b"RFB 003.003\n").is_err());
        let mut c = RfbClient::new();
        c.feed(b"RFB 003.008\n").unwrap();
        assert!(c.feed(&[1, 2]).unwrap_err().0.contains("password"));
    }

    #[test]
    fn raw_copyrect_and_split_feeds_decode() {
        let mut client = RfbClient::new();
        handshake(&mut client, 4, 2);
        let mut msg = vec![0, 0, 0, 2];
        msg.extend(rect_header(0, 0, 2, 1, ENC_RAW));
        msg.extend([1, 2, 3, 0, 4, 5, 6, 0]);
        msg.extend(rect_header(2, 1, 2, 1, ENC_COPY_RECT));
        msg.extend([0, 0, 0, 0]);
        // One byte at a time: messages never line up with frames.
        let mut sent = Vec::new();
        for b in &msg {
            sent.extend(client.feed(std::slice::from_ref(b)).unwrap());
        }
        assert_eq!(sent, update_request(true, 4, 2));
        assert_eq!(px(&client.framebuffer, 0, 0), [1, 2, 3, 0xFF]);
        assert_eq!(px(&client.framebuffer, 3, 1), [4, 5, 6, 0xFF]);
        assert_eq!(client.updates, 1);
    }

    #[test]
    fn zrle_tiles_share_one_zlib_stream() {
        let mut client = RfbClient::new();
        handshake(&mut client, 70, 2);
        let mut z = Compress::new(Compression::default(), true);
        let mut send = |client: &mut RfbClient, tiles: &[u8], rect: (u16, u16, u16, u16)| {
            let mut data = Vec::with_capacity(tiles.len() + 64);
            z.compress_vec(tiles, &mut data, FlushCompress::Sync).unwrap();
            let mut msg = vec![0, 0, 0, 1];
            msg.extend(rect_header(rect.0, rect.1, rect.2, rect.3, ENC_ZRLE));
            msg.extend((data.len() as u32).to_be_bytes());
            msg.extend(data);
            client.feed(&msg).unwrap();
        };
        // Two tiles across (64 + 6): a solid one, then a packed-palette one.
        let mut tiles = vec![1, 9, 8, 7];
        tiles.extend([2, 1, 1, 1, 2, 2, 2]);
        tiles.extend([0b0101_0000, 0b1010_0000]);
        send(&mut client, &tiles, (0, 0, 70, 2));
        assert_eq!(px(&client.framebuffer, 63, 1), [9, 8, 7, 0xFF]);
        assert_eq!(px(&client.framebuffer, 64, 0), [1, 1, 1, 0xFF]);
        assert_eq!(px(&client.framebuffer, 65, 0), [2, 2, 2, 0xFF]);
        assert_eq!(px(&client.framebuffer, 64, 1), [2, 2, 2, 0xFF]);
        // The second rectangle inflates on the same stream: plain RLE then palette RLE.
        let mut rle = vec![128, 5, 5, 5, 0];
        rle.extend([6, 6, 6, 0]);
        send(&mut client, &rle, (0, 0, 2, 1));
        assert_eq!(px(&client.framebuffer, 1, 0), [6, 6, 6, 0xFF]);
        let palette_rle = [130, 1, 1, 1, 3, 3, 3, 0x81, 1];
        send(&mut client, &palette_rle, (0, 1, 2, 1));
        assert_eq!(px(&client.framebuffer, 0, 1), [3, 3, 3, 0xFF]);
        assert_eq!(px(&client.framebuffer, 1, 1), [3, 3, 3, 0xFF]);
    }

    #[test]
    fn desktop_size_and_last_rect_resize_and_end_the_update() {
        let mut client = RfbClient::new();
        handshake(&mut client, 4, 2);
        client.framebuffer.take_dirty();
        let mut msg = vec![0, 0, 0xFF, 0xFF];
        msg.extend(rect_header(0, 0, 8, 6, ENC_DESKTOP_SIZE));
        msg.extend(rect_header(0, 0, 0, 0, ENC_LAST_RECT));
        let sent = client.feed(&msg).unwrap();
        assert_eq!(sent, update_request(true, 8, 6));
        assert_eq!(client.size(), (8, 6));
        let (rect, pixels) = client.framebuffer.take_dirty().unwrap();
        assert_eq!((rect.width, rect.height, pixels.len()), (8, 6, 8 * 6 * 4));
        let mut ext = vec![0, 0, 0, 1];
        ext.extend(rect_header(0, 0, 5, 5, ENC_EXTENDED_DESKTOP_SIZE));
        ext.extend([1, 0, 0, 0]);
        ext.extend([0u8; 16]);
        client.feed(&ext).unwrap();
        assert_eq!(client.size(), (5, 5));
    }

    #[test]
    fn an_unrequested_encoding_ends_the_stream() {
        let mut client = RfbClient::new();
        handshake(&mut client, 4, 2);
        let mut msg = vec![0, 0, 0, 1];
        msg.extend(rect_header(0, 0, 1, 1, 7));
        assert!(client.feed(&msg).is_err());
    }
}
