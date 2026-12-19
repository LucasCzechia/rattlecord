//! SHA-1 (RFC 3174). RFC 6455 uses it for the handshake's accept value, a check against a
//! confused server and nothing secret, so SHA-1's collision weakness does not matter here.

pub fn sha1(data: &[u8]) -> [u8; 20] {
    let mut state: [u32; 5] = [0x67452301, 0xEFCDAB89, 0x98BADCFE, 0x10325476, 0xC3D2E1F0];
    let bits = (data.len() as u64).wrapping_mul(8);
    let mut message = data.to_vec();
    message.push(0x80);
    while message.len() % 64 != 56 {
        message.push(0);
    }
    let mut i = 0;
    while i < 8 {
        message.push((bits >> (56 - 8 * i)) as u8);
        i += 1;
    }

    let mut block = 0;
    while block < message.len() {
        let mut words = [0u32; 80];
        let mut t = 0;
        while t < 16 {
            let at = block + 4 * t;
            words[t] = ((message[at] as u32) << 24)
                | ((message[at + 1] as u32) << 16)
                | ((message[at + 2] as u32) << 8)
                | (message[at + 3] as u32);
            t += 1;
        }
        while t < 80 {
            words[t] = (words[t - 3] ^ words[t - 8] ^ words[t - 14] ^ words[t - 16]).rotate_left(1);
            t += 1;
        }

        let mut a = state[0];
        let mut b = state[1];
        let mut c = state[2];
        let mut d = state[3];
        let mut e = state[4];
        t = 0;
        while t < 80 {
            let (mix, constant) = if t < 20 {
                ((b & c) | (!b & d), 0x5A827999u32)
            } else if t < 40 {
                (b ^ c ^ d, 0x6ED9EBA1u32)
            } else if t < 60 {
                ((b & c) | (b & d) | (c & d), 0x8F1BBCDCu32)
            } else {
                (b ^ c ^ d, 0xCA62C1D6u32)
            };
            let next = a
                .rotate_left(5)
                .wrapping_add(mix)
                .wrapping_add(e)
                .wrapping_add(constant)
                .wrapping_add(words[t]);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = next;
            t += 1;
        }
        state[0] = state[0].wrapping_add(a);
        state[1] = state[1].wrapping_add(b);
        state[2] = state[2].wrapping_add(c);
        state[3] = state[3].wrapping_add(d);
        state[4] = state[4].wrapping_add(e);
        block += 64;
    }

    let mut digest = [0u8; 20];
    let mut i = 0;
    while i < 5 {
        digest[4 * i] = (state[i] >> 24) as u8;
        digest[4 * i + 1] = (state[i] >> 16) as u8;
        digest[4 * i + 2] = (state[i] >> 8) as u8;
        digest[4 * i + 3] = state[i] as u8;
        i += 1;
    }
    digest
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(bytes: &[u8]) -> String {
        let digits = b"0123456789abcdef";
        let mut out = String::new();
        for byte in bytes {
            out.push(digits[(byte >> 4) as usize] as char);
            out.push(digits[(byte & 0xf) as usize] as char);
        }
        out
    }

    #[test]
    fn matches_the_rfc_3174_vectors() {
        assert_eq!(hex(&sha1(b"")), "da39a3ee5e6b4b0d3255bfef95601890afd80709");
        assert_eq!(hex(&sha1(b"abc")), "a9993e364706816aba3e25717850c26c9cd0d89d");
        assert_eq!(
            hex(&sha1(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq")),
            "84983e441c3bd26ebaae4aa1f95129e5e54670f1"
        );
    }

    #[test]
    fn crosses_a_block_boundary() {
        let million = vec![b'a'; 1_000_000];
        assert_eq!(hex(&sha1(&million)), "34aa973cd4c4daa4f61eeb2bdbad27316534016f");
    }
}
