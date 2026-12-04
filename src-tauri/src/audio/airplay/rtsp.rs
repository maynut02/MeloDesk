use super::ZeroizingKey;
use chacha20poly1305::aead::{AeadInPlace, KeyInit};
use chacha20poly1305::{ChaCha20Poly1305, Key, Nonce, Tag};
use rand::Rng;
use std::collections::HashMap;
use std::fmt::Write as _;
use std::io::{self, Cursor};
use std::net::{IpAddr, SocketAddr};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::Mutex;

const MAX_HEADER_BYTES: usize = 16 * 1024;
const MAX_BODY_BYTES: usize = 1024 * 1024;
const MAX_HAP_RECORD: usize = 1024;
const MAX_BPLIST_EVENTS: usize = 4_096;
const MAX_BPLIST_DEPTH: usize = 16;
const MAX_BPLIST_OBJECTS: usize = 65_536;
const MAX_BPLIST_EXPANDED_BYTES: usize = 2 * 1024 * 1024;

#[derive(Debug, Clone)]
pub struct Message {
    pub first_line: String,
    pub headers: HashMap<String, String>,
    pub body: Vec<u8>,
}

impl Message {
    pub fn status(&self) -> u16 {
        self.first_line
            .split(' ')
            .nth(1)
            .and_then(|s| s.parse::<u16>().ok())
            .unwrap_or(0)
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        if name.bytes().any(|b| b.is_ascii_uppercase()) {
            self.headers
                .get(&name.to_ascii_lowercase())
                .map(String::as_str)
        } else {
            self.headers.get(name).map(String::as_str)
        }
    }
}

pub fn encode_plist(value: &plist::Value) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    value
        .to_writer_binary(&mut out)
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, format!("plist encode: {err}")))?;
    Ok(out)
}

fn read_bplist_be_uint(bytes: &[u8], pos: &mut usize, limit: usize, width: usize) -> io::Result<u64> {
    let end = pos
        .checked_add(width)
        .filter(|&e| e <= limit)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "Truncated binary plist"))?;
    let mut val = 0u64;
    for &b in &bytes[*pos..end] {
        val = (val << 8) | u64::from(b);
    }
    *pos = end;
    Ok(val)
}

fn read_bplist_object_len(
    bytes: &[u8],
    pos: &mut usize,
    limit: usize,
    low_nibble: u8,
) -> io::Result<u64> {
    if low_nibble != 0x0f {
        return Ok(u64::from(low_nibble));
    }
    let marker = read_bplist_be_uint(bytes, pos, limit, 1)? as u8;
    if (marker & 0xf0) != 0x10 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Invalid binary plist length marker",
        ));
    }
    let pow = marker & 0x0f;
    if pow > 3 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Unsupported binary plist length integer width",
        ));
    }
    read_bplist_be_uint(bytes, pos, limit, 1usize << pow)
}

