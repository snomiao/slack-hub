//! ts/leveldb.ts: a LevelDB table file's (.ldb) data blocks, Snappy blocks
//! decompressed, as one run of bytes to scan for record values.
//!
//! The TypeScript reads lengths and offsets as doubles and lets `Buffer`
//! clamp what is out of range; this port does the same arithmetic, so a
//! damaged file gives the same bytes (or the same nothing) in both.

/// The footer: metaindex handle, index handle, padding, magic.
const FOOTER_LEN: usize = 48;

/// `buffer.constants.MAX_LENGTH` under bun (2^32): `Buffer.allocUnsafe`
/// throws a RangeError past it.
const MAX_LENGTH: f64 = 4_294_967_296.0;

/// readVarint: a LEB128 number read with float arithmetic (`value += (b &
/// 0x7f) * 2 ** shift`), stopping at the buffer's end.
fn read_varint(buf: &[u8], pos: usize) -> (f64, usize) {
    let mut value = 0.0;
    let mut shift = 0i32;
    let mut p = pos;
    while p < buf.len() {
        let b = buf[p];
        p += 1;
        value += f64::from(b & 0x7f) * 2f64.powi(shift);
        if b & 0x80 == 0 {
            break;
        }
        shift += 7;
    }
    (value, p)
}

/// `Buffer#subarray(start, end)` for the non-negative whole numbers (as
/// doubles) used here: both clamped to the buffer.
fn subarray(buf: &[u8], start: f64, end: f64) -> &[u8] {
    let clamp = |x: f64| if x.is_nan() { 0 } else { x.clamp(0.0, buf.len() as f64) as usize };
    let (s, e) = (clamp(start), clamp(end));
    if s >= e { &[] } else { &buf[s..e] }
}

/// `buf[i]` for a double index: `None` (undefined) outside the buffer.
fn at(buf: &[u8], i: f64) -> Option<u8> {
    if i >= 0.0 && i < buf.len() as f64 && i.fract() == 0.0 { Some(buf[i as usize]) } else { None }
}

/// The output of snappyUncompress, grown as it is written: what the
/// TypeScript returns is `out.subarray(0, op)`. Bytes it never wrote (a
/// literal running past the input) read as 0, as fresh memory does.
struct Out {
    bytes: Vec<u8>,
    len: f64,
}

impl Out {
    /// `out[i] = v` for an index below the uncompressed length.
    fn set(&mut self, i: usize, v: u8) {
        if self.bytes.len() <= i {
            self.bytes.resize(i + 1, 0);
        }
        self.bytes[i] = v;
    }

    /// `out[i]`: undefined (stored as 0 by the assignment it feeds) below 0.
    fn get(&self, i: f64) -> u8 {
        if i < 0.0 || i.is_nan() {
            return 0;
        }
        self.bytes.get(i as usize).copied().unwrap_or(0)
    }
}

