use flate2::read::ZlibDecoder;
use std::io::Read;

/// Pure-Rust local decryption for QQ Music cached *_qm.qrc and *_qmts.qrc files.
/// Layer 1 XOR table -> custom 3DES (CBC-less ECB 8-byte blocks) -> zlib inflate.
const LAYER1_TABLE: [u8; 256] = [
    0x77, 0x48, 0x32, 0x73, 0xde, 0xf2, 0xc0, 0xc8, 0x95, 0xec, 0x30, 0xb2, 0x51, 0xc3, 0xe1, 0xa0,
    0x9e, 0xe6, 0x9d, 0xcf, 0xfa, 0x7f, 0x14, 0xd1, 0xce, 0xb8, 0xdc, 0xc3, 0x4a, 0x67, 0x93, 0xd6,
    0x28, 0xc2, 0x91, 0x70, 0xca, 0x8d, 0xa2, 0xa4, 0xf0, 0x08, 0x61, 0x90, 0x7e, 0x6f, 0xa2, 0xe0,
    0xeb, 0xae, 0x3e, 0xb6, 0x67, 0xc7, 0x92, 0xf4, 0x91, 0xb5, 0xf6, 0x6c, 0x5e, 0x84, 0x40, 0xf7,
    0xf3, 0x1b, 0x02, 0x7f, 0xd5, 0xab, 0x41, 0x89, 0x28, 0xf4, 0x25, 0xcc, 0x52, 0x11, 0xad, 0x43,
    0x68, 0xa6, 0x41, 0x8b, 0x84, 0xb5, 0xff, 0x2c, 0x92, 0x4a, 0x26, 0xd8, 0x47, 0x6a, 0x7c, 0x95,
    0x61, 0xcc, 0xe6, 0xcb, 0xbb, 0x3f, 0x47, 0x58, 0x89, 0x75, 0xc3, 0x75, 0xa1, 0xd9, 0xaf, 0xcc,
    0x08, 0x73, 0x17, 0xdc, 0xaa, 0x9a, 0xa2, 0x16, 0x41, 0xd8, 0xa2, 0x06, 0xc6, 0x8b, 0xfc, 0x66,
    0x34, 0x9f, 0xcf, 0x18, 0x23, 0xa0, 0x0a, 0x74, 0xe7, 0x2b, 0x27, 0x70, 0x92, 0xe9, 0xaf, 0x37,
    0xe6, 0x8c, 0xa7, 0xbc, 0x62, 0x65, 0x9c, 0xc2, 0x08, 0xc9, 0x88, 0xb3, 0xf3, 0x43, 0xac, 0x74,
    0x2c, 0x0f, 0xd4, 0xaf, 0xa1, 0xc3, 0x01, 0x64, 0x95, 0x4e, 0x48, 0x9f, 0xf4, 0x35, 0x78, 0x95,
    0x7a, 0x39, 0xd6, 0x6a, 0xa0, 0x6d, 0x40, 0xe8, 0x4f, 0xa8, 0xef, 0x11, 0x1d, 0xf3, 0x1b, 0x3f,
    0x3f, 0x07, 0xdd, 0x6f, 0x5b, 0x19, 0x30, 0x19, 0xfb, 0xef, 0x0e, 0x37, 0xf0, 0x0e, 0xcd, 0x16,
    0x49, 0xfe, 0x53, 0x47, 0x13, 0x1a, 0xbd, 0xa4, 0xf1, 0x40, 0x19, 0x60, 0x0e, 0xed, 0x68, 0x09,
    0x06, 0x5f, 0x4d, 0xcf, 0x3d, 0x1a, 0xfe, 0x20, 0x77, 0xe4, 0xd9, 0xda, 0xf9, 0xa4, 0x2b, 0x76,
    0x1c, 0x71, 0xdb, 0x00, 0xbc, 0xfd, 0x0c, 0x6c, 0xa5, 0x47, 0xf7, 0xf6, 0x00, 0x79, 0x4a, 0x11,
];