/// Validates a binary plist (`bplist00`) before materializing `plist::Value`:
/// - Rejects XML/ASCII plists and invalid headers/trailers.
/// - Enforces max nesting depth (`MAX_BPLIST_DEPTH = 16`), max expanded event count
///   (`MAX_BPLIST_EVENTS = 4_096`), cycle detection, and max expanded byte size (`2 MiB`)
///   so shared-reference DAG bombs cannot freeze or OOM-abort the process.
fn validate_binary_plist_bounded(bytes: &[u8]) -> io::Result<()> {
    if bytes.len() < 40 || &bytes[..8] != b"bplist00" {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Expected binary plist (bplist00)",
        ));
    }
    let trailer_start = bytes.len() - 32;
    let offset_size = bytes[trailer_start + 6] as usize;
    let ref_size = bytes[trailer_start + 7] as usize;
    if !matches!(offset_size, 1 | 2 | 3 | 4 | 8) || !matches!(ref_size, 1 | 2 | 3 | 4 | 8) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Invalid binary plist trailer sizes",
        ));
    }

    let mut tpos = trailer_start + 8;
    let num_objects = read_bplist_be_uint(bytes, &mut tpos, bytes.len(), 8)?;
    let root_object = read_bplist_be_uint(bytes, &mut tpos, bytes.len(), 8)?;
    let offset_table_offset = read_bplist_be_uint(bytes, &mut tpos, bytes.len(), 8)?;

    if num_objects == 0 || num_objects > MAX_BPLIST_OBJECTS as u64 || root_object >= num_objects {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Invalid binary plist object counts",
        ));
    }
    let table_start = usize::try_from(offset_table_offset).map_err(|_| {
        io::Error::new(io::ErrorKind::InvalidData, "Invalid binary plist offset table")
    })?;
    let table_bytes = (num_objects as usize)
        .checked_mul(offset_size)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "Binary plist offset overflow"))?;
    let table_end = table_start
        .checked_add(table_bytes)
        .filter(|&e| table_start >= 8 && e <= trailer_start)
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "Binary plist offset table out of bounds",
            )
        })?;

    let mut offsets = Vec::with_capacity(num_objects as usize);
    let mut opos = table_start;
    for _ in 0..num_objects {
        let off = read_bplist_be_uint(bytes, &mut opos, table_end, offset_size)?;
        let off_usize = usize::try_from(off).map_err(|_| {
            io::Error::new(io::ErrorKind::InvalidData, "Binary plist object offset overflow")
        })?;
        if off_usize < 8 || off_usize >= trailer_start {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Binary plist object offset out of bounds",
            ));
        }
        offsets.push(off_usize);
    }

    let mut on_stack = vec![false; offsets.len()];
    let mut stack: Vec<(usize, Vec<usize>)> = Vec::with_capacity(MAX_BPLIST_DEPTH);
    let mut events = 0usize;
    let mut expanded_bytes = 0usize;

    let bump_event = |events: &mut usize| -> io::Result<()> {
        *events = events.saturating_add(1);
        if *events > MAX_BPLIST_EVENTS {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Binary plist exceeds maximum event count",
            ));
        }
        Ok(())
    };

    let visit = |obj_idx: usize,
                 events: &mut usize,
                 expanded_bytes: &mut usize,
                 on_stack: &mut [bool],
                 stack: &mut Vec<(usize, Vec<usize>)>|
     -> io::Result<()> {
        bump_event(events)?;
        let mut pos = offsets[obj_idx];
        let token = read_bplist_be_uint(bytes, &mut pos, trailer_start, 1)? as u8;
        let ty = token >> 4;
        let size = token & 0x0f;
        match (ty, size) {
            (0x0, 0x08 | 0x09) => Ok(()),
            (0x1, 0..=4) => {
                let width = 1usize << size;
                if pos.checked_add(width).is_none_or(|e| e > trailer_start) {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "Truncated binary plist integer",
                    ));
                }
                Ok(())
            }
            (0x2, 2 | 3) => {
                let width = 1usize << size;
                if pos.checked_add(width).is_none_or(|e| e > trailer_start) {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "Truncated binary plist float",
                    ));
                }
                Ok(())
            }
            (0x3, 3) => {
                if pos.checked_add(8).is_none_or(|e| e > trailer_start) {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "Truncated binary plist date",
                    ));
                }
                Ok(())
            }
            (0x4, n) | (0x5, n) => {
                let len = read_bplist_object_len(bytes, &mut pos, trailer_start, n)?;
                let len_usize = usize::try_from(len).map_err(|_| {
                    io::Error::new(io::ErrorKind::InvalidData, "Binary plist payload too large")
                })?;
                if pos.checked_add(len_usize).is_none_or(|e| e > trailer_start) {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "Truncated binary plist data/string",
                    ));
                }
                *expanded_bytes = expanded_bytes
                    .checked_add(len_usize)
                    .filter(|&b| b <= MAX_BPLIST_EXPANDED_BYTES)
                    .ok_or_else(|| {
                        io::Error::new(
                            io::ErrorKind::InvalidData,
                            "Binary plist expanded payload exceeds limit",
                        )
                    })?;
                Ok(())
            }
            (0x6, n) => {
                let code_units = read_bplist_object_len(bytes, &mut pos, trailer_start, n)?;
                let byte_len = usize::try_from(code_units)
                    .ok()
                    .and_then(|u| u.checked_mul(2))
                    .ok_or_else(|| {
                        io::Error::new(io::ErrorKind::InvalidData, "Binary plist UTF-16 length overflow")
                    })?;
                if pos.checked_add(byte_len).is_none_or(|e| e > trailer_start) {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "Truncated binary plist UTF-16 string",
                    ));
                }
                *expanded_bytes = expanded_bytes
                    .checked_add(byte_len.saturating_mul(2))
                    .filter(|&b| b <= MAX_BPLIST_EXPANDED_BYTES)
                    .ok_or_else(|| {
                        io::Error::new(
                            io::ErrorKind::InvalidData,
                            "Binary plist expanded payload exceeds limit",
                        )
                    })?;
                Ok(())
            }
            (0x8, n) if n < 8 => {
                let width = n as usize + 1;
                if pos.checked_add(width).is_none_or(|e| e > trailer_start) {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "Truncated binary plist UID",
                    ));
                }
                Ok(())
            }
            (0xa, n) | (0xd, n) => {
                if on_stack[obj_idx] {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "Recursive binary plist container",
                    ));
                }
                if stack.len() >= MAX_BPLIST_DEPTH {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "Binary plist nesting exceeds maximum depth",
                    ));
                }
                let count = read_bplist_object_len(bytes, &mut pos, trailer_start, n)?;
                let mult = if ty == 0xd { 2usize } else { 1usize };
                let total_refs = usize::try_from(count)
                    .ok()
                    .and_then(|c| c.checked_mul(mult))
                    .filter(|&c| c <= MAX_BPLIST_EVENTS)
                    .ok_or_else(|| {
                        io::Error::new(
                            io::ErrorKind::InvalidData,
                            "Binary plist container exceeds maximum event count",
                        )
                    })?;
                let mut children = Vec::with_capacity(total_refs);
                for _ in 0..total_refs {
                    let r = read_bplist_be_uint(bytes, &mut pos, trailer_start, ref_size)?;
                    let r_usize = usize::try_from(r)
                        .ok()
                        .filter(|&idx| idx < offsets.len())
                        .ok_or_else(|| {
                            io::Error::new(
                                io::ErrorKind::InvalidData,
                                "Binary plist object reference out of bounds",
                            )
                        })?;
                    children.push(r_usize);
                }
                children.reverse();
                on_stack[obj_idx] = true;
                stack.push((obj_idx, children));
                Ok(())
            }
            _ => Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Unsupported binary plist object marker",
            )),
        }
    };

    visit(
        root_object as usize,
        &mut events,
        &mut expanded_bytes,
        &mut on_stack,
        &mut stack,
    )?;

    while !stack.is_empty() {
        let next_child = stack.last_mut().and_then(|(_, children)| children.pop());
        if let Some(child_idx) = next_child {
            visit(
                child_idx,
                &mut events,
                &mut expanded_bytes,
                &mut on_stack,
                &mut stack,
            )?;
        } else if let Some((finished_idx, _)) = stack.pop() {
            on_stack[finished_idx] = false;
            bump_event(&mut events)?;
        }
    }

    Ok(())
}

/// Decodes a binary plist (`bplist00`) with strict depth, event-count, and payload-expansion caps.
/// Rejects XML/ASCII plists and exponential DAG bombs before materializing `plist::Value`.
pub fn decode_binary_plist_bounded(bytes: &[u8]) -> io::Result<plist::Value> {
    validate_binary_plist_bounded(bytes)?;
    plist::Value::from_reader(Cursor::new(bytes))
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, format!("plist decode: {err}")))
}

/// Framed TCP channel with optional HAP ChaCha20-Poly1305 1024-byte record encryption.
pub struct Wire {
    stream: TcpStream,
    local_addr: IpAddr,
    incoming: Vec<u8>,
    header_buf: Vec<u8>,
    pos: usize,
    avail: usize,
    read_counter: u64,
    write_counter: u64,
    reader: Option<ChaCha20Poly1305>,
    writer: Option<ChaCha20Poly1305>,
}

impl Wire {
    pub fn from_stream(stream: TcpStream) -> io::Result<Self> {
        let _ = stream.set_nodelay(true);
        let local_addr = stream.local_addr()?.ip();
        Ok(Self {
            stream,
            local_addr,
            incoming: vec![0u8; 8192],
            header_buf: Vec::with_capacity(512),
            pos: 0,
            avail: 0,
            read_counter: 0,
            write_counter: 0,
            reader: None,
            writer: None,
        })
    }