/// snappyUncompress: a raw Snappy block. `None` where the TypeScript throws
/// (the uncompressed length is more than a Buffer can hold).
pub fn snappy_uncompress(input: &[u8]) -> Option<Vec<u8>> {
    let mut pos = 0usize;
    let mut out_len = 0.0f64;
    let mut shift = 0i32;
    while pos < input.len() {
        let b = input[pos];
        pos += 1;
        out_len += f64::from(b & 0x7f) * 2f64.powi(shift);
        if b & 0x80 == 0 {
            break;
        }
        shift += 7;
    }
    if out_len > MAX_LENGTH {
        return None;
    }
    let mut out = Out { bytes: Vec::new(), len: out_len };
    // `op` and `pos` as the TypeScript keeps them: `pos` may pass the input's
    // end (a literal cut short), `op` the output's.
    let mut op = 0.0f64;
    let mut pos = pos as f64;
    let byte = |p: f64| at(input, p).map_or(f64::NAN, f64::from);
    while pos < input.len() as f64 && op < out.len {
        let tag = input[pos as usize];
        pos += 1.0;
        let kind = tag & 0x3;
        if kind == 0 {
            let mut len = f64::from(tag >> 2);
            if len >= 60.0 {
                let extra = len as i32 - 59;
                len = 0.0;
                for i in 0..extra {
                    len += byte(pos) * 2f64.powi(8 * i);
                    pos += 1.0;
                }
            }
            len += 1.0;
            // input.copy(out, op, pos, pos + len): as much as both sides allow.
            if !len.is_nan() {
                let src = subarray(input, pos, pos + len);
                let room = (out.len - op).max(0.0);
                let n = (src.len() as f64).min(room) as usize;
                let start = op as usize;
                for (k, b) in src[..n].iter().enumerate() {
                    out.set(start + k, *b);
                }
            }
            pos += len;
            op += len;
        } else {
            let (length, offset) = match kind {
                1 => {
                    let o = f64::from((tag >> 5) & 0x7) * 256.0 + byte(pos);
                    pos += 1.0;
                    (4.0 + f64::from((tag >> 2) & 0x7), o)
                }
                2 => {
                    let o = byte(pos) + byte(pos + 1.0) * 256.0;
                    pos += 2.0;
                    (1.0 + f64::from(tag >> 2), o)
                }
                _ => {
                    let o = byte(pos) + byte(pos + 1.0) * 256.0 + byte(pos + 2.0) * 65536.0 + byte(pos + 3.0) * 16_777_216.0;
                    pos += 4.0;
                    (1.0 + f64::from(tag >> 2), o)
                }
            };
            let mut src = op - offset;
            let mut i = 0.0;
            while i < length && op < out.len {
                let v = out.get(src);
                out.set(op as usize, v);
                op += 1.0;
                src += 1.0;
                i += 1.0;
            }
        }
        if op.is_nan() {
            break;
        }
    }
    // `op === outLen ? out : out.subarray(0, op)`.
    let end = if op.is_nan() { 0.0 } else { op.min(out.len) };
    let mut bytes = out.bytes;
    bytes.resize(end as usize, 0);
    Some(bytes)
}

/// decodeBlockHandle: offset and size.
fn block_handle(buf: &[u8], pos: usize) -> ((f64, f64), usize) {
    let (offset, p) = read_varint(buf, pos);
    let (size, p) = read_varint(buf, p);
    ((offset, size), p)
}

/// readBlockContent: the block, decompressed when its trailer says Snappy.
fn block_content(file: &[u8], (offset, size): (f64, f64)) -> Option<Vec<u8>> {
    let raw = subarray(file, offset, offset + size);
    if at(file, offset + size) == Some(1) { snappy_uncompress(raw) } else { Some(raw.to_vec()) }
}

/// blockValues: each entry's value in a (decompressed) block.
fn block_values(block: &[u8]) -> Vec<&[u8]> {
    if block.len() < 4 {
        return Vec::new();
    }
    let n = block.len();
    let restarts = u32::from_le_bytes([block[n - 4], block[n - 3], block[n - 2], block[n - 1]]);
    let entries_end = n as f64 - (f64::from(restarts) + 1.0) * 4.0;
    let mut values = Vec::new();
    let mut pos = 0.0f64;
    while pos < entries_end {
        let (_shared, p) = read_varint(block, pos as usize);
        let (non_shared, p) = read_varint(block, p);
        let (value_len, p) = read_varint(block, p);
        let mut p = p as f64 + non_shared;
        values.push(subarray(block, p, p + value_len));
        p += value_len;
        pos = p;
    }
    values
}