const HEADER: &[u8] = b"[offset:0]\n";

const IP: [u8; 64] = [
    58, 50, 42, 34, 26, 18, 10, 2, 60, 52, 44, 36, 28, 20, 12, 4,
    62, 54, 46, 38, 30, 22, 14, 6, 64, 56, 48, 40, 32, 24, 16, 8,
    57, 49, 41, 33, 25, 17, 9, 1, 59, 51, 43, 35, 27, 19, 11, 3,
    61, 53, 45, 37, 29, 21, 13, 5, 63, 55, 47, 39, 31, 23, 15, 7,
];

const FP: [u8; 64] = [
    40, 8, 48, 16, 56, 24, 64, 32, 39, 7, 47, 15, 55, 23, 63, 31,
    38, 6, 46, 14, 54, 22, 62, 30, 37, 5, 45, 13, 53, 21, 61, 29,
    36, 4, 44, 12, 52, 20, 60, 28, 35, 3, 43, 11, 51, 19, 59, 27,
    34, 2, 42, 10, 50, 18, 58, 26, 33, 1, 41, 9, 49, 17, 57, 25,
];

const E_TABLE: [u8; 48] = [
    32, 1, 2, 3, 4, 5, 4, 5, 6, 7, 8, 9, 8, 9, 10, 11,
    12, 13, 12, 13, 14, 15, 16, 17, 16, 17, 18, 19, 20, 21, 20, 21,
    22, 23, 24, 25, 24, 25, 26, 27, 28, 29, 28, 29, 30, 31, 32, 1,
];

const P_TABLE: [u8; 32] = [
    16, 7, 20, 21, 29, 12, 28, 17, 1, 15, 23, 26, 5, 18, 31, 10,
    2, 8, 24, 14, 32, 27, 3, 9, 19, 13, 30, 6, 22, 11, 4, 25,
];

const PC1C: [u8; 28] = [
    57, 49, 41, 33, 25, 17, 9, 1, 58, 50, 42, 34, 26, 18,
    10, 2, 59, 51, 43, 35, 27, 19, 11, 3, 60, 52, 44, 36,
];

const PC1D: [u8; 28] = [
    63, 55, 47, 39, 31, 23, 15, 7, 62, 54, 46, 38, 30, 22,
    14, 6, 61, 53, 45, 37, 29, 21, 13, 5, 28, 20, 12, 4,
];

const PC2: [u8; 48] = [
    14, 17, 11, 24, 1, 5, 3, 28, 15, 6, 21, 10, 23, 19, 12, 4,
    26, 8, 16, 7, 27, 20, 13, 2, 41, 52, 31, 37, 47, 55, 30, 40,
    51, 45, 33, 48, 44, 49, 39, 56, 34, 53, 46, 42, 50, 36, 29, 32,
];

const SH: [u32; 16] = [1, 1, 2, 2, 2, 2, 2, 2, 1, 2, 2, 2, 2, 2, 2, 1];

const SB_HEX: &[u8] = concat!(
    "e04fd7142ef2bd813aa66ccb599503784f1ce882d46921b7f5cb937e3aa0560d",
    "f31d84e76fb2384f9c7021dac6095ba50de87ab1a34fd4125b86c76c90352ef9",
    "ad0790e96334f65a12d8c57ebc4b2f81d16a4d9086f93807b41f2ec35ba5e27c",
    "7dd8eb35066f90a31427825cb1ca4ef9a36f9006caba7dd8f91435eb5c27824e",
    "2ecb421c74a7bd6185503ffad309e8964b281cb7a1de728df69fc0596a3405e3",
    "ca1fa4f2972c698506d13d4ee07b53b894e3f25c2985cf3a7b0e41a716d0b86d",
    "4db02be7f40981da3ec3957c52af6816164bbdd8c1347ae7a9f5608f0e52932c",
    "d12f8d486af3b714ac9536eb500ec97272b14e1794cae82d0f6ca9d0f335568b"
)
.as_bytes();