    pub async fn connect(addr: IpAddr, port: u16, timeout: Duration) -> io::Result<Self> {
        let sock_addr = SocketAddr::new(addr, port);
        let stream = tokio::time::timeout(timeout, TcpStream::connect(sock_addr))
            .await
            .map_err(|_| {
                io::Error::new(
                    io::ErrorKind::TimedOut,
                    "AirPlay 장치 연결 시간이 초과되었습니다",
                )
            })??;
        Self::from_stream(stream)
    }

    pub fn local_addr(&self) -> IpAddr {
        self.local_addr
    }

    pub fn encrypt(&mut self, output_key: ZeroizingKey, input_key: ZeroizingKey) -> io::Result<()> {
        if self.avail != self.pos || self.reader.is_some() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Encryption epoch changed with unread data",
            ));
        }
        self.writer = Some(ChaCha20Poly1305::new(Key::from_slice(&*output_key)));
        self.reader = Some(ChaCha20Poly1305::new(Key::from_slice(&*input_key)));
        Ok(())
    }

    async fn fill(&mut self) -> io::Result<()> {
        self.pos = 0;
        self.avail = 0;
        if let Some(ref cipher) = self.reader {
            let mut len_buf = [0u8; 2];
            self.stream.read_exact(&mut len_buf).await?;
            let count = u16::from_le_bytes(len_buf) as usize;
            if count == 0 || count > MAX_HAP_RECORD {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Invalid HAP record length",
                ));
            }
            // Read ciphertext + 16-byte Poly1305 tag directly into `self.incoming` (8192 B >= 1040 B)
            // so encrypted reads perform zero per-record heap allocations and zero extra copies.
            // `self.avail` stays 0 until authentication succeeds, preventing unauthenticated reads.
            let record = &mut self.incoming[..count + 16];
            self.stream.read_exact(record).await?;
            let mut nonce_bytes = [0u8; 12];
            let counter = self.read_counter;
            self.read_counter = counter.checked_add(1).ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidData, "HAP read nonce counter exhausted")
            })?;
            nonce_bytes[4..12].copy_from_slice(&counter.to_le_bytes());

            let (ct, tag_slice) = record.split_at_mut(count);
            let tag = Tag::from_slice(tag_slice);
            cipher
                .decrypt_in_place_detached(Nonce::from_slice(&nonce_bytes), &len_buf, ct, tag)
                .map_err(|_| {
                    io::Error::new(io::ErrorKind::InvalidData, "HAP record authentication failed")
                })?;
            self.avail = count;
        } else {
            let n = self.stream.read(&mut self.incoming).await?;
            if n == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "Receiver closed connection",
                ));
            }
            self.avail = n;
        }
        Ok(())
    }

    pub async fn read_message(&mut self) -> io::Result<Message> {
        self.read_message_with_limit(MAX_BODY_BYTES).await
    }

    pub async fn read_message_with_limit(&mut self, max_body_bytes: usize) -> io::Result<Message> {
        let body_limit = max_body_bytes.min(MAX_BODY_BYTES);
        self.header_buf.clear();
        'header: loop {
            let remaining_cap = MAX_HEADER_BYTES.saturating_sub(self.header_buf.len());
            if remaining_cap == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Header exceeds 16 KiB",
                ));
            }
            if self.pos == self.avail {
                self.fill().await?;
            }
            let avail_slice = &self.incoming[self.pos..self.avail];
            let take_limit = avail_slice.len().min(remaining_cap);
            let chunk = &avail_slice[..take_limit];

            // Fast slice scan for `\r\n\r\n` (handling splits across fill() boundaries first).
            let prev_len = self.header_buf.len();
            let check_tail = prev_len.min(3);
            for k in (1..=check_tail).rev() {
                let need = 4 - k;
                if need <= take_limit
                    && self.header_buf[prev_len - k..] == b"\r\n\r\n"[..k]
                    && chunk[..need] == b"\r\n\r\n"[k..]
                {
                    self.header_buf.extend_from_slice(&chunk[..need]);
                    self.pos += need;
                    break 'header;
                }
            }
            if let Some(idx) = chunk.windows(4).position(|w| w == b"\r\n\r\n") {
                let take = idx + 4;
                self.header_buf.extend_from_slice(&chunk[..take]);
                self.pos += take;
                break 'header;
            }
            self.header_buf.extend_from_slice(chunk);
            self.pos += take_limit;
        }

        let header_str = std::str::from_utf8(&self.header_buf[..self.header_buf.len() - 4])
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "Invalid UTF-8 header"))?;
        let mut lines = header_str.split("\r\n");
        let first_line = lines
            .next()
            .filter(|l| !l.trim().is_empty())
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "Empty response"))?;
        if first_line.bytes().any(|b| b == b'\r' || b == b'\n') {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Bare CR/LF in start line",
            ));
        }
        let first_line = first_line.to_string();

        let mut headers = HashMap::with_capacity(8);
        for line in lines {
            if line.bytes().any(|b| b == b'\r' || b == b'\n') {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Bare CR/LF in header line",
                ));
            }
            let Some(colon) = line.find(':') else {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Malformed response header",
                ));
            };
            let raw_name = &line[..colon];
            if raw_name.is_empty() || !raw_name.bytes().all(is_http_tchar) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Malformed response header",
                ));
            }
            let name = raw_name.to_ascii_lowercase();
            let value = line[colon + 1..]
                .trim_matches(|c| c == ' ' || c == '\t')
                .to_string();
            if let Some(existing) = headers.get(&name) {
                if existing != &value {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "Conflicting response headers",
                    ));
                }
            } else {
                headers.insert(name, value);
            }
        }

        if headers.contains_key("transfer-encoding") {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Unsupported transfer encoding",
            ));
        }

        let content_len = if let Some(text) = headers.get("content-length") {
            if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Invalid response length",
                ));
            }
            let parsed = text.parse::<usize>().map_err(|_| {
                io::Error::new(io::ErrorKind::InvalidData, "Invalid response length")
            })?;
            if parsed > body_limit {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Invalid response length",
                ));
            }
            parsed
        } else {
            0
        };

        let mut body = vec![0u8; content_len];
        let mut offset = 0usize;
        while offset < content_len {
            if self.pos == self.avail {
                self.fill().await?;
            }
            let take = (self.avail - self.pos).min(content_len - offset);
            body[offset..offset + take].copy_from_slice(&self.incoming[self.pos..self.pos + take]);
            self.pos += take;
            offset += take;
        }

        Ok(Message {
            first_line,
            headers,
            body,
        })
    }

    /// Coalesces `head` and `body` into minimal HAP encrypted records (typically 1 record & 1 TCP
    /// write instead of 2 under `TCP_NODELAY`), halving ChaCha20-Poly1305 AEAD calls and syscalls.
    pub async fn write_head_and_body(&mut self, mut head: &[u8], mut body: &[u8]) -> io::Result<()> {
        if let Some(ref cipher) = self.writer {
            let mut out = [0u8; MAX_HAP_RECORD + 18];
            while !head.is_empty() || !body.is_empty() {
                let mut count = 0usize;
                if !head.is_empty() {
                    let take = head.len().min(MAX_HAP_RECORD);
                    out[2..2 + take].copy_from_slice(&head[..take]);
                    head = &head[take..];
                    count += take;
                }
                if count < MAX_HAP_RECORD && !body.is_empty() {
                    let take = body.len().min(MAX_HAP_RECORD - count);
                    out[2 + count..2 + count + take].copy_from_slice(&body[..take]);
                    body = &body[take..];
                    count += take;
                }
                let len_bytes = (count as u16).to_le_bytes();
                out[0..2].copy_from_slice(&len_bytes);

                let mut nonce_bytes = [0u8; 12];
                let counter = self.write_counter;
                self.write_counter = counter.checked_add(1).ok_or_else(|| {
                    io::Error::other("HAP write nonce counter exhausted")
                })?;
                nonce_bytes[4..12].copy_from_slice(&counter.to_le_bytes());

                let tag = cipher
                    .encrypt_in_place_detached(
                        Nonce::from_slice(&nonce_bytes),
                        &len_bytes,
                        &mut out[2..2 + count],
                    )
                    .map_err(|_| io::Error::other("HAP record encryption failed"))?;
                out[2 + count..2 + count + 16].copy_from_slice(tag.as_slice());
                self.stream.write_all(&out[..count + 18]).await?;
            }
            Ok(())
        } else if body.is_empty() {
            self.stream.write_all(head).await
        } else if head.len() + body.len() <= MAX_HAP_RECORD {
            let mut combined = [0u8; MAX_HAP_RECORD];
            let hlen = head.len();
            combined[..hlen].copy_from_slice(head);
            combined[hlen..hlen + body.len()].copy_from_slice(body);
            self.stream.write_all(&combined[..hlen + body.len()]).await
        } else {
            self.stream.write_all(head).await?;
            self.stream.write_all(body).await
        }
    }

    pub async fn reply(&mut self, request: &Message, status: u16, body: Option<&[u8]>) -> io::Result<()> {
        let body = body.unwrap_or(&[]);
        let protocol = match request.first_line.split(' ').next_back() {
            Some("RTSP/1.0") => "RTSP/1.0",
            _ => "HTTP/1.1",
        };
        let reason = match status {
            200 => "OK",
            403 => "Forbidden",
            _ => "Not Found",
        };
        let mut head = String::with_capacity(200);
        let _ = write!(head, "{protocol} {status} {reason}\r\n");
        if let Some(cseq) = request.header("cseq") {
            if !cseq.is_empty() && cseq.len() <= 10 && cseq.bytes().all(|b| b.is_ascii_digit()) {
                let _ = write!(head, "CSeq: {cseq}\r\n");
            }
        }
        let _ = write!(
            head,
            "Server: MeloDesk\r\nContent-Type: application/x-apple-binary-plist\r\nContent-Length: {}\r\nAudio-Latency: 0\r\n\r\n",
            body.len()
        );
        self.write_head_and_body(head.as_bytes(), body).await
    }
}

