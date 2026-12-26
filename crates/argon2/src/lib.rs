//! Argon2id, the function of RFC 9106 that turns passwords into hashes and needs much memory for it.
#![cfg_attr(not(test), no_std)]

mod blake2b;
mod fill;

use blake2b::{Blake2b, LONGEST_HASH};
use fill::Filling;

const VERSION: u32 = 0x13;
/// The number of the variant Argon2id.
const VARIANT: u32 = 2;
/// Each lane is filled in so many slices, and a slice may use what other lanes have finished before.
const SLICES: usize = 4;
const WORDS: usize = 128;
const BLOCK_BYTES: usize = WORDS * size_of::<u64>();
pub const SHORTEST_SALT: usize = 8;
pub const SHORTEST_HASH: usize = 4;

/// 1 KiB of the memory.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(C, align(64))]
pub struct Block([u64; WORDS]);

impl Block {
    pub const ZERO: Self = Self([0; WORDS]);

    fn from_bytes(bytes: &[u8; BLOCK_BYTES]) -> Self {
        let mut words = [0; WORDS];
        for (word, bytes) in words.iter_mut().zip(bytes.as_chunks().0) {
            *word = u64::from_le_bytes(*bytes);
        }
        Self(words)
    }

    fn to_bytes(self) -> [u8; BLOCK_BYTES] {
        let mut bytes = [0; BLOCK_BYTES];
        for (target, word) in bytes.as_chunks_mut().0.iter_mut().zip(self.0) {
            *target = word.to_le_bytes();
        }
        bytes
    }

    fn mix_in(&mut self, other: &Self) {
        for (word, other) in self.0.iter_mut().zip(&other.0) {
            *word ^= other;
        }
    }
}

/// What makes a hash expensive.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cost {
    /// In KiB, which is also the number of blocks.
    pub memory: u32,
    pub passes: u32,
    pub lanes: u32,
}

/// The cost or a length isn't one that the RFC allows, or the memory has another size than the cost.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InvalidInput;

/// What is hashed.
#[derive(Clone, Copy, Default)]
pub struct Input<'a> {
    pub password: &'a [u8],
    pub salt: &'a [u8],
    /// A key that isn't stored with the hash, or nothing.
    pub secret: &'a [u8],
    pub associated_data: &'a [u8],
}

/// Fills `hash`. `memory` has `cost.memory` blocks. Their contents don't matter before, and tell
/// something about the password afterwards.
pub fn hash(
    input: &Input,
    cost: Cost,
    memory: &mut [Block],
    hash: &mut [u8],
) -> Result<(), InvalidInput> {
    const MOST_LANES: u32 = (1 << 24) - 1;
    let is_valid = (1..=MOST_LANES).contains(&cost.lanes)
        && cost.passes > 0
        && u64::from(cost.memory) >= 8 * u64::from(cost.lanes)
        && memory.len() == cost.memory as usize
        && input.salt.len() >= SHORTEST_SALT
        && hash.len() >= SHORTEST_HASH;
    let lengths = [input.password, input.salt, input.secret, input.associated_data, hash];
    if !is_valid || lengths.iter().any(|bytes| u32::try_from(bytes.len()).is_err()) {
        return Err(InvalidInput);
    }
    let lanes = cost.lanes as usize;
    let columns = memory.len() / (SLICES * lanes) * SLICES;
    let memory = &mut memory[..lanes * columns];
    let seed = seed(input, cost, hash.len() as u32);
    for (lane, blocks) in memory.chunks_exact_mut(columns).enumerate() {
        for (column, block) in blocks.iter_mut().take(2).enumerate() {
            let mut bytes = [0; BLOCK_BYTES];
            let position = [(column as u32).to_le_bytes(), (lane as u32).to_le_bytes()];
            long_hash(&[&seed, &position[0], &position[1]], &mut bytes);
            *block = Block::from_bytes(&bytes);
        }
    }
    Filling { memory, lanes, columns, passes: cost.passes as usize }.fill();

    let mut last = Block::ZERO;
    for blocks in memory.chunks_exact(columns) {
        last.mix_in(&blocks[columns - 1]);
    }
    long_hash(&[&last.to_bytes()], hash);
    Ok(())
}

/// `H0` in the RFC.
fn seed(input: &Input, cost: Cost, hash_bytes: u32) -> [u8; LONGEST_HASH] {
    let mut state = Blake2b::new(LONGEST_HASH);
    for number in [cost.lanes, hash_bytes, cost.memory, cost.passes, VERSION, VARIANT] {
        state.update(&number.to_le_bytes());
    }
    for bytes in [input.password, input.salt, input.secret, input.associated_data] {
        state.update(&(bytes.len() as u32).to_le_bytes());
        state.update(bytes);
    }
    let mut seed = [0; LONGEST_HASH];
    state.finish(&mut seed);
    seed
}

/// `H'` in the RFC: a hash of any length of all parts after each other.
fn long_hash(parts: &[&[u8]], hash: &mut [u8]) {
    const STEP: usize = LONGEST_HASH / 2;
    let mut state = Blake2b::new(hash.len().min(LONGEST_HASH));
    state.update(&(hash.len() as u32).to_le_bytes());
    for part in parts {
        state.update(part);
    }
    if hash.len() <= LONGEST_HASH {
        state.finish(hash);
        return;
    }
    let mut link = [0; LONGEST_HASH];
    state.finish(&mut link);
    let mut rest = hash;
    loop {
        let (now, later) = rest.split_at_mut(STEP);
        now.copy_from_slice(&link[..STEP]);
        rest = later;
        let length = rest.len().min(LONGEST_HASH);
        let mut state = Blake2b::new(length);
        state.update(&link);
        if rest.len() <= LONGEST_HASH {
            state.finish(rest);
            return;
        }
        state.finish(&mut link);
    }
}