/// ldbDecompressedBytes: every data block the index names, decompressed, in
/// the index's order; nothing when the file is not a table.
pub fn ldb_decompressed_bytes(file: &[u8]) -> Vec<u8> {
    if file.len() < FOOTER_LEN {
        return Vec::new();
    }
    let footer = file.len() - FOOTER_LEN;
    let (_meta, p) = block_handle(file, footer);
    let (index, _) = block_handle(file, p);
    let Some(index_block) = block_content(file, index) else { return Vec::new() };
    let mut out = Vec::new();
    for handle in block_values(&index_block) {
        let (h, _) = block_handle(handle, 0);
        if let Some(block) = block_content(file, h) {
            out.extend_from_slice(&block);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn varint(mut n: usize) -> Vec<u8> {
        let mut v = Vec::new();
        loop {
            let b = (n & 0x7f) as u8;
            n >>= 7;
            if n == 0 {
                v.push(b);
                return v;
            }
            v.push(b | 0x80);
        }
    }

    /// A Snappy block of literals only, as tests/leveldb.test.ts builds them.
    fn literal(data: &[u8]) -> Vec<u8> {
        let mut out = varint(data.len());
        for chunk in data.chunks(60) {
            out.push(((chunk.len() - 1) << 2) as u8);
            out.extend_from_slice(chunk);
        }
        out
    }

    #[test]
    fn snappy_literals_and_copies() {
        assert_eq!(snappy_uncompress(&literal(b"hello world")).unwrap(), b"hello world");
        let long = vec![b'x'; 200];
        let mut lit = varint(200);
        lit.push(60 << 2);
        lit.push(199);
        lit.extend_from_slice(&long);
        assert_eq!(snappy_uncompress(&lit).unwrap(), long);
        // "abcd" then a 1-byte-offset copy of 8 from 4 back: "abcdabcdabcd".
        let copy = [12, 3 << 2, b'a', b'b', b'c', b'd', 0b001_0001, 4];
        assert_eq!(snappy_uncompress(&copy).unwrap(), b"abcdabcdabcd");
        // A 2-byte-offset copy.
        let copy2 = [6, 1 << 2, b'a', b'b', (3 << 2) | 2, 2, 0];
        assert_eq!(snappy_uncompress(&copy2).unwrap(), b"ababab");
        // Cut short: what was produced.
        assert_eq!(snappy_uncompress(&[10, 3 << 2, b'a', b'b']).unwrap(), b"ab\0\0");
        assert_eq!(snappy_uncompress(&[]).unwrap(), b"");
        // An uncompressed length past 2^32: allocUnsafe throws.
        assert!(snappy_uncompress(&[0x80, 0x80, 0x80, 0x80, 0x20]).is_none());
        assert!(snappy_uncompress(&[0x80, 0x80, 0x80, 0x80, 0x10]).is_some());
    }

    /// A table with one data block (Snappy) holding `value` under one key.
    fn table(value: &[u8], snappy: bool) -> Vec<u8> {
        let mut block = Vec::new();
        block.extend(varint(0));
        block.extend(varint(3));
        block.extend(varint(value.len()));
        block.extend_from_slice(b"key");
        block.extend_from_slice(value);
        block.extend_from_slice(&0u32.to_le_bytes());
        block.extend_from_slice(&1u32.to_le_bytes());
        let body = if snappy { literal(&block) } else { block };
        let mut file = body.clone();
        file.push(u8::from(snappy));
        file.extend_from_slice(&[0; 4]);
        let mut handle = varint(0);
        handle.extend(varint(body.len()));
        let mut index = Vec::new();
        index.extend(varint(0));
        index.extend(varint(1));
        index.extend(varint(handle.len()));
        index.push(b'k');
        index.extend_from_slice(&handle);
        index.extend_from_slice(&0u32.to_le_bytes());
        index.extend_from_slice(&1u32.to_le_bytes());
        let index_at = file.len();
        file.extend_from_slice(&index);
        file.push(0);
        file.extend_from_slice(&[0; 4]);
        let mut footer = varint(0);
        footer.extend(varint(0));
        footer.extend(varint(index_at));
        footer.extend(varint(index.len()));
        footer.resize(40, 0);
        footer.extend_from_slice(&0xdb4775248b80fb57u64.to_le_bytes());
        file.extend_from_slice(&footer);
        file
    }

    #[test]
    fn tables() {
        let v = br#"{"token":"xoxc-1"}"#;
        for snappy in [true, false] {
            let bytes = ldb_decompressed_bytes(&table(v, snappy));
            assert!(bytes.windows(v.len()).any(|w| w == v), "{snappy}");
        }
        assert!(ldb_decompressed_bytes(b"short").is_empty());
        assert!(ldb_decompressed_bytes(&[0u8; 100]).is_empty());
    }
}