struct RtspInner {
    wire: Option<Wire>,
    head_buf: String,
    sequence: u32,
    broken: bool,
}

pub struct Rtsp {
    inner: Mutex<RtspInner>,
    local_addr: IpAddr,
    dacp_id: String,
    active_remote: String,
    session_id: u32,
}

impl Rtsp {
    pub fn new(wire: Wire) -> Self {
        let local_addr = wire.local_addr();
        let mut rng = rand::thread_rng();
        let mut dacp_bytes = [0u8; 8];
        rng.fill(&mut dacp_bytes);
        let dacp_id = hex::encode_upper(dacp_bytes);
        let active_remote = rng.gen_range(1..i32::MAX).to_string();
        let session_id = rng.gen_range(1..i32::MAX as u32);
        Self {
            inner: Mutex::new(RtspInner {
                wire: Some(wire),
                head_buf: String::with_capacity(320),
                sequence: 0,
                broken: false,
            }),
            local_addr,
            dacp_id,
            active_remote,
            session_id,
        }
    }

    pub fn local_addr(&self) -> IpAddr {
        self.local_addr
    }

    pub fn dacp_id(&self) -> &str {
        &self.dacp_id
    }

    pub fn active_remote(&self) -> &str {
        &self.active_remote
    }

    pub fn session_id(&self) -> u32 {
        self.session_id
    }

