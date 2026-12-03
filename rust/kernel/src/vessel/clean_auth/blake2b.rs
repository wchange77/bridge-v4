//! Unkeyed BLAKE2b-512 for clean manifests, RFC 7693 sections 2 and 3.

const IV: [u64; 8] = [
    0x6a09e667f3bcc908, 0xbb67ae8584caa73b, 0x3c6ef372fe94f82b, 0xa54ff53a5f1d36f1,
    0x510e527fade682d1, 0x9b05688c2b3e6c1f, 0x1f83d9abfb41bd6b, 0x5be0cd19137e2179,
];
const SIGMA: [[usize; 16]; 10] = [
    [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15],
    [14, 10, 4, 8, 9, 15, 13, 6, 1, 12, 0, 2, 11, 7, 5, 3],
    [11, 8, 12, 0, 5, 2, 15, 13, 10, 14, 3, 6, 7, 1, 9, 4],
    [7, 9, 3, 1, 13, 12, 11, 14, 2, 6, 5, 10, 4, 0, 15, 8],
    [9, 0, 5, 7, 2, 4, 10, 15, 14, 1, 11, 12, 6, 8, 3, 13],
    [2, 12, 6, 10, 0, 11, 8, 3, 4, 13, 7, 5, 15, 14, 1, 9],
    [12, 5, 1, 15, 14, 13, 4, 10, 0, 7, 6, 3, 9, 2, 8, 11],
    [13, 11, 7, 14, 12, 1, 3, 9, 5, 0, 15, 4, 8, 6, 2, 10],
    [6, 15, 14, 9, 11, 3, 0, 8, 12, 2, 13, 7, 1, 4, 10, 5],
    [10, 2, 8, 4, 7, 6, 1, 5, 15, 11, 9, 14, 3, 12, 13, 0],
];
const MIX_WORDS: [[usize; 4]; 8] = [
    [0, 4, 8, 12], [1, 5, 9, 13], [2, 6, 10, 14], [3, 7, 11, 15],
    [0, 5, 10, 15], [1, 6, 11, 12], [2, 7, 8, 13], [3, 4, 9, 14],
];

fn mix(v: &mut [u64; 16], [a, b, c, d]: [usize; 4], x: u64, y: u64) {
    v[a] = v[a].wrapping_add(v[b]).wrapping_add(x);
    v[d] = (v[d] ^ v[a]).rotate_right(32);
    v[c] = v[c].wrapping_add(v[d]);
    v[b] = (v[b] ^ v[c]).rotate_right(24);
    v[a] = v[a].wrapping_add(v[b]).wrapping_add(y);
    v[d] = (v[d] ^ v[a]).rotate_right(16);
    v[c] = v[c].wrapping_add(v[d]);
    v[b] = (v[b] ^ v[c]).rotate_right(63);
}

fn compress(state: &mut [u64; 8], block: &[u8; 128], count: u128, last: bool) {
    let (words, _) = block.as_chunks::<8>();
    let words: [u64; 16] = std::array::from_fn(|i| u64::from_le_bytes(words[i]));
    let mut v = [0; 16];
    v[..8].copy_from_slice(state);
    v[8..].copy_from_slice(&IV);
    v[12] ^= count as u64;
    v[13] ^= (count >> 64) as u64;
    if last {
        v[14] = !v[14];
    }
    for schedule in SIGMA.iter().cycle().take(12) {
        for (positions, pair) in MIX_WORDS.into_iter().zip(schedule.chunks_exact(2)) {
            mix(&mut v, positions, words[pair[0]], words[pair[1]]);
        }
    }
    for (i, word) in state.iter_mut().enumerate() {
        *word ^= v[i] ^ v[i + 8];
    }
}

pub(super) fn digest(bytes: &[u8]) -> String {
    let mut state = IV;
    state[0] ^= 0x0101_0040; // Sequential, no key, 64-byte digest.
    let mut remaining = bytes;
    while remaining.len() > 128 {
        let (block, rest) = remaining.split_first_chunk::<128>().unwrap();
        compress(&mut state, block, (bytes.len() - rest.len()) as u128, false);
        remaining = rest;
    }
    // Even a full last block uses the final flag, and an empty input compresses one zero block.
    let mut last = [0; 128];
    last[..remaining.len()].copy_from_slice(remaining);
    compress(&mut state, &last, bytes.len() as u128, true);
    let mut result = [0; 64];
    for (out, word) in result.chunks_exact_mut(8).zip(state) {
        out.copy_from_slice(&word.to_le_bytes());
    }
    crate::sign::hex(&result)
}

#[cfg(test)]
mod tests {
    use super::digest;

    #[test]
    fn matches_rfc_and_reference_vectors() {
        // RFC 7693 Appendix A.
        assert_eq!(digest(b"abc"), concat!(
            "ba80a53f981c4d0d6a2797b69f12f6e94c212f14685ac4b74b12bb6fdbffa2d1",
            "7d87c5392aab792dc252d5de4533cc9518d38aa8dbf1925ab92386edd4009923"));
        // Unkeyed boundary vectors from BLAKE2/BLAKE2 testvectors/blake2-kat.json.
        let input: Vec<u8> = (0..129).collect();
        assert_eq!(digest(&input[..128]), concat!(
            "2319e3789c47e2daa5fe807f61bec2a1a6537fa03f19ff32e87eecbfd64b7e0e8",
            "ccff439ac333b040f19b0c4ddd11a61e24ac1fe0f10a039806c5dcc0da3d115"));
        assert_eq!(digest(&input), concat!(
            "f59711d44a031d5f97a9413c065d1e614c417ede998590325f49bad2fd444d3e4",
            "418be19aec4e11449ac1a57207898bc57d76a1bcf3566292c20c683a5c4648f"));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn matches_coreutils_b2sum_at_block_boundaries() {
        let path = "/usr/bin/b2sum";
        if !std::path::Path::new(path).is_file() {
            eprintln!("{path} unavailable; reference vectors still apply");
            return;
        }
        let input: Vec<_> = (0u8..=255).cycle().take(65_537).collect();
        for size in [0, 1, 127, 128, 129, 255, 256, 257, 4096, input.len()] {
            let bytes = &input[..size];
            let got = crate::proc::run_input(std::process::Command::new(path).env_clear(), bytes, 5).unwrap().unwrap();
            assert!(got.status.success(), "{size} bytes");
            let expected = std::str::from_utf8(&got.out).unwrap().split_whitespace().next().unwrap();
            assert_eq!(digest(bytes), expected, "{size} bytes");
        }
    }
}
