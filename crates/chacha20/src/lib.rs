//! Random numbers from ChaCha20 (RFC 8439).

#![cfg_attr(not(test), no_std)]

use abi::SocketAddress;

const CONSTANTS: [u32; 4] = [0x6170_7865, 0x3320_646e, 0x7962_2d32, 0x6b20_6574];
const KEY_BYTES: usize = 32;
const DOUBLE_ROUNDS: usize = 10;

type Key = [u32; 8];

fn key_from_bytes(bytes: [u8; KEY_BYTES]) -> Key {
    core::array::from_fn(|word| {
        u32::from_le_bytes(core::array::from_fn(|byte| bytes[4 * word + byte]))
    })
}

fn quarter_round(state: &mut [u32; 16], [a, b, c, d]: [usize; 4]) {
    state[a] = state[a].wrapping_add(state[b]);
    state[d] = (state[d] ^ state[a]).rotate_left(16);
    state[c] = state[c].wrapping_add(state[d]);
    state[b] = (state[b] ^ state[c]).rotate_left(12);
    state[a] = state[a].wrapping_add(state[b]);
    state[d] = (state[d] ^ state[a]).rotate_left(8);
    state[c] = state[c].wrapping_add(state[d]);
    state[b] = (state[b] ^ state[c]).rotate_left(7);
}

fn block(key: &Key, counter: u32, nonce: [u32; 3]) -> [u32; 16] {
    let mut start = [0; 16];
    start[..4].copy_from_slice(&CONSTANTS);
    start[4..12].copy_from_slice(key);
    start[12] = counter;
    start[13..].copy_from_slice(&nonce);
    let mut state = start;
    for _ in 0..DOUBLE_ROUNDS {
        for column in 0..4 {
            quarter_round(&mut state, [column, column + 4, column + 8, column + 12]);
        }
        for column in 0..4 {
            let diagonal =
                [column, 4 + (column + 1) % 4, 8 + (column + 2) % 4, 12 + (column + 3) % 4];
            quarter_round(&mut state, diagonal);
        }
    }
    core::array::from_fn(|word| state[word].wrapping_add(start[word]))
}

/// Gives numbers that nobody can guess who doesn't know the seed. The key is replaced after each
/// request, so the state never tells what was given out before.
pub struct Generator {
    key: Key,
}

impl Generator {
    pub fn new(seed: [u8; KEY_BYTES]) -> Self {
        Self { key: key_from_bytes(seed) }
    }

    /// Adding bytes to the key by exclusive or loses nothing of it, whatever they are.
    pub fn stir(&mut self, entropy: &[u8]) {
        for part in entropy.chunks(KEY_BYTES) {
            let mut bytes = [0; KEY_BYTES];
            bytes[..part.len()].copy_from_slice(part);
            for (word, addition) in self.key.iter_mut().zip(key_from_bytes(bytes)) {
                *word ^= addition;
            }
            self.next_words();
        }
    }

    fn next_words(&mut self) -> Key {
        let output = block(&self.key, 0, [0; 3]);
        self.key.copy_from_slice(&output[..8]);
        core::array::from_fn(|word| output[8 + word])
    }

    /// Fills the bytes with random ones.
    pub fn fill(&mut self, bytes: &mut [u8]) {
        for part in bytes.chunks_mut(KEY_BYTES) {
            let words = self.next_words();
            for (target, word) in part.chunks_mut(size_of::<u32>()).zip(words) {
                target.copy_from_slice(&word.to_le_bytes()[..target.len()]);
            }
        }
    }

    pub fn next_u32(&mut self) -> u32 {
        self.next_words()[0]
    }

    pub fn next_u16(&mut self) -> u16 {
        self.next_u32() as u16
    }

    pub fn next_function(&mut self) -> KeyedFunction {
        KeyedFunction { key: self.next_words() }
    }
}