    pub async fn encrypt(&self, output_key: ZeroizingKey, input_key: ZeroizingKey) -> io::Result<()> {
        let mut guard = self.inner.lock().await;
        let Some(wire) = guard.wire.as_mut() else {
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "Control channel is closed",
            ));
        };
        wire.encrypt(output_key, input_key)
    }

    pub async fn send(
        &self,
        method: &str,
        path: Option<&str>,
        body: Option<&[u8]>,
        content_type: Option<&str>,
        headers: &[(&str, &str)],
        require_success: bool,
    ) -> io::Result<Message> {
        self.send_with_timeout(
            method,
            path,
            body,
            content_type,
            headers,
            require_success,
            Duration::from_secs(6),
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn send_with_timeout(
        &self,
        method: &str,
        path: Option<&str>,
        body: Option<&[u8]>,
        content_type: Option<&str>,
        headers: &[(&str, &str)],
        require_success: bool,
        timeout: Duration,
    ) -> io::Result<Message> {
        let mut guard = tokio::time::timeout(timeout, self.inner.lock())
            .await
            .map_err(|_| {
                io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!("HomePod {method} 대기 시간 초과"),
                )
            })?;

        if guard.broken || guard.wire.is_none() {
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "Control channel is closed",
            ));
        }

        guard.sequence = next_cseq(guard.sequence);
        let seq = guard.sequence;

        guard.head_buf.clear();
        if let Some(p) = path {
            let _ = write!(guard.head_buf, "{method} {p} RTSP/1.0\r\n");
        } else {
            let _ = write!(
                guard.head_buf,
                "{method} rtsp://{}/{} RTSP/1.0\r\n",
                self.local_addr, self.session_id
            );
        }
        let is_encrypted = guard
            .wire
            .as_ref()
            .is_some_and(|w| w.writer.is_some() && w.reader.is_some());
        let _ = write!(
            guard.head_buf,
            "CSeq: {seq}\r\n\
             User-Agent: AirPlay/745.83\r\n\
             X-Apple-Client-Name: MeloDesk\r\n"
        );
        // Only transmit DACP-ID / Active-Remote after HAP transport encryption is active,
        // preventing passive LAN sniffers from capturing the DACP auth token pre-pairing.
        if is_encrypted {
            let _ = write!(
                guard.head_buf,
                "DACP-ID: {}\r\n\
                 Client-Instance: {}\r\n\
                 Active-Remote: {}\r\n",
                self.dacp_id, self.dacp_id, self.active_remote
            );
        }
        for &(k, v) in headers {
            guard.head_buf.push_str(k);
            guard.head_buf.push_str(": ");
            guard.head_buf.push_str(v);
            guard.head_buf.push_str("\r\n");
        }
        if let Some(ct) = content_type {
            guard.head_buf.push_str("Content-Type: ");
            guard.head_buf.push_str(ct);
            guard.head_buf.push_str("\r\n");
        }
        let body_bytes = body.unwrap_or(&[]);
        let _ = write!(
            guard.head_buf,
            "Content-Length: {}\r\n\r\n",
            body_bytes.len()
        );

        // Guard cancellation/timeout safety: mark channel broken until exchange succeeds.
        guard.broken = true;
        let inner_ref = &mut *guard;
        let head_bytes = inner_ref.head_buf.as_bytes();
        let exchange = async {
            let wire = inner_ref.wire.as_mut().ok_or_else(|| {
                io::Error::new(io::ErrorKind::BrokenPipe, "Control channel is closed")
            })?;
            wire.write_head_and_body(head_bytes, body_bytes).await?;
            let reply = wire.read_message().await?;
            let Some(cseq) = reply.header("cseq") else {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Missing RTSP CSeq header",
                ));
            };
            if cseq.is_empty()
                || !cseq.bytes().all(|b| b.is_ascii_digit())
                || cseq.parse::<u32>().ok() != Some(seq)
            {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "RTSP sequence mismatch",
                ));
            }
            Ok::<Message, io::Error>(reply)
        };

        let reply = match tokio::time::timeout(timeout, exchange).await {
            Ok(Ok(reply)) => {
                guard.broken = false;
                reply
            }
            Ok(Err(err)) => {
                guard.wire.take();
                return Err(err);
            }
            Err(_) => {
                guard.wire.take();
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!(
                        "HomePod {method} {} 응답 시간 초과 — 시간 동기화와 Windows 방화벽 설정을 확인하세요",
                        path.unwrap_or("session")
                    ),
                ));
            }
        };

        if reply.status() != 200 || (method != "GET_PARAMETER" && path != Some("/feedback")) {
            log::info!(
                "AirPlay RTSP {method} {} -> {}",
                path.unwrap_or("session"),
                reply.status()
            );
        }
        if require_success && reply.status() != 200 {
            return Err(io::Error::other(format!(
                "HomePod: {method} {} returned {}",
                path.unwrap_or("session"),
                reply.status()
            )));
        }
        Ok(reply)
    }

    pub async fn plist(
        &self,
        method: &str,
        path: Option<&str>,
        value: &plist::Value,
        require_success: bool,
    ) -> io::Result<Message> {
        let encoded = encode_plist(value)?;
        self.send(
            method,
            path,
            Some(&encoded),
            Some("application/x-apple-binary-plist"),
            &[],
            require_success,
        )
        .await
    }

    pub async fn parameter(&self, name: &str, value: &str) -> io::Result<Message> {
        let body = format!("{name}: {value}\r\n");
        self.send(
            "SET_PARAMETER",
            None,
            Some(body.as_bytes()),
            Some("text/parameters"),
            &[],
            true,
        )
        .await
    }

    pub async fn close(&self) {
        let mut guard = self.inner.lock().await;
        guard.broken = true;
        guard.wire.take();
    }
}

#[inline]
fn is_http_tchar(b: u8) -> bool {
    b.is_ascii_alphanumeric()
        || matches!(
            b,
            b'!' | b'#'
                | b'$'
                | b'%'
                | b'&'
                | b'\''
                | b'*'
                | b'+'
                | b'-'
                | b'.'
                | b'^'
                | b'_'
                | b'`'
                | b'|'
                | b'~'
        )
}

#[inline]
fn next_cseq(cur: u32) -> u32 {
    cur.checked_add(1).unwrap_or(1)
}

#[cfg(test)]
pub(crate) mod prop_bridge {
    use super::*;

    pub(crate) fn validate_binary_plist_bounded(bytes: &[u8]) -> io::Result<()> {
        super::validate_binary_plist_bounded(bytes)
    }

    pub(crate) fn decode_bplist_bounded(bytes: &[u8]) -> io::Result<plist::Value> {
        super::decode_binary_plist_bounded(bytes)
    }

    pub(crate) fn encode_plist(value: &plist::Value) -> io::Result<Vec<u8>> {
        super::encode_plist(value)
    }

    pub(crate) fn next_cseq(cur: u32) -> u32 {
        super::next_cseq(cur)
    }

    pub(crate) async fn read_raw_message_chunked(
        raw: Vec<u8>,
        chunk_sizes: Vec<usize>,
        max_body: usize,
    ) -> io::Result<(String, HashMap<String, String>, Vec<u8>)> {
        use tokio::io::AsyncWriteExt;
        use tokio::net::{TcpListener, TcpStream};

        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let srv = tokio::spawn(async move {
            if let Ok((mut s, _)) = listener.accept().await {
                let mut pos = 0usize;
                let mut ci = 0usize;
                while pos < raw.len() {
                    let step = chunk_sizes.get(ci).copied().unwrap_or(7).max(1);
                    let end = (pos + step).min(raw.len());
                    if s.write_all(&raw[pos..end]).await.is_err() {
                        break;
                    }
                    pos = end;
                    ci += 1;
                    tokio::task::yield_now().await;
                }
                let _ = s.shutdown().await;
            }
        });
        let stream = TcpStream::connect(addr).await?;
        let mut wire = Wire::from_stream(stream)?;
        let res = wire.read_message_with_limit(max_body).await;
        srv.abort();
        res.map(|m| (m.first_line, m.headers, m.body))
    }

