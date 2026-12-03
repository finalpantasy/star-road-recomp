//! SHA-256 (FIPS 180-4), used for the object cache names.
const K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5, 0xd807aa98, 0x12835b01,
    0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc,
    0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147,
    0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116, 0x1e376c08,
    0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3, 0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208,
    0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

pub struct Sha256 {
    h: [u32; 8],
    buf: Vec<u8>,
    len: u64,
}

impl Default for Sha256 {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(target_arch = "x86_64")]
mod ni {
    use super::K;
    use std::arch::x86_64::*;

    #[inline]
    #[target_feature(enable = "sha,sse2,ssse3,sse4.1")]
    unsafe fn schedule(v0: __m128i, v1: __m128i, v2: __m128i, v3: __m128i) -> __m128i {
        let t1 = _mm_sha256msg1_epu32(v0, v1);
        let t2 = _mm_alignr_epi8(v3, v2, 4);
        _mm_sha256msg2_epu32(_mm_add_epi32(t1, t2), v3)
    }

    /// Process whole 64-byte blocks with the SHA extensions.
    #[target_feature(enable = "sha,sse2,ssse3,sse4.1")]
    pub unsafe fn blocks(h: &mut [u32; 8], data: &[u8]) {
        let mask = _mm_set_epi64x(0x0C0D_0E0F_0809_0A0Bu64 as i64, 0x0405_0607_0001_0203u64 as i64);
        let tmp = _mm_loadu_si128(h.as_ptr() as *const __m128i);
        let s1 = _mm_loadu_si128(h.as_ptr().add(4) as *const __m128i);
        let tmp = _mm_shuffle_epi32(tmp, 0xB1);
        let s1 = _mm_shuffle_epi32(s1, 0x1B);
        let mut abef = _mm_alignr_epi8(tmp, s1, 8);
        let mut cdgh = _mm_blend_epi16(s1, tmp, 0xF0);
        for blk in data.chunks_exact(64) {
            let (sa, sc) = (abef, cdgh);
            let p = blk.as_ptr() as *const __m128i;
            let mut w = [
                _mm_shuffle_epi8(_mm_loadu_si128(p), mask),
                _mm_shuffle_epi8(_mm_loadu_si128(p.add(1)), mask),
                _mm_shuffle_epi8(_mm_loadu_si128(p.add(2)), mask),
                _mm_shuffle_epi8(_mm_loadu_si128(p.add(3)), mask),
            ];
            for i in 0..16 {
                let cur = if i < 4 {
                    w[i]
                } else {
                    let nw = schedule(w[0], w[1], w[2], w[3]);
                    w = [w[1], w[2], w[3], nw];
                    nw
                };
                let kv = _mm_loadu_si128(K.as_ptr().add(4 * i) as *const __m128i);
                let t1 = _mm_add_epi32(cur, kv);
                cdgh = _mm_sha256rnds2_epu32(cdgh, abef, t1);
                let t2 = _mm_shuffle_epi32(t1, 0x0E);
                abef = _mm_sha256rnds2_epu32(abef, cdgh, t2);
            }
            abef = _mm_add_epi32(abef, sa);
            cdgh = _mm_add_epi32(cdgh, sc);
        }
        let t = _mm_shuffle_epi32(abef, 0x1B);
        let s1 = _mm_shuffle_epi32(cdgh, 0xB1);
        let s0 = _mm_blend_epi16(t, s1, 0xF0);
        let s1 = _mm_alignr_epi8(s1, t, 8);
        _mm_storeu_si128(h.as_mut_ptr() as *mut __m128i, s0);
        _mm_storeu_si128(h.as_mut_ptr().add(4) as *mut __m128i, s1);
    }

    pub fn available() -> bool {
        is_x86_feature_detected!("sha") && is_x86_feature_detected!("sse4.1") && is_x86_feature_detected!("ssse3")
    }
}

/// Whole blocks (a multiple of 64 bytes).
fn blocks(h: &mut [u32; 8], data: &[u8]) {
    #[cfg(target_arch = "x86_64")]
    {
        if ni::available() {
            // SAFETY: the CPU features were checked at run time
            unsafe { ni::blocks(h, data) };
            return;
        }
    }
    for b in data.chunks_exact(64) {
        Sha256::block(h, b);
    }
}

