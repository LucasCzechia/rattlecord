//! Base64 encoding (RFC 4648, the standard alphabet with padding), the one direction the
//! handshake needs: the nonce goes out encoded and the accept value is compared encoded.

const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub fn encode(data: &[u8]) -> String {
    let mut out = String::new();
    let mut i = 0;
    while i + 3 <= data.len() {
        let group = ((data[i] as u32) << 16) | ((data[i + 1] as u32) << 8) | (data[i + 2] as u32);
        push_sextets(group, 4, &mut out);
        i += 3;
    }
    let left = data.len() - i;
    if left == 1 {
        push_sextets((data[i] as u32) << 16, 2, &mut out);
        out.push_str("==");
    } else if left == 2 {
        push_sextets(((data[i] as u32) << 16) | ((data[i + 1] as u32) << 8), 3, &mut out);
        out.push('=');
    }
    out
}

fn push_sextets(group: u32, count: usize, out: &mut String) {
    let mut k = 0;
    while k < count {
        let index = (group >> (18 - 6 * k)) & 0x3f;
        out.push(ALPHABET[index as usize] as char);
        k += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_the_rfc_4648_vectors() {
        assert_eq!(encode(b""), "");
        assert_eq!(encode(b"f"), "Zg==");
        assert_eq!(encode(b"fo"), "Zm8=");
        assert_eq!(encode(b"foo"), "Zm9v");
        assert_eq!(encode(b"foob"), "Zm9vYg==");
        assert_eq!(encode(b"fooba"), "Zm9vYmE=");
        assert_eq!(encode(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn uses_the_last_two_characters_of_the_alphabet() {
        assert_eq!(encode(&[0xfb, 0xff]), "+/8=");
    }
}