    pub(crate) async fn test_hap_roundtrip_and_tamper(
        write_key: [u8; 32],
        read_key: [u8; 32],
        body: Vec<u8>,
        flip_offset: usize,
        split_size: usize,
    ) -> Result<(), String> {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::{TcpListener, TcpStream};

        // 1. Legitimate encrypted roundtrip across arbitrary TCP chunk splits (AP-01, B22)
        let listener = TcpListener::bind("127.0.0.1:0").await.map_err(|e| e.to_string())?;
        let addr = listener.local_addr().map_err(|e| e.to_string())?;
        let body_c = body.clone();
        let srv = tokio::spawn(async move {
            let (sock, _) = listener.accept().await.unwrap();
            let mut w = Wire::from_stream(sock).unwrap();
            w.encrypt(ZeroizingKey(read_key), ZeroizingKey(write_key)).unwrap();
            let msg = w.read_message_with_limit(64 * 1024).await.unwrap();
            assert_eq!(msg.body, body_c);
            let head = format!(
                "RTSP/1.0 200 OK\r\nCSeq: 1\r\nContent-Length: {}\r\n\r\n",
                body_c.len()
            );
            w.write_head_and_body(head.as_bytes(), &body_c).await.unwrap();
        });
        let stream = TcpStream::connect(addr).await.map_err(|e| e.to_string())?;
        let mut client = Wire::from_stream(stream).map_err(|e| e.to_string())?;
        client
            .encrypt(ZeroizingKey(write_key), ZeroizingKey(read_key))
            .map_err(|e| e.to_string())?;
        // AP-01: double encrypt must fail
        if client
            .encrypt(ZeroizingKey(write_key), ZeroizingKey(read_key))
            .is_ok()
        {
            return Err("AP-01: Wire::encrypt succeeded twice".into());
        }
        let head = format!(
            "POST /test RTSP/1.0\r\nCSeq: 1\r\nContent-Length: {}\r\n\r\n",
            body.len()
        );
        client
            .write_head_and_body(head.as_bytes(), &body)
            .await
            .map_err(|e| e.to_string())?;
        let reply = client
            .read_message_with_limit(64 * 1024)
            .await
            .map_err(|e| e.to_string())?;
        if reply.body != body {
            return Err("HAP encrypted body mismatch".into());
        }
        srv.await.map_err(|e| e.to_string())?;

        // 2. Single-bit ciphertext/tag tamper MUST fail before parser (AP-01, B22)
        let l2 = TcpListener::bind("127.0.0.1:0").await.map_err(|e| e.to_string())?;
        let a2 = l2.local_addr().map_err(|e| e.to_string())?;
        let srv2 = tokio::spawn(async move {
            let (mut raw_sock, _) = l2.accept().await.unwrap();
            let mut captured = Vec::new();
            let mut tmp = [0u8; 4096];
            while let Ok(n) = raw_sock.read(&mut tmp).await {
                if n == 0 {
                    break;
                }
                captured.extend_from_slice(&tmp[..n]);
                if captured.len() >= 20 {
                    break;
                }
            }
            captured
        });
        let s2 = TcpStream::connect(a2).await.map_err(|e| e.to_string())?;
        let mut c2 = Wire::from_stream(s2).map_err(|e| e.to_string())?;
        c2.encrypt(ZeroizingKey(write_key), ZeroizingKey(read_key))
            .map_err(|e| e.to_string())?;
        let _ = c2
            .write_head_and_body(b"RTSP/1.0 200 OK\r\nCSeq: 1\r\n\r\n", b"")
            .await;
        drop(c2);
        let mut frame = srv2.await.map_err(|e| e.to_string())?;
        if frame.len() > 2 {
            // Flip a byte in ciphertext or 16-byte Poly1305 tag (past the 2-byte length prefix)
            let idx = 2 + (flip_offset % (frame.len() - 2));
            frame[idx] ^= 0x01;
            let l3 = TcpListener::bind("127.0.0.1:0").await.map_err(|e| e.to_string())?;
            let a3 = l3.local_addr().map_err(|e| e.to_string())?;
            let step = split_size.max(1);
            let sender = tokio::spawn(async move {
                if let Ok((mut s, _)) = l3.accept().await {
                    for chunk in frame.chunks(step) {
                        let _ = s.write_all(chunk).await;
                    }
                    let _ = s.shutdown().await;
                }
            });
            let s3 = TcpStream::connect(a3).await.map_err(|e| e.to_string())?;
            let mut receiver = Wire::from_stream(s3).map_err(|e| e.to_string())?;
            receiver
                .encrypt(ZeroizingKey(read_key), ZeroizingKey(write_key))
                .map_err(|e| e.to_string())?;
            let res = receiver.read_message_with_limit(4096).await;
            sender.abort();
            if res.is_ok() {
                return Err("B22/AP-01: tampered HAP ciphertext/tag passed decrypt!".into());
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;

    async fn connect_pair() -> (TcpStream, TcpStream) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (c, s) = tokio::join!(TcpStream::connect(addr), listener.accept());
        (c.unwrap(), s.unwrap().0)
    }

    #[tokio::test]
    async fn untrusted_lengths_and_ambiguous_framing_are_rejected() {
        for header in [
            "Content-Length: -1",
            "Content-Length: 1048577",
            "Content-Length: 1\r\nContent-Length: 2",
            "Transfer-Encoding: chunked",
        ] {
            let (client, mut server) = connect_pair().await;
            let mut wire = Wire::from_stream(client).unwrap();
            let raw = format!("RTSP/1.0 200 OK\r\n{header}\r\n\r\n");
            server.write_all(raw.as_bytes()).await.unwrap();
            let err = wire.read_message().await.unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::InvalidData, "header={header}");
        }
    }

    #[tokio::test]
    async fn fragmented_encrypted_records_and_coalesced_messages_remain_separate() {
        let (client, mut server) = connect_pair().await;
        let mut wire = Wire::from_stream(client).unwrap();
        let key = [0x42u8; 32];
        wire.encrypt(ZeroizingKey(key), ZeroizingKey(key)).unwrap();

        let cipher = ChaCha20Poly1305::new(Key::from_slice(&key));
        let plain = b"RTSP/1.0 200 OK\r\nCSeq: 1\r\nContent-Length: 5\r\n\r\nhelloRTSP/1.0 200 OK\r\nCSeq: 2\r\nContent-Length: 3\r\n\r\nbye";

        let sender = tokio::spawn(async move {
            for (counter, chunk) in plain.chunks(17).enumerate() {
                let len_bytes = (chunk.len() as u16).to_le_bytes();
                let mut nonce = [0u8; 12];
                nonce[4..12].copy_from_slice(&(counter as u64).to_le_bytes());
                let mut buf = chunk.to_vec();
                let tag = cipher
                    .encrypt_in_place_detached(Nonce::from_slice(&nonce), &len_bytes, &mut buf)
                    .unwrap();
                let mut packet = Vec::with_capacity(2 + chunk.len() + 16);
                packet.extend_from_slice(&len_bytes);
                packet.extend_from_slice(&buf);
                packet.extend_from_slice(tag.as_slice());
                for &b in &packet {
                    server.write_all(&[b]).await.unwrap();
                }
            }
        });

        let first = wire.read_message().await.unwrap();
        let second = wire.read_message().await.unwrap();
        sender.await.unwrap();

        assert_eq!(first.body, b"hello");
        assert_eq!(first.header("cseq"), Some("1"));
        assert_eq!(second.body, b"bye");
        assert_eq!(second.header("cseq"), Some("2"));
    }

    #[tokio::test]
    async fn modified_hap_tag_cannot_reach_message_parser() {
        let (client, mut server) = connect_pair().await;
        let mut wire = Wire::from_stream(client).unwrap();
        let key = [0x11u8; 32];
        wire.encrypt(ZeroizingKey(key), ZeroizingKey(key)).unwrap();
        let cipher = ChaCha20Poly1305::new(Key::from_slice(&key));

        let len_bytes = 1u16.to_le_bytes();
        let mut body = vec![b'A'];
        let tag = cipher
            .encrypt_in_place_detached(Nonce::from_slice(&[0u8; 12]), &len_bytes, &mut body)
            .unwrap();
        let mut packet = Vec::new();
        packet.extend_from_slice(&len_bytes);
        packet.extend_from_slice(&body);
        packet.extend_from_slice(tag.as_slice());
        *packet.last_mut().unwrap() ^= 1;

        server.write_all(&packet).await.unwrap();
        assert!(wire.read_message().await.is_err());
    }

    #[tokio::test]
    async fn cancelled_rtsp_request_invalidates_channel() {
        let (client, _server) = connect_pair().await;
        let rtsp = Rtsp::new(Wire::from_stream(client).unwrap());
        let err = rtsp
            .send_with_timeout("OPTIONS", None, None, None, &[], true, Duration::from_millis(80))
            .await
            .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::TimedOut);

        let second = rtsp.send("OPTIONS", None, None, None, &[], true).await.unwrap_err();
        assert_eq!(second.kind(), io::ErrorKind::BrokenPipe);
    }

