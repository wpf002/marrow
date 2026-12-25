//! Which blocks are used by the last commit, and which are used now.

use alloc::vec::Vec;

use crate::error::{Damage, OutOfMemory};
use crate::memory;

#[derive(Default)]
pub(crate) struct Bitmap {
    words: Vec<u64>,
    length: u64,
}

const fn word_of(bit: u64) -> usize {
    (bit / u64::BITS as u64) as usize
}

const fn mask_of(bit: u64) -> u64 {
    1 << (bit % u64::BITS as u64)
}

impl Bitmap {
    pub(crate) fn new(length: u64) -> Result<Self, OutOfMemory> {
        let words = usize::try_from(length.div_ceil(u64::BITS.into())).map_err(|_| OutOfMemory)?;
        Ok(Self { words: memory::filled(words, 0)?, length })
    }

    pub(crate) fn clear_all(&mut self) {
        self.words.fill(0);
    }

    pub(crate) fn contains(&self, bit: u64) -> bool {
        bit < self.length && self.words[word_of(bit)] & mask_of(bit) != 0
    }

    /// Returns whether the bit was clear before. A bit past the end can't be set.
    pub(crate) fn insert(&mut self, bit: u64) -> bool {
        if bit >= self.length || self.contains(bit) {
            return false;
        }
        self.words[word_of(bit)] |= mask_of(bit);
        true
    }

    fn remove(&mut self, bit: u64) {
        self.words[word_of(bit)] &= !mask_of(bit);
    }

    fn count(&self) -> u64 {
        self.words.iter().map(|word| u64::from(word.count_ones())).sum()
    }
}

#[derive(Default)]
pub(crate) struct Space {
    committed: Bitmap,
    current: Bitmap,
    /// Blocks that aren't used now.
    free: u64,
    /// Blocks that neither the last commit nor the present state uses.
    available: u64,
    /// Where the next search starts, so what is allocated one after another lies side by side.
    cursor: u64,
    /// The words in which the bitmaps can differ.
    first_changed: usize,
    end_changed: usize,
}

impl Space {
    pub(crate) fn new(used: Bitmap) -> Result<Self, OutOfMemory> {
        let mut committed = Bitmap::new(used.length)?;
        committed.words.copy_from_slice(&used.words);
        let free = used.length - used.count();
        Ok(Self {
            committed,
            free,
            available: free,
            cursor: 0,
            first_changed: used.words.len(),
            end_changed: 0,
            current: used,
        })
    }

    pub(crate) fn free(&self) -> u64 {
        self.free
    }

    pub(crate) fn available(&self) -> u64 {
        self.available
    }

    pub(crate) fn is_used(&self, block: u64) -> bool {
        self.current.contains(block)
    }

    /// Takes a block that the last commit doesn't use.
    pub(crate) fn allocate(&mut self) -> Option<u64> {
        let words = self.current.words.len();
        let start = word_of(self.cursor);
        // The first word comes up twice, because the search starts in its middle.
        for step in 0..=words {
            let word = (start + step) % words.max(1);
            let used = self.committed.words.get(word)? | self.current.words.get(word)?;
            let skipped = if step == 0 { mask_of(self.cursor) - 1 } else { 0 };
            let bit = u64::from((used | skipped).trailing_ones());
            let block = word as u64 * u64::from(u64::BITS) + bit;
            if bit < u64::from(u64::BITS) && block < self.current.length {
                self.current.insert(block);
                self.note_change(block);
                self.free -= 1;
                self.available -= 1;
                self.cursor = (block + 1) % self.current.length;
                return Some(block);
            }
        }
        None
    }

    /// Gives back a block. If the last commit uses it, it can be allocated after the next one.
    pub(crate) fn release(&mut self, block: u64) -> Result<(), Damage> {
        if !self.current.contains(block) {
            return Err(Damage("a block was released twice"));
        }
        self.current.remove(block);
        self.note_change(block);
        self.free += 1;
        if !self.committed.contains(block) {
            self.available += 1;
        }
        Ok(())
    }

    /// Makes the present state that of the last commit.
    pub(crate) fn commit(&mut self) {
        if self.first_changed < self.end_changed {
            let changed = self.first_changed..self.end_changed;
            self.committed.words[changed.clone()].copy_from_slice(&self.current.words[changed]);
        }
        self.first_changed = self.current.words.len();
        self.end_changed = 0;
        self.available = self.free;
    }

    fn note_change(&mut self, block: u64) {
        let word = word_of(block);
        self.first_changed = self.first_changed.min(word);
        self.end_changed = self.end_changed.max(word + 1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn space(length: u64, used: &[u64]) -> Space {
        let mut bitmap = Bitmap::new(length).unwrap();
        assert!(used.iter().all(|&block| bitmap.insert(block)));
        Space::new(bitmap).unwrap()
    }

    #[test]
    fn blocks_are_given_out_in_order_up_to_the_last() {
        let mut space = space(70, &[0, 2, 64]);
        let blocks: Vec<u64> = core::iter::from_fn(|| space.allocate()).collect();
        let expected: Vec<u64> = (0..70).filter(|block| ![0, 2, 64].contains(block)).collect();
        assert_eq!(blocks, expected);
        assert_eq!((space.free(), space.available()), (0, 0));
    }

    #[test]
    fn a_block_of_the_last_commit_comes_back_only_after_the_next_one() {
        let mut space = space(3, &[0, 1, 2]);
        space.release(1).unwrap();
        assert_eq!((space.free(), space.available(), space.allocate()), (1, 0, None));
        space.commit();
        assert_eq!((space.available(), space.allocate()), (1, Some(1)));
        space.release(1).unwrap();
        assert_eq!((space.available(), space.allocate()), (1, Some(1)));
        space.release(1).unwrap();
        assert_eq!(space.release(1), Err(Damage("a block was released twice")));
        assert_eq!(space.release(3), Err(Damage("a block was released twice")));
    }

    #[test]
    fn the_search_goes_around_and_finds_blocks_before_the_cursor() {
        let mut space = space(200, &[]);
        for _ in 0..150 {
            space.allocate();
        }
        space.commit();
        for block in [140, 149, 3] {
            space.release(block).unwrap();
        }
        space.commit();
        assert_eq!(space.allocate(), Some(150));
        let blocks: Vec<u64> = core::iter::from_fn(|| space.allocate()).collect();
        assert_eq!(blocks[..49], (151..200).collect::<Vec<u64>>());
        assert_eq!(blocks[49..], [3, 140, 149]);
    }
}
