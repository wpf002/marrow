//! Blocks in memory. Changed ones stay until they are committed, clean ones make room for others.

use alloc::vec::Vec;

use crate::error::OutOfMemory;
use crate::{BLOCK_SIZE, memory};

const NONE: u32 = u32::MAX;

/// Where the pointer to a block is: in the superblock, or in another changed block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Place {
    Superblock,
    Block { slot: usize, offset: usize },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Empty,
    Clean,
    /// Blocks of a lower rank are sealed first, because the checksum of each is part of the block
    /// with the pointer to it.
    Changed {
        pointer: Place,
        rank: u8,
    },
}

#[derive(Clone)]
struct Slot {
    block: u64,
    /// Of what the block had when it was read or committed.
    checksum: u32,
    state: State,
    was_used: bool,
    /// The next slot whose block has the same bucket.
    next: u32,
}

pub(crate) struct Cache {
    contents: Vec<u8>,
    slots: Vec<Slot>,
    /// For each hash of a block number the first slot.
    buckets: Vec<u32>,
    /// Where the search for room goes on.
    hand: usize,
    changed: usize,
}

impl Cache {
    pub(crate) fn new(blocks: usize) -> Result<Self, OutOfMemory> {
        let bytes = blocks.checked_mul(BLOCK_SIZE).ok_or(OutOfMemory)?;
        if u32::try_from(blocks).is_err() {
            return Err(OutOfMemory);
        }
        let empty =
            Slot { block: 0, checksum: 0, state: State::Empty, was_used: false, next: NONE };
        Ok(Self {
            contents: memory::filled(bytes, 0)?,
            slots: memory::filled(blocks, empty)?,
            buckets: memory::filled(blocks.next_power_of_two(), NONE)?,
            hand: 0,
            changed: 0,
        })
    }

    pub(crate) fn len(&self) -> usize {
        self.slots.len()
    }

    pub(crate) fn changed_count(&self) -> usize {
        self.changed
    }

    fn bucket(&self, block: u64) -> usize {
        const MULTIPLIER: u64 = 0x9e37_79b9_7f4a_7c15;
        (block.wrapping_mul(MULTIPLIER) >> 32) as usize & (self.buckets.len() - 1)
    }

    pub(crate) fn find(&mut self, block: u64) -> Option<usize> {
        let mut next = self.buckets[self.bucket(block)];
        while next != NONE {
            let slot = &mut self.slots[next as usize];
            if slot.block == block {
                slot.was_used = true;
                return Some(next as usize);
            }
            next = slot.next;
        }
        None
    }

    pub(crate) fn is_changed(&self, slot: usize) -> bool {
        matches!(self.slots[slot].state, State::Changed { .. })
    }

    pub(crate) fn block(&self, slot: usize) -> u64 {
        self.slots[slot].block
    }

    pub(crate) fn checksum(&self, slot: usize) -> u32 {
        self.slots[slot].checksum
    }

    pub(crate) fn bytes(&self, slot: usize) -> &[u8] {
        &self.contents[slot * BLOCK_SIZE..][..BLOCK_SIZE]
    }

    pub(crate) fn bytes_mut(&mut self, slot: usize) -> &mut [u8] {
        &mut self.contents[slot * BLOCK_SIZE..][..BLOCK_SIZE]
    }

    /// Adds a clean block that isn't in the cache yet. `None` if all others are changed.
    pub(crate) fn insert(&mut self, block: u64, checksum: u32, bytes: &[u8]) -> Option<usize> {
        let slot = self.make_room()?;
        self.bytes_mut(slot).copy_from_slice(bytes);
        self.fill(slot, block, checksum, State::Clean);
        Some(slot)
    }

    /// Adds a changed block of zeros that isn't in the cache yet.
    pub(crate) fn insert_new(&mut self, block: u64, pointer: Place, rank: u8) -> Option<usize> {
        let slot = self.make_room()?;
        self.bytes_mut(slot).fill(0);
        self.fill(slot, block, 0, State::Changed { pointer, rank });
        self.changed += 1;
        Some(slot)
    }

    /// Turns a clean block into a changed one that will be written to `block`.
    pub(crate) fn move_to(&mut self, slot: usize, block: u64, pointer: Place, rank: u8) {
        self.unlink(slot);
        self.fill(slot, block, 0, State::Changed { pointer, rank });
        self.changed += 1;
    }

    /// Notes that the pointer to a changed block has moved.
    pub(crate) fn set_pointer_place(&mut self, slot: usize, place: Place) {
        if let State::Changed { pointer, .. } = &mut self.slots[slot].state {
            *pointer = place;
        }
    }

    pub(crate) fn remove(&mut self, block: u64) {
        if let Some(slot) = self.find(block) {
            self.unlink(slot);
            self.changed -= usize::from(self.is_changed(slot));
            self.slots[slot].state = State::Empty;
        }
    }