    #[tokio::test]
    async fn encrypted_head_and_body_coalesce_into_single_hap_record_and_roundtrip_large_payload() {
        let (client, mut server) = connect_pair().await;
        let mut writer = Wire::from_stream(client).unwrap();
        let key = [0x5Au8; 32];
        writer.encrypt(ZeroizingKey(key), ZeroizingKey(key)).unwrap();

        let head = b"GET_PARAMETER rtsp://127.0.0.1/1 RTSP/1.0\r\nCSeq: 1\r\nContent-Length: 8\r\n\r\n";
        let body = b"volume\r\n";
        writer.write_head_and_body(head, body).await.unwrap();

        // Read raw HAP length prefix from server socket: MUST be a single coalesced record!
        let mut len_buf = [0u8; 2];
        server.read_exact(&mut len_buf).await.unwrap();
        let record_len = u16::from_le_bytes(len_buf) as usize;
        assert_eq!(
            record_len,
            head.len() + body.len(),
            "header + body <= 1024B must coalesce into ONE HAP encrypted record"
        );

        // Drain the rest of record 1 and test multi-record round-trip via a fresh Wire pair.
        let mut rest = vec![0u8; record_len + 16];
        server.read_exact(&mut rest).await.unwrap();

        let (c2, s2) = connect_pair().await;
        let mut w2 = Wire::from_stream(c2).unwrap();
        let mut r2 = Wire::from_stream(s2).unwrap();
        w2.encrypt(ZeroizingKey(key), ZeroizingKey(key)).unwrap();
        r2.encrypt(ZeroizingKey(key), ZeroizingKey(key)).unwrap();

        let big_body: Vec<u8> = (0..2500).map(|i| (i % 251) as u8).collect();
        let big_head = format!(
            "POST /command RTSP/1.0\r\nCSeq: 9\r\nContent-Length: {}\r\n\r\n",
            big_body.len()
        );
        let send_task = tokio::spawn(async move {
            w2.write_head_and_body(big_head.as_bytes(), &big_body).await.unwrap();
        });
        let msg = r2.read_message().await.unwrap();
        send_task.await.unwrap();
        assert_eq!(msg.header("cseq"), Some("9"));
        assert_eq!(msg.body.len(), 2500);
        assert_eq!(msg.body[1234], (1234 % 251) as u8);
    }

    fn build_synthetic_bplist_dag(levels: usize, fanout: usize) -> Vec<u8> {
        // Object 0..levels: each is an array of `fanout` refs to object (i + 1).
        // Object `levels`: ASCII string "X". Total expanded nodes = fanout^levels.
        let num_objects = levels + 1;
        let mut out = Vec::new();
        out.extend_from_slice(b"bplist00");
        let mut offsets = Vec::with_capacity(num_objects);
        for i in 0..levels {
            offsets.push(out.len() as u8);
            assert!(fanout < 15);
            out.push(0xA0 | (fanout as u8));
            for _ in 0..fanout {
                out.push((i + 1) as u8);
            }
        }
        offsets.push(out.len() as u8);
        out.push(0x51); // ASCII string len 1
        out.push(b'X');

        let offset_table_offset = out.len() as u64;
        out.extend_from_slice(&offsets);
        // 32-byte trailer: 6 unused, offset_size=1, ref_size=1, num_objects, root=0, offset_table_offset
        out.extend_from_slice(&[0u8; 6]);
        out.push(1);
        out.push(1);
        out.extend_from_slice(&(num_objects as u64).to_be_bytes());
        out.extend_from_slice(&0u64.to_be_bytes());
        out.extend_from_slice(&offset_table_offset.to_be_bytes());
        out
    }