impl Sha256 {
    pub fn new() -> Sha256 {
        Sha256 {
            h: [0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19],
            buf: Vec::with_capacity(64),
            len: 0,
        }
    }

    fn block(h: &mut [u32; 8], b: &[u8]) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([b[4 * i], b[4 * i + 1], b[4 * i + 2], b[4 * i + 3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let mut v = *h;
        for i in 0..64 {
            let s1 = v[4].rotate_right(6) ^ v[4].rotate_right(11) ^ v[4].rotate_right(25);
            let ch = (v[4] & v[5]) ^ (!v[4] & v[6]);
            let t1 = v[7].wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
            let s0 = v[0].rotate_right(2) ^ v[0].rotate_right(13) ^ v[0].rotate_right(22);
            let maj = (v[0] & v[1]) ^ (v[0] & v[2]) ^ (v[1] & v[2]);
            let t2 = s0.wrapping_add(maj);
            v[7] = v[6];
            v[6] = v[5];
            v[5] = v[4];
            v[4] = v[3].wrapping_add(t1);
            v[3] = v[2];
            v[2] = v[1];
            v[1] = v[0];
            v[0] = t1.wrapping_add(t2);
        }
        for i in 0..8 {
            h[i] = h[i].wrapping_add(v[i]);
        }
    }

    pub fn update(&mut self, mut data: &[u8]) {
        self.len += data.len() as u64;
        if !self.buf.is_empty() {
            let need = 64 - self.buf.len();
            let take = need.min(data.len());
            self.buf.extend_from_slice(&data[..take]);
            data = &data[take..];
            if self.buf.len() == 64 {
                let b = std::mem::take(&mut self.buf);
                Self::block(&mut self.h, &b);
            }
        }
        let full = data.len() / 64 * 64;
        if full > 0 {
            blocks(&mut self.h, &data[..full]);
            data = &data[full..];
        }
        while data.len() >= 64 {
            Self::block(&mut self.h, &data[..64]);
            data = &data[64..];
        }
        if !data.is_empty() {
            self.buf.extend_from_slice(data);
        }
    }

    pub fn hexdigest(mut self) -> String {
        let bits = self.len * 8;
        let mut pad = vec![0x80u8];
        while (self.buf.len() + pad.len()) % 64 != 56 {
            pad.push(0);
        }
        pad.extend_from_slice(&bits.to_be_bytes());
        let saved = self.len;
        self.update(&pad);
        self.len = saved;
        self.h.iter().map(|x| format!("{:08x}", x)).collect()
    }
}

pub fn hex(data: &[u8]) -> String {
    let mut s = Sha256::new();
    s.update(data);
    s.hexdigest()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn vectors() {
        assert_eq!(hex(b""), "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
        assert_eq!(hex(b"abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        let long = vec![b'a'; 1000];
        assert_eq!(hex(&long), "41edece42d63e8d9bf515a9ba6932e1c20cbc9f5a5d134645adb5db1b9737ea3");
    }

    fn scalar(data: &[u8]) -> String {
        let mut h = [0x6a09e667u32, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19];
        let mut m = data.to_vec();
        m.push(0x80);
        while m.len() % 64 != 56 {
            m.push(0);
        }
        m.extend_from_slice(&((data.len() as u64) * 8).to_be_bytes());
        for b in m.chunks_exact(64) {
            Sha256::block(&mut h, b);
        }
        h.iter().map(|x| format!("{:08x}", x)).collect()
    }

    #[test]
    fn hardware_matches_scalar() {
        let mut x = 0x1234_5678u32;
        let data: Vec<u8> = (0..200_000)
            .map(|_| {
                x = x.wrapping_mul(1664525).wrapping_add(1013904223);
                (x >> 24) as u8
            })
            .collect();
        for n in [0usize, 1, 55, 56, 63, 64, 65, 127, 128, 1000, 4096, 199_999] {
            assert_eq!(hex(&data[..n]), scalar(&data[..n]), "len {}", n);
        }
        // split updates across block boundaries
        let mut s = Sha256::new();
        s.update(&data[..30]);
        s.update(&data[30..5000]);
        s.update(&data[5000..70000]);
        assert_eq!(s.hexdigest(), scalar(&data[..70000]));
    }
}