#[inline]
const fn sb_nibble(idx: usize) -> u32 {
    let c = SB_HEX[idx];
    if c <= b'9' {
        (c - b'0') as u32
    } else {
        (c - b'a' + 10) as u32
    }
}

#[inline]
fn read_u32_le(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}

#[inline]
fn write_u32_le(b: &mut [u8], off: usize, v: u32) {
    let bytes = v.to_le_bytes();
    b[off..off + 4].copy_from_slice(&bytes);
}

pub fn make_subkeys(key8: &[u8; 8]) -> [u32; 32] {
    let k0 = read_u32_le(key8, 0);
    let k1 = read_u32_le(key8, 4);
    let mut c: u32 = 0;
    let mut d: u32 = 0;

    for i in 0..28 {
        let p = PC1C[i];
        let src = if p > 32 { k1 } else { k0 };
        if (src & (0x8000_0000u32 >> ((p - 1) & 31))) != 0 {
            c |= 0x8000_0000u32 >> i;
        }
        let p = PC1D[i];
        let src = if p > 32 { k1 } else { k0 };
        if (src & (0x8000_0000u32 >> ((p - 1) & 31))) != 0 {
            d |= 0x8000_0000u32 >> i;
        }
    }

    let mut subs = [0u32; 32];
    for r in 0..16 {
        let sh = SH[r];
        let top = if sh == 1 { 0x8000_0000u32 } else { 0xC000_0000u32 };
        let rot = if sh == 1 { 27 } else { 26 };
        c = (c << sh) | (((c & top) >> rot) & 0xFFFF_FFF0u32);
        d = (d << sh) | (((d & top) >> rot) & 0xFFFF_FFF0u32);

        let mut sk0 = 0u32;
        let mut sk1 = 0u32;
        for (i, &p) in PC2.iter().enumerate().take(24) {
            if (c & (0x8000_0000u32 >> ((p - 1) & 31))) != 0 {
                sk0 |= 0x8000_0000u32 >> i;
            }
        }
        for (i, &p) in PC2.iter().enumerate().skip(24) {
            if (d & (0x8000_0000u32 >> ((p - 28) & 31))) != 0 {
                sk1 |= 0x8000_0000u32 >> (i - 24);
            }
        }
        subs[r * 2] = sk0;
        subs[r * 2 + 1] = sk1;
    }
    subs
}

pub fn des_block(buf: &mut [u8], off: usize, subs: &[u32; 32], decrypt: bool) {
    let w0 = read_u32_le(buf, off);
    let w1 = read_u32_le(buf, off + 4);
    let mut l = 0u32;
    let mut r = 0u32;

    for (i, &p) in IP.iter().enumerate() {
        let src = if p > 32 { w1 } else { w0 };
        if (src & (0x8000_0000u32 >> ((p - 1) & 31))) != 0 {
            if i < 32 {
                l |= 0x8000_0000u32 >> i;
            } else {
                r |= 0x8000_0000u32 >> (i - 32);
            }
        }
    }

    for step in 0..16 {
        let round = if decrypt { 15 - step } else { step };
        let mut e0 = 0u32;
        let mut e1 = 0u32;
        for (i, &p) in E_TABLE.iter().enumerate() {
            if (r & (0x8000_0000u32 >> ((p - 1) & 31))) != 0 {
                if i < 24 {
                    e0 |= 0x8000_0000u32 >> i;
                } else {
                    e1 |= 0x8000_0000u32 >> (i - 24);
                }
            }
        }
        e0 ^= subs[round * 2];
        e1 ^= subs[round * 2 + 1];

        let mut s = 0u32;
        s = (s | sb_nibble(((e0 >> 26) & 0x3F) as usize)) << 4;
        s = (s | sb_nibble(64 + ((e0 >> 20) & 0x3F) as usize)) << 4;
        s = (s | sb_nibble(128 + ((e0 >> 14) & 0x3F) as usize)) << 4;
        s = (s | sb_nibble(192 + ((e0 >> 8) & 0x3F) as usize)) << 4;
        s = (s | sb_nibble(256 + ((e1 >> 26) & 0x3F) as usize)) << 4;
        s = (s | sb_nibble(320 + ((e1 >> 20) & 0x3F) as usize)) << 4;
        s = (s | sb_nibble(384 + ((e1 >> 14) & 0x3F) as usize)) << 4;
        s |= sb_nibble(448 + ((e1 >> 8) & 0x3F) as usize);

        let mut f = 0u32;
        for (i, &p) in P_TABLE.iter().enumerate() {
            if (s & (0x8000_0000u32 >> ((p - 1) & 31))) != 0 {
                f |= 0x8000_0000u32 >> i;
            }
        }
        let nl = r;
        r = l ^ f;
        l = nl;
    }

    std::mem::swap(&mut l, &mut r);

    let mut o0 = 0u32;
    let mut o1 = 0u32;
    for (i, &p) in FP.iter().enumerate() {
        let src = if p > 32 { r } else { l };
        if (src & (0x8000_0000u32 >> ((p - 1) & 31))) != 0 {
            if i < 32 {
                o0 |= 0x8000_0000u32 >> i;
            } else {
                o1 |= 0x8000_0000u32 >> (i - 32);
            }
        }
    }
    write_u32_le(buf, off, o0);
    write_u32_le(buf, off + 4, o1);
}