    #[test]
    fn bounded_bplist_rejects_xml_deep_nesting_and_dag_bombs() {
        // Valid binary plist succeeds.
        let mut d = plist::Dictionary::new();
        d.insert("eventPort".into(), plist::Value::Integer(7001.into()));
        let valid = encode_plist(&plist::Value::Dictionary(d)).unwrap();
        let decoded = decode_binary_plist_bounded(&valid).unwrap();
        assert_eq!(
            decoded.as_dictionary().unwrap().get("eventPort").and_then(plist::Value::as_signed_integer),
            Some(7001)
        );

        // XML plist must be rejected (binary-only).
        let xml = b"<?xml version=\"1.0\" encoding=\"UTF-8\"?><plist version=\"1.0\"><dict/></plist>";
        assert_eq!(
            decode_binary_plist_bounded(xml).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );

        // 12-level ternary DAG (3^12 = 531,441 nodes, depth 12 <= 16) -> exceeds 4,096 event cap!
        let dag_bomb = build_synthetic_bplist_dag(12, 3);
        assert!(dag_bomb.len() < 200, "compact DAG bomb");
        assert_eq!(
            decode_binary_plist_bounded(&dag_bomb).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );

        // 18-level unary chain (depth 18 > 16) -> exceeds nesting depth cap!
        let deep = build_synthetic_bplist_dag(18, 1);
        assert_eq!(
            decode_binary_plist_bounded(&deep).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }

    #[tokio::test]
    async fn rtsp_omits_dacp_headers_until_encrypted_and_rejects_bare_crlf() {
        let (client, server) = connect_pair().await;
        let rtsp = Rtsp::new(Wire::from_stream(client).unwrap());

        let srv_task = tokio::spawn(async move {
            let mut srv_wire = Wire::from_stream(server).unwrap();
            let req = srv_wire.read_message().await.unwrap();
            assert!(
                req.header("dacp-id").is_none() && req.header("active-remote").is_none(),
                "unencrypted RTSP request must NOT leak DACP-ID or Active-Remote"
            );
            srv_wire.reply(&req, 200, None).await.unwrap();
        });
        let resp = rtsp
            .send("POST", Some("/pair-pin-start"), None, None, &[], true)
            .await
            .unwrap();
        assert_eq!(resp.status(), 200);
        srv_task.await.unwrap();

        // Bare LF inside header value must be rejected.
        let (c2, mut s2) = connect_pair().await;
        let mut w2 = Wire::from_stream(c2).unwrap();
        s2.write_all(b"RTSP/1.0 200 OK\r\nCSeq: 1\nInjected: yes\r\n\r\n")
            .await
            .unwrap();
        assert_eq!(
            w2.read_message().await.unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );

        // Non-digit CSeq must NOT be echoed by Wire::reply.
        let (c3, mut s3) = connect_pair().await;
        let mut w3 = Wire::from_stream(c3).unwrap();
        let fake_req = Message {
            first_line: "POST /event RTSP/1.0".to_string(),
            headers: HashMap::from([("cseq".to_string(), "1abc".to_string())]),
            body: Vec::new(),
        };
        w3.reply(&fake_req, 200, None).await.unwrap();
        let mut out = vec![0u8; 256];
        let n = s3.read(&mut out).await.unwrap();
        let text = String::from_utf8_lossy(&out[..n]);
        assert!(!text.contains("CSeq:"), "non-digit CSeq must not be echoed: {text}");
    }

    #[tokio::test]
    async fn ap08b_exact_16kib_header_without_terminator_rejects_immediately() {
        let (client, mut server) = connect_pair().await;
        let mut wire = Wire::from_stream(client).unwrap();
        let payload = vec![b'A'; MAX_HEADER_BYTES];
        server.write_all(&payload).await.unwrap();
        // Keep `server` open (no EOF, no byte 16385): must reject immediately without stalling.
        let res = tokio::time::timeout(Duration::from_millis(300), wire.read_message())
            .await
            .expect("must not stall waiting for another read at 16 KiB");
        assert_eq!(res.unwrap_err().kind(), io::ErrorKind::InvalidData);
    }

    #[tokio::test]
    async fn ap09_strict_start_line_header_names_content_length_and_cseq() {
        for raw in [
            "\r\n\r\n",
            "   \r\n\r\n",
            "RTSP/1.0 200 OK\r\n   : val\r\n\r\n",
            "RTSP/1.0 200 OK\r\nContent-Length : 0\r\n\r\n",
            "RTSP/1.0 200 OK\r\nContent-Length: +4\r\n\r\n1234",
            "RTSP/1.0 200 OK\r\nContent-Length: -0\r\n\r\n",
            "RTSP/1.0 200 OK\r\nBad Header: 1\r\n\r\n",
        ] {
            let (client, mut server) = connect_pair().await;
            let mut wire = Wire::from_stream(client).unwrap();
            server.write_all(raw.as_bytes()).await.unwrap();
            let err = wire.read_message_with_limit(0).await.unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::InvalidData, "raw={raw:?}");
        }

        // RTSP reply omitting CSeq must be rejected.
        let (client, mut server) = connect_pair().await;
        let rtsp = Rtsp::new(Wire::from_stream(client).unwrap());
        let srv = tokio::spawn(async move {
            let mut buf = [0u8; 512];
            let _ = server.read(&mut buf).await;
            server
                .write_all(b"RTSP/1.0 200 OK\r\nContent-Length: 0\r\n\r\n")
                .await
                .unwrap();
        });
        let err = rtsp
            .send("OPTIONS", None, None, None, &[], true)
            .await
            .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        srv.await.unwrap();

        // CSeq increment wraps from u32::MAX -> 1 without panic or 0.
        assert_eq!(next_cseq(0), 1);
        assert_eq!(next_cseq(u32::MAX - 1), u32::MAX);
        assert_eq!(next_cseq(u32::MAX), 1);
    }
}