    /// Computes the checksum of every changed block of `rank`. `store` gets the block, the place of
    /// the pointer to it and the checksum.
    pub(crate) fn seal(&mut self, rank: u8, mut store: impl FnMut(&mut Self, u64, Place, u32)) {
        for slot in 0..self.slots.len() {
            if let State::Changed { pointer, rank: its_rank } = self.slots[slot].state
                && its_rank == rank
            {
                let checksum = crc32::checksum(self.bytes(slot));
                self.slots[slot].checksum = checksum;
                store(self, self.slots[slot].block, pointer, checksum);
            }
        }
    }

    /// Replaces `slots` by the changed ones in the order of their blocks. It never allocates if
    /// there is room for all slots.
    pub(crate) fn list_changed(&self, slots: &mut Vec<u32>) {
        slots.clear();
        slots.extend((0..self.slots.len()).filter(|&slot| self.is_changed(slot)).map(|slot| {
            // `new` allows no more slots than that.
            slot as u32
        }));
        slots.sort_unstable_by_key(|&slot| self.slots[slot as usize].block);
    }

    /// Makes all blocks clean, after they were written.
    pub(crate) fn commit(&mut self) {
        for slot in &mut self.slots {
            if let State::Changed { .. } = slot.state {
                slot.state = State::Clean;
            }
        }
        self.changed = 0;
    }

    /// Finds an empty slot, or empties the first with a clean block that wasn't used since the
    /// search came by the last time.
    fn make_room(&mut self) -> Option<usize> {
        for _ in 0..2 * self.slots.len() {
            let slot = self.hand;
            self.hand = (self.hand + 1) % self.slots.len();
            match self.slots[slot].state {
                State::Empty => return Some(slot),
                State::Clean if self.slots[slot].was_used => self.slots[slot].was_used = false,
                State::Clean => {
                    self.unlink(slot);
                    self.slots[slot].state = State::Empty;
                    return Some(slot);
                }
                State::Changed { .. } => {}
            }
        }
        None
    }

    fn fill(&mut self, slot: usize, block: u64, checksum: u32, state: State) {
        let bucket = self.bucket(block);
        let next = self.buckets[bucket];
        self.slots[slot] = Slot { block, checksum, state, was_used: false, next };
        self.buckets[bucket] = slot as u32;
    }

    fn unlink(&mut self, slot: usize) {
        let bucket = self.bucket(self.slots[slot].block);
        let after = self.slots[slot].next;
        let mut next = self.buckets[bucket];
        if next as usize == slot {
            self.buckets[bucket] = after;
            return;
        }
        while next != NONE {
            let candidate = &mut self.slots[next as usize];
            if candidate.next as usize == slot {
                candidate.next = after;
                return;
            }
            next = candidate.next;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ZEROS: [u8; BLOCK_SIZE] = [0; BLOCK_SIZE];

    #[test]
    fn changed_blocks_are_never_evicted() {
        let mut cache = Cache::new(8).unwrap();
        for block in 100..106 {
            assert!(cache.insert_new(block, Place::Superblock, 0).is_some());
        }
        for block in 200..300 {
            assert!(cache.insert(block, 0, &ZEROS).is_some());
            assert!(cache.find(block).is_some());
        }
        assert!((100..106).all(|block| cache.find(block).is_some()));
        assert_eq!((200..300).filter(|&block| cache.find(block).is_some()).count(), 2);
        for block in [298, 299] {
            let slot = cache.find(block).unwrap();
            cache.move_to(slot, block + 1000, Place::Superblock, 0);
            assert_eq!(cache.find(block), None);
        }
        assert_eq!(cache.insert(1, 0, &ZEROS), None);
        cache.commit();
        assert!(cache.insert(1, 0, &ZEROS).is_some());
    }

    #[test]
    fn a_block_in_use_outlives_those_read_once() {
        let mut cache = Cache::new(8).unwrap();
        cache.insert(1, 0, &ZEROS).unwrap();
        for block in 10..100 {
            assert!(cache.find(1).is_some(), "evicted before block {block}");
            cache.insert(block, 0, &ZEROS).unwrap();
        }
    }

    #[test]
    fn removed_blocks_leave_the_index_intact() {
        let mut cache = Cache::new(8).unwrap();
        for block in 0..8 {
            cache.insert_new(block, Place::Superblock, 0).unwrap();
        }
        for block in [3, 0, 7] {
            cache.remove(block);
            assert_eq!(cache.find(block), None);
        }
        assert!([1, 2, 4, 5, 6].into_iter().all(|block| cache.find(block).is_some()));
        assert_eq!(cache.changed_count(), 5);
        let mut slots = Vec::new();
        cache.list_changed(&mut slots);
        let blocks: Vec<u64> = slots.iter().map(|&slot| cache.block(slot as usize)).collect();
        assert_eq!(blocks, [1, 2, 4, 5, 6]);
    }
}