pub fn inflate_zlib(raw: &[u8]) -> Option<String> {
    const MAX_INFLATE: usize = 4 * 1024 * 1024;
    if raw.len() < 2 {
        return None;
    }
    let first = raw[0] as u16;
    let second = raw[1] as u16;
    if first != 0x78 || (first * 256 + second) % 31 != 0 || (second & 32) != 0 {
        return None;
    }
    let mut decoder = ZlibDecoder::new(raw);
    let mut out = Vec::new();
    // Read limit + 1 bytes so oversized payloads are explicitly rejected instead of silently truncated.
    let mut limited = decoder.by_ref().take((MAX_INFLATE + 1) as u64);
    limited.read_to_end(&mut out).ok()?;
    if out.len() > MAX_INFLATE {
        return None;
    }
    String::from_utf8(out).ok()
}

pub fn try_decrypt_qrc(raw: &[u8]) -> Option<String> {
    if raw.len() < 19 || raw.len() > 0x80000 || (raw.len() - 11) % 8 != 0 {
        return None;
    }
    for (i, &expected) in HEADER.iter().enumerate() {
        let idx = (i.wrapping_mul(i).wrapping_add(0x1b)) as u8 as usize;
        if (raw[i] ^ LAYER1_TABLE[idx]) != expected {
            return None;
        }
    }

    let plen = raw.len() - 11;
    let mut pay = vec![0u8; plen];
    for (i, byte) in pay.iter_mut().enumerate() {
        let pos = i + 11;
        let idx = (pos.wrapping_mul(pos).wrapping_add(0x1b)) as u8 as usize;
        *byte = raw[pos] ^ LAYER1_TABLE[idx];
    }

    let sk1 = make_subkeys(b"!@#)(*$%");
    let sk2 = make_subkeys(b"123ZXC!@");
    let sk3 = make_subkeys(b"!@#)(NHL");

    for off in (0..plen).step_by(8) {
        des_block(&mut pay, off, &sk3, true);
        des_block(&mut pay, off, &sk2, false);
        des_block(&mut pay, off, &sk1, true);
    }

    inflate_zlib(&pay)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn des_vector_roundtrip() {
        let sk = make_subkeys(&[1, 2, 3, 4, 5, 6, 7, 8]);
        let mut blk = [0u8; 8];
        des_block(&mut blk, 0, &sk, false);
        assert_eq!(blk, [0xD9, 0xE7, 0xDB, 0xB9, 0x67, 0x34, 0x7C, 0x78]);
        des_block(&mut blk, 0, &sk, true);
        assert_eq!(blk, [0u8; 8]);
    }
}
