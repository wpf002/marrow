//! BLAKE2b without a key, as RFC 7693 defines it.

const BLOCK_BYTES: usize = 128;
pub const LONGEST_HASH: usize = 64;
const ROUNDS: usize = 12;

const INITIAL: [u64; 8] = [
    0x6a09_e667_f3bc_c908,
    0xbb67_ae85_84ca_a73b,
    0x3c6e_f372_fe94_f82b,
    0xa54f_f53a_5f1d_36f1,
    0x510e_527f_ade6_82d1,
    0x9b05_688c_2b3e_6c1f,
    0x1f83_d9ab_fb41_bd6b,
    0x5be0_cd19_137e_2179,
];

/// The order in which each round takes the words of the block. The last two rounds use the first two
/// again.
const ORDERS: [[usize; 16]; 10] = [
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

pub struct Blake2b {
    state: [u64; 8],
    block: [u8; BLOCK_BYTES],
    /// Bytes in `block`. It is only compressed when more follow, because the last one is special.
    filled: usize,
    /// Bytes before `block`.
    count: u128,
}

impl Blake2b {
    /// The hash gets 1 to [`LONGEST_HASH`] bytes, which changes all of it.
    pub fn new(hash_bytes: usize) -> Self {
        assert!((1..=LONGEST_HASH).contains(&hash_bytes));
        const PARAMETERS: u64 = 0x0101_0000;
        let mut state = INITIAL;
        state[0] ^= PARAMETERS ^ hash_bytes as u64;
        Self { state, block: [0; BLOCK_BYTES], filled: 0, count: 0 }
    }

    pub fn update(&mut self, mut data: &[u8]) {
        while !data.is_empty() {
            if self.filled == BLOCK_BYTES {
                self.count += BLOCK_BYTES as u128;
                self.compress(false);
                self.filled = 0;
            }
            let (now, later) = data.split_at(data.len().min(BLOCK_BYTES - self.filled));
            self.block[self.filled..][..now.len()].copy_from_slice(now);
            self.filled += now.len();
            data = later;
        }
    }

    /// Writes the hash. `hash` has the length that [`Self::new`] was told.
    pub fn finish(mut self, hash: &mut [u8]) {
        self.block[self.filled..].fill(0);
        self.count += self.filled as u128;
        self.compress(true);
        let bytes = self.state.iter().flat_map(|word| word.to_le_bytes());
        for (target, byte) in hash.iter_mut().zip(bytes) {
            *target = byte;
        }
    }

    fn compress(&mut self, is_last: bool) {
        let mut message = [0; 16];
        for (word, bytes) in message.iter_mut().zip(self.block.as_chunks().0) {
            *word = u64::from_le_bytes(*bytes);
        }
        let mut work = [0; 16];
        work[..8].copy_from_slice(&self.state);
        work[8..].copy_from_slice(&INITIAL);
        work[12] ^= self.count as u64;
        work[13] ^= (self.count >> 64) as u64;
        if is_last {
            work[14] = !work[14];
        }
        for round in 0..ROUNDS {
            let word = |index: usize| message[ORDERS[round % ORDERS.len()][index]];
            for column in 0..4 {
                let places = [column, column + 4, column + 8, column + 12];
                mix(&mut work, places, word(2 * column), word(2 * column + 1));
            }
            for diagonal in 0..4 {
                let places = [
                    diagonal,
                    4 + (diagonal + 1) % 4,
                    8 + (diagonal + 2) % 4,
                    12 + (diagonal + 3) % 4,
                ];
                mix(&mut work, places, word(8 + 2 * diagonal), word(9 + 2 * diagonal));
            }
        }
        for (index, word) in self.state.iter_mut().enumerate() {
            *word ^= work[index] ^ work[index + 8];
        }
    }
}

fn mix(work: &mut [u64; 16], [a, b, c, d]: [usize; 4], first: u64, second: u64) {
    work[a] = work[a].wrapping_add(work[b]).wrapping_add(first);
    work[d] = (work[d] ^ work[a]).rotate_right(32);
    work[c] = work[c].wrapping_add(work[d]);
    work[b] = (work[b] ^ work[c]).rotate_right(24);
    work[a] = work[a].wrapping_add(work[b]).wrapping_add(second);
    work[d] = (work[d] ^ work[a]).rotate_right(16);
    work[c] = work[c].wrapping_add(work[d]);
    work[b] = (work[b] ^ work[c]).rotate_right(63);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::from_hexadecimal;

    fn hash<const LENGTH: usize>(data: &[u8]) -> [u8; LENGTH] {
        let mut state = Blake2b::new(LENGTH);
        state.update(data);
        let mut hash = [0; LENGTH];
        state.finish(&mut hash);
        hash
    }

    /// The input of the self test in appendix E of the RFC.
    fn self_test_input(length: usize, seed: u32) -> Vec<u8> {
        let mut first = 0xdead_4bad_u32.wrapping_mul(seed);
        let mut second = 1_u32;
        let step = |_| {
            let sum = first.wrapping_add(second);
            (first, second) = (second, sum);
            (sum >> 24) as u8
        };
        (0..length).map(step).collect()
    }

    #[test]
    fn the_example_of_the_rfc_gives_its_hash() {
        assert_eq!(
            hash::<64>(b"abc")[..],
            from_hexadecimal(
                "ba80a53f981c4d0d6a2797b69f12f6e94c212f14685ac4b74b12bb6fdbffa2d1\
                 7d87c5392aab792dc252d5de4533cc9518d38aa8dbf1925ab92386edd4009923"
            )
        );
    }

    /// The hash was made with another implementation, which also gives the result that the RFC
    /// has for all inputs with and without keys.
    #[test]
    fn the_inputs_of_the_self_test_without_keys_give_their_hash() {
        const LENGTHS: [usize; 6] = [0, 3, 128, 129, 255, 1024];
        let mut all = Blake2b::new(32);
        for hash_bytes in [20, 32, 48, 64] {
            for length in LENGTHS {
                let mut state = Blake2b::new(hash_bytes);
                state.update(&self_test_input(length, length as u32));
                let mut hash = [0; LONGEST_HASH];
                state.finish(&mut hash[..hash_bytes]);
                all.update(&hash[..hash_bytes]);
            }
        }
        let mut hash = [0; 32];
        all.finish(&mut hash);
        let expected = "681f345ad53c6360214ea500fd259edddbca775f605fad81b9b189d6d88e15c6";
        assert_eq!(hash[..], from_hexadecimal(expected));
    }

    #[test]
    fn pieces_give_the_same_hash_as_the_whole() {
        let input = self_test_input(1000, 7);
        for size in [1, 63, 127, 128, 129, 500] {
            let mut state = Blake2b::new(48);
            for piece in input.chunks(size) {
                state.update(piece);
            }
            let mut pieces = [0; 48];
            state.finish(&mut pieces);
            assert_eq!(pieces, hash::<48>(&input));
        }
    }
}
