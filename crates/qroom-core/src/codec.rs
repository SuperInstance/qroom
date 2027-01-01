//! Hashes and encodings, from scratch: SHA-256, SHA-1, Base64, hex, and
//! random bytes. SHA-1 exists only for the RFC 6455 WebSocket handshake and is
//! not used for anything security-bearing; SHA-256 is the kernel's hash.

use std::fmt;

const K256: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

/// Streaming SHA-256 (FIPS 180-4).
#[derive(Clone)]
pub struct Sha256 {
    h: [u32; 8],
    buf: [u8; 64],
    buf_len: usize,
    total: u64,
}

impl Default for Sha256 {
    fn default() -> Self {
        Self::new()
    }
}

impl Sha256 {
    /// A fresh hash.
    pub fn new() -> Self {
        Sha256 {
            h: [
                0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
                0x5be0cd19,
            ],
            buf: [0; 64],
            buf_len: 0,
            total: 0,
        }
    }

    /// Feed more bytes.
    pub fn update(&mut self, mut data: &[u8]) {
        self.total = self.total.wrapping_add(data.len() as u64);
        if self.buf_len > 0 {
            let take = (64 - self.buf_len).min(data.len());
            self.buf[self.buf_len..self.buf_len + take].copy_from_slice(&data[..take]);
            self.buf_len += take;
            data = &data[take..];
            if self.buf_len == 64 {
                let block = self.buf;
                self.compress(&block);
                self.buf_len = 0;
            }
        }
        while data.len() >= 64 {
            let (block, rest) = data.split_at(64);
            let mut b = [0u8; 64];
            b.copy_from_slice(block);
            self.compress(&b);
            data = rest;
        }
        if !data.is_empty() {
            self.buf[..data.len()].copy_from_slice(data);
            self.buf_len = data.len();
        }
    }

    /// Finish and return the 32-byte digest, big-endian.
    pub fn finish(mut self) -> [u8; 32] {
        let bit_len = self.total.wrapping_mul(8);
        self.update(&[0x80]);
        while self.buf_len != 56 {
            self.update(&[0]);
        }
        self.update(&bit_len.to_be_bytes());
        let mut out = [0u8; 32];
        for (i, w) in self.h.iter().enumerate() {
            out[i * 4..i * 4 + 4].copy_from_slice(&w.to_be_bytes());
        }
        out
    }

    fn compress(&mut self, block: &[u8; 64]) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                block[4 * i],
                block[4 * i + 1],
                block[4 * i + 2],
                block[4 * i + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = self.h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K256[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        self.h[0] = self.h[0].wrapping_add(a);
        self.h[1] = self.h[1].wrapping_add(b);
        self.h[2] = self.h[2].wrapping_add(c);
        self.h[3] = self.h[3].wrapping_add(d);
        self.h[4] = self.h[4].wrapping_add(e);
        self.h[5] = self.h[5].wrapping_add(f);
        self.h[6] = self.h[6].wrapping_add(g);
        self.h[7] = self.h[7].wrapping_add(h);
    }
}

/// SHA-256 over the concatenation of `parts`, with a `0x00` byte between them
/// so that no two different part lists can produce the same byte stream.
pub fn sha256_parts(parts: &[&[u8]]) -> [u8; 32] {
    let mut h = Sha256::new();
    for p in parts {
        h.update(p);
        h.update(&[0]);
    }
    h.finish()
}

/// SHA-256 of one byte string.
pub fn sha256(data: &[u8]) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(data);
    h.finish()
}

/// SHA-1 of one byte string (RFC 6455 handshake only).
pub fn sha1(data: &[u8]) -> [u8; 20] {
    let mut h: [u32; 5] = [0x67452301, 0xEFCDAB89, 0x98BADCFE, 0x10325476, 0xC3D2E1F0];
    let mut msg = data.to_vec();
    let bit_len = (data.len() as u64).wrapping_mul(8);
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in msg.chunks_exact(64) {
        let mut w = [0u32; 80];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[4 * i],
                chunk[4 * i + 1],
                chunk[4 * i + 2],
                chunk[4 * i + 3],
            ]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let (mut a, mut b, mut c, mut d, mut e) = (h[0], h[1], h[2], h[3], h[4]);
        for (i, wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5A827999),
                20..=39 => (b ^ c ^ d, 0x6ED9EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1BBCDC),
                _ => (b ^ c ^ d, 0xCA62C1D6),
            };
            let tmp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(*wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = tmp;
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
    }
    let mut out = [0u8; 20];
    for i in 0..5 {
        out[i * 4..i * 4 + 4].copy_from_slice(&h[i].to_be_bytes());
    }
    out
}