/// Gives each pair of addresses a number of its own that nobody can guess who doesn't know the key.
pub struct KeyedFunction {
    key: Key,
}

impl KeyedFunction {
    pub fn number(&self, local: SocketAddress, peer: SocketAddress) -> u32 {
        let ports = u32::from(local.port) << 16 | u32::from(peer.port);
        let nonce = [u32::from_be_bytes(local.address), u32::from_be_bytes(peer.address), ports];
        block(&self.key, 0, nonce)[0]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_block_is_that_of_the_standard() {
        let key = key_from_bytes(core::array::from_fn(|index| index as u8));
        // RFC 8439, section 2.3.2.
        let expected = [
            0xe4e7_f110,
            0x1559_3bd1,
            0x1fdd_0f50,
            0xc471_20a3,
            0xc7f4_d1c7,
            0x0368_c033,
            0x9aaa_2204,
            0x4e6c_d4c3,
            0x4664_82d2,
            0x09aa_9f07,
            0x05d7_c214,
            0xa202_8bd9,
            0xd19c_12b5,
            0xb94e_16de,
            0xe883_d0cb,
            0x4e3c_50a2,
        ];
        assert_eq!(block(&key, 1, [0x0900_0000, 0x4a00_0000, 0]), expected);
        // Appendix A.1, test vector 1.
        let zeros = block(&[0; 8], 0, [0; 3]);
        assert_eq!(zeros[..4], [0xade0_b876, 0x903d_f1a0, 0xe56a_5d40, 0x28bd_8653]);
    }

    #[test]
    fn numbers_depend_on_the_seed_and_on_all_that_is_stirred_in() {
        let numbers = |seed: u8, entropy: &[u8]| {
            let mut generator = Generator::new([seed; 32]);
            generator.stir(entropy);
            [generator.next_u32(), generator.next_u32(), generator.next_u32()]
        };
        let long = [3; 100];
        let mut changed = long;
        changed[99] ^= 1;
        let all = [numbers(1, &[]), numbers(2, &[]), numbers(1, &[0]), numbers(1, &long)]
            .into_iter()
            .chain([numbers(1, &changed)])
            .collect::<Vec<_>>();
        for (index, first) in all.iter().enumerate() {
            assert!(first[0] != first[1] && first[1] != first[2]);
            assert!(all[index + 1..].iter().all(|second| first != second));
        }
        assert_eq!(numbers(1, &long), numbers(1, &long));
    }

    #[test]
    fn every_byte_is_filled_with_fresh_numbers() {
        let mut generator = Generator::new([5; 32]);
        for length in [0, 1, 31, 32, 33, 255, 256] {
            let mut seen = vec![0; length];
            for _ in 0..8 {
                let mut bytes = vec![0; length];
                generator.fill(&mut bytes);
                seen.iter_mut().zip(bytes).for_each(|(seen, byte)| *seen |= byte);
            }
            assert!(seen.iter().all(|byte| *byte != 0), "{length} bytes");
        }
        let mut bytes = [0; 256];
        generator.fill(&mut bytes);
        let mut parts: Vec<_> = bytes.chunks(8).collect();
        parts.sort_unstable();
        parts.dedup();
        assert_eq!(parts.len(), 32, "no part comes twice");
    }

    #[test]
    fn a_keyed_function_tells_all_parts_of_the_addresses_apart() {
        let function = Generator::new([7; 32]).next_function();
        let local = SocketAddress::new([10, 0, 0, 1], 80);
        let peer = SocketAddress::new([10, 0, 0, 2], 5000);
        let number = function.number(local, peer);
        assert_eq!(number, function.number(local, peer));
        assert_ne!(number, function.number(peer, local));
        assert_ne!(number, function.number(SocketAddress { port: 81, ..local }, peer));
        assert_ne!(number, function.number(local, SocketAddress { port: 5001, ..peer }));
        assert_ne!(number, Generator::new([8; 32]).next_function().number(local, peer));
    }
}