/// Compares two hashes in a time that says nothing about where they differ.
pub fn is_same_hash(first: &[u8], second: &[u8]) -> bool {
    let difference = first.iter().zip(second).fold(0, |all, (first, second)| all | first ^ second);
    first.len() == second.len() && core::hint::black_box(difference) == 0
}

#[cfg(test)]
mod testing {
    pub fn from_hexadecimal(text: &str) -> Vec<u8> {
        let digits: Vec<u8> = text.chars().map(|digit| digit.to_digit(16).unwrap() as u8).collect();
        digits.chunks(2).map(|pair| pair[0] << 4 | pair[1]).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::from_hexadecimal;

    fn hash_with(input: &Input, cost: Cost, length: usize) -> Vec<u8> {
        let mut memory = vec![Block([u64::MAX; WORDS]); cost.memory as usize];
        let mut result = vec![0; length];
        hash(input, cost, &mut memory, &mut result).unwrap();
        result
    }

    const RFC_INPUT: Input =
        Input { password: &[1; 32], salt: &[2; 16], secret: &[3; 8], associated_data: &[4; 12] };
    const RFC_COST: Cost = Cost { memory: 32, passes: 3, lanes: 4 };

    #[test]
    fn the_test_vector_of_the_rfc_gives_its_seed_and_hash() {
        assert_eq!(
            seed(&RFC_INPUT, RFC_COST, 32)[..],
            from_hexadecimal(
                "2889de487eb42ae500c0007ed9252f1069eadec40d5765b485de6dc2437a67b8\
                 546a2f0acc1a0882db8fcf74714b472e94df421a5da1112ffa11434370a1e997"
            )
        );
        let expected = "0d640df58d78766c08c037a34a8b53c9d01ef0452d75b65eb52520e96b01e659";
        assert_eq!(hash_with(&RFC_INPUT, RFC_COST, 32), from_hexadecimal(expected));
    }

    /// The hashes were made with another implementation.
    #[test]
    fn other_costs_and_lengths_give_the_hashes_of_another_implementation() {
        let input = Input { password: b"password", salt: b"saltsaltsaltsalt", ..Input::default() };
        for (memory, passes, lanes, expected) in OTHER_HASHES {
            let expected = from_hexadecimal(expected);
            let cost = Cost { memory, passes, lanes };
            assert_eq!(hash_with(&input, cost, expected.len()), expected, "{cost:?}");
        }
    }

    const OTHER_HASHES: [(u32, u32, u32, &str); 6] = [
        (8, 1, 1, "f6a236f3"),
        (64, 1, 1, "59bf4338b29483094be5f8da77db5f08f534481028d0f118fdebc9461c2d511d"),
        (
            1024,
            2,
            1,
            "d30a7e972da99bc10ec43426f5a5a171197c7596c353d99564b6cef7959e374c\
         a9fa2468b453186478a5b8555739e643f2eb8c4f0d3e129a8d2cf8c4b3214262",
        ),
        (
            1000,
            3,
            4,
            "9581b458e5f3331b93dd44725cfd30e25f0f4049485e43cf3003e3542663ee82\
         8f4b42cbac761e6be34ae0e1fded656d115f1fbe83e7e3da98ac5448c2298672\
         71",
        ),
        (
            2056,
            1,
            3,
            "b54ae194f096d0b519264d6e88c8f65d2edd47cc801eabd40143566399761272\
         8d76d77c92446cd8c56e2e1ac214d3f70ef47d3b1a02183563e744edcc4ecf63\
         d5aef6ffc3168867952f788c965d80aad4eadd341482dae063dd50c25c08851b\
         651331d977276e54be21a7da765134d0",
        ),
        (19456, 2, 1, "4fde6aed2db4e6d7fd588e078583990c842630c01b9ed69c1974c892ed205d3f"),
    ];

    #[test]
    fn invalid_costs_and_lengths_are_refused() {
        let attempt = |cost: Cost, blocks: usize, salt: &[u8], length: usize| {
            let input = Input { password: b"", salt, ..Input::default() };
            hash(&input, cost, &mut vec![Block::ZERO; blocks], &mut vec![0; length])
        };
        let good = Cost { memory: 8, passes: 1, lanes: 1 };
        let salt = [0; SHORTEST_SALT];
        assert_eq!(attempt(good, 8, &salt, SHORTEST_HASH), Ok(()));
        for (cost, blocks) in [
            (Cost { memory: 7, ..good }, 7),
            (Cost { memory: 15, lanes: 2, ..good }, 15),
            (Cost { passes: 0, ..good }, 8),
            (Cost { lanes: 0, ..good }, 8),
            (Cost { lanes: u32::MAX, ..good }, 8),
            (good, 9),
        ] {
            assert_eq!(attempt(cost, blocks, &salt, 32), Err(InvalidInput), "{cost:?}");
        }
        assert_eq!(attempt(good, 8, &salt[1..], 32), Err(InvalidInput));
        assert_eq!(attempt(good, 8, &salt, SHORTEST_HASH - 1), Err(InvalidInput));
    }

    #[test]
    fn only_equal_hashes_are_the_same() {
        assert!(is_same_hash(&[1, 2, 3], &[1, 2, 3]));
        for other in [&[1, 2, 4][..], &[0, 2, 3], &[1, 2], &[1, 2, 3, 0], &[]] {
            assert!(!is_same_hash(&[1, 2, 3], other));
        }
    }
}