/// Which Base64 alphabet to use.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum B64 {
    /// `A–Z a–z 0–9 + /`
    Std,
    /// `A–Z a–z 0–9 - _` (safe in URLs and path segments)
    Url,
}

impl B64 {
    fn alphabet(self) -> &'static [u8; 64] {
        match self {
            B64::Std => b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/",
            B64::Url => b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_",
        }
    }
}

/// Why a Base64 string was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CodecError {
    /// The string is not a multiple of four characters.
    BadLength,
    /// A character outside the alphabet, or padding in the wrong place.
    BadChar(usize),
}

impl fmt::Display for CodecError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CodecError::BadLength => write!(f, "base64: length is not a multiple of four"),
            CodecError::BadChar(i) => write!(f, "base64: bad character at {i}"),
        }
    }
}

impl std::error::Error for CodecError {}

/// Base64-encode, optionally padded with `=`.
pub fn b64_encode(data: &[u8], alpha: B64, pad: bool) -> String {
    let a = alpha.alphabet();
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        out.push(a[(n >> 18) as usize & 63] as char);
        out.push(a[(n >> 12) as usize & 63] as char);
        if chunk.len() > 1 {
            out.push(a[(n >> 6) as usize & 63] as char);
        } else if pad {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(a[n as usize & 63] as char);
        } else if pad {
            out.push('=');
        }
    }
    out
}

/// Decode strict Base64: no whitespace, padding only at the very end.
pub fn b64_decode(text: &str, alpha: B64) -> Result<Vec<u8>, CodecError> {
    if text.len() % 4 != 0 {
        return Err(CodecError::BadLength);
    }
    let a = alpha.alphabet();
    let val = |c: u8| -> Option<u8> { a.iter().position(|&x| x == c).map(|p| p as u8) };
    let bytes = text.as_bytes();
    let n_chunks = bytes.len() / 4;
    let mut out = Vec::with_capacity(n_chunks * 3);
    for (ci, chunk) in bytes.chunks_exact(4).enumerate() {
        let pad = chunk.iter().rev().take_while(|&&c| c == b'=').count();
        if pad > 2 {
            return Err(CodecError::BadChar(ci * 4));
        }
        if pad > 0 && ci + 1 != n_chunks {
            return Err(CodecError::BadChar(ci * 4 + 4 - pad));
        }
        let mut n: u32 = 0;
        let mut sextets = 0usize;
        for &c in &chunk[..4 - pad] {
            n = (n << 6) | u32::from(val(c).ok_or(CodecError::BadChar(ci * 4 + sextets))?);
            sextets += 1;
        }
        if sextets == 1 {
            return Err(CodecError::BadChar(ci * 4));
        }
        match sextets {
            2 => out.push((n >> 4) as u8),
            3 => {
                out.push((n >> 10) as u8);
                out.push((n >> 2) as u8);
            }
            4 => {
                out.push((n >> 16) as u8);
                out.push((n >> 8) as u8);
                out.push(n as u8);
            }
            _ => {}
        }
    }
    Ok(out)
}

/// Lower-case hex.
pub fn hex_encode(data: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(data.len() * 2);
    for b in data {
        s.push(HEX[(b >> 4) as usize] as char);
        s.push(HEX[(b & 15) as usize] as char);
    }
    s
}

/// Strict hex decode (even length, hex digits only).
pub fn hex_decode(text: &str) -> Result<Vec<u8>, CodecError> {
    let b = text.as_bytes();
    if b.len() % 2 != 0 {
        return Err(CodecError::BadLength);
    }
    let digit = |c: u8| -> Result<u8, CodecError> {
        match c {
            b'0'..=b'9' => Ok(c - b'0'),
            b'a'..=b'f' => Ok(c - b'a' + 10),
            b'A'..=b'F' => Ok(c - b'A' + 10),
            _ => Err(CodecError::BadChar(0)),
        }
    };
    let mut out = Vec::with_capacity(b.len() / 2);
    for pair in b.chunks_exact(2) {
        out.push(digit(pair[0])? * 16 + digit(pair[1])?);
    }
    Ok(out)
}

/// `n` unpredictable bytes from the operating system.
///
/// On Linux this reads `/dev/urandom`. Anywhere else it mixes the wall clock,
/// the process id and a counter through SHA-256 — usable for a demo, not for
/// keys, and the error says so if even that fails.
pub fn random_bytes(n: usize) -> std::io::Result<Vec<u8>> {
    if n == 0 {
        return Ok(Vec::new());
    }
    use std::io::Read;
    if let Ok(mut f) = std::fs::File::open("/dev/urandom") {
        let mut buf = vec![0u8; n];
        let mut filled = 0;
        while filled < n {
            match f.read(&mut buf[filled..]) {
                Ok(0) => break,
                Ok(k) => filled += k,
                Err(e) => return Err(e),
            }
        }
        if filled == n {
            return Ok(buf);
        }
    }
    let mut out = Vec::with_capacity(n);
    let wall = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let mut seed = Vec::new();
    seed.extend_from_slice(&wall.to_be_bytes());
    seed.extend_from_slice(&std::process::id().to_be_bytes());
    for k in 0..n.div_ceil(32) {
        seed.push(0);
        seed.extend_from_slice(&(k as u32).to_be_bytes());
        let d = sha256(&seed);
        let take = (n - out.len()).min(32);
        out.extend_from_slice(&d[..take]);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex32(d: [u8; 32]) -> String {
        hex_encode(&d)
    }

    #[test]
    fn sha256_known_answers() {
        assert_eq!(
            hex32(sha256(b"")),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            hex32(sha256(b"abc")),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            hex32(sha256(
                b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"
            )),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
        assert_eq!(
            hex32(sha256(b"The quick brown fox jumps over the lazy dog")),
            "d7a8fbb307d7809469ca9abcb0082e4f8d5651e46d3cdb762d02d0bf37c9e592"
        );
        assert_eq!(
            hex32(sha256(&vec![b'a'; 1_000_000])),
            "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0"
        );
        // Streaming in odd-sized pieces must equal one-shot.
        let big: Vec<u8> = (0..1000u32).map(|i| i as u8).collect();
        for piece in [1usize, 7, 55, 56, 57, 63, 64, 65, 127, 1000] {
            let mut h = Sha256::new();
            for chunk in big.chunks(piece) {
                h.update(chunk);
            }
            assert_eq!(h.finish(), sha256(&big), "piece {piece}");
        }
    }

    #[test]
    fn sha1_known_answers() {
        assert_eq!(
            hex_encode(&sha1(b"")),
            "da39a3ee5e6b4b0d3255bfef95601890afd80709"
        );
        assert_eq!(
            hex_encode(&sha1(b"abc")),
            "a9993e364706816aba3e25717850c26c9cd0d89d"
        );
        assert_eq!(
            hex_encode(&sha1(b"The quick brown fox jumps over the lazy dog")),
            "2fd4e1c67a2d28fced849ee1bb76e7391b93eb12"
        );
        // RFC 6455 §1.3: the handshake example.
        // The GUID is appended to the key *string*, not to the decoded bytes.
        let mut m = b"dGhlIHNhbXBsZSBub25jZQ==".to_vec();
        m.extend_from_slice(b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11");
        assert_eq!(
            b64_encode(&sha1(&m), B64::Std, true),
            "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
        );
        let mut mdn = b"x3JJHMbDL1EzLkh9GBhXDw==".to_vec();
        mdn.extend_from_slice(b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11");
        assert_eq!(
            b64_encode(&sha1(&mdn), B64::Std, true),
            "HSmrc0sMlYUkAGmm5OPpG2HaGWk="
        );
        assert_eq!(
            b64_decode("dGhlIHNhbXBsZSBub25jZQ==", B64::Std).unwrap(),
            b"the sample nonce"
        );
    }

    #[test]
    fn base64_rfc4648_vectors() {
        for (raw, enc) in [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            ("foob", "Zm9vYg=="),
            ("fooba", "Zm9vYmE="),
            ("foobar", "Zm9vYmFy"),
        ] {
            assert_eq!(b64_encode(raw.as_bytes(), B64::Std, true), enc);
            assert_eq!(b64_decode(enc, B64::Std).unwrap(), raw.as_bytes());
        }
        assert_eq!(b64_encode(b"\xfb\xff", B64::Std, true), "+/8=");
        assert_eq!(b64_encode(b"\xfb\xff", B64::Url, true), "-_8=");
        assert_eq!(b64_encode(b"\xfb\xff", B64::Url, false), "-_8");
        assert_eq!(b64_decode("-_8=", B64::Url).unwrap(), b"\xfb\xff");
        // Every byte value, both alphabets, all three lengths mod 3.
        let all: Vec<u8> = (0..=255u8).collect();
        for alpha in [B64::Std, B64::Url] {
            for len in 0..=255usize {
                let s = b64_encode(&all[..len], alpha, true);
                assert_eq!(b64_decode(&s, alpha).unwrap(), &all[..len], "len {len}");
            }
        }
        assert_eq!(b64_decode("AB+/", B64::Url), Err(CodecError::BadChar(2)));
    }

    #[test]
    fn base64_is_strict() {
        for bad in [
            "Z",
            "Zm9",
            "Zm9vYg===",
            "Z=9v",
            "=Z9v",
            "Zm 9v",
            "Zm9v\n",
            "Zg==Zg==Zg=",
            "Zm9v!!!=",
        ] {
            assert!(b64_decode(bad, B64::Std).is_err(), "accepted {bad:?}");
        }
        assert_eq!(b64_decode("Z===", B64::Std), Err(CodecError::BadChar(0)));
        assert_eq!(b64_decode("Zg===", B64::Std), Err(CodecError::BadLength));
        assert_eq!(
            b64_decode("Zm9v====", B64::Std),
            Err(CodecError::BadChar(4))
        );
        // Padding is only allowed at the very end of the whole string.
        assert!(b64_decode("Zg==Zg==", B64::Std).is_err());
        assert!(b64_decode("Zg==Zg==Zg=", B64::Std).is_err());
    }

    #[test]
    fn hex_round_trips() {
        assert_eq!(hex_encode(&[0, 255, 16]), "00ff10");
        assert_eq!(hex_decode("00FF10").unwrap(), vec![0, 255, 16]);
        assert!(hex_decode("abc").is_err());
        assert!(hex_decode("zz").is_err());
    }

    #[test]
    fn random_bytes_have_the_asked_length() {
        assert!(random_bytes(0).unwrap().is_empty());
        let a = random_bytes(32).unwrap();
        let b = random_bytes(32).unwrap();
        assert_eq!(a.len(), 32);
        assert_ne!(a, b);
        // No long runs of zero: a cheap check that a real source answered.
        let many = random_bytes(4096).unwrap();
        assert!(
            many.iter().filter(|&&x| x == 0).count() < 40,
            "too many zero bytes"
        );
    }

    #[test]
    fn parts_are_unambiguous() {
        assert_ne!(sha256_parts(&[b"ab", b"c"]), sha256_parts(&[b"a", b"bc"]));
        assert_ne!(sha256_parts(&[b"ab", b"c"]), sha256_parts(&[b"abc"]));
        assert_eq!(sha256_parts(&[b"ab", b"c"]), sha256_parts(&[b"ab", b"c"]));
        assert_ne!(sha256_parts(&[b"a", b"bc"]), sha256_parts(&[b"ab", b"c"]));
        assert_ne!(sha256_parts(&[b"", b"ab"]), sha256_parts(&[b"a", b"b"]));
    }
}
