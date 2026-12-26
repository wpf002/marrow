//! Fills the memory, which is where the time goes.

use crate::{Block, SLICES, VARIANT, WORDS};

/// The memory with one lane after the other, whose first two blocks are there.
pub struct Filling<'a> {
    pub memory: &'a mut [Block],
    pub lanes: usize,
    /// Blocks in a lane.
    pub columns: usize,
    pub passes: usize,
}

/// A part of a lane that is filled at once.
#[derive(Clone, Copy)]
struct Segment {
    pass: usize,
    slice: usize,
    lane: usize,
}

impl Filling<'_> {
    pub fn fill(&mut self) {
        for pass in 0..self.passes {
            for slice in 0..SLICES {
                for lane in 0..self.lanes {
                    self.fill_segment(Segment { pass, slice, lane });
                }
            }
        }
    }

    fn fill_segment(&mut self, segment: Segment) {
        let length = self.columns / SLICES;
        // The first half of the first pass doesn't let the password choose the blocks to read.
        let is_independent = segment.pass == 0 && segment.slice < SLICES / 2;
        let mut addresses = Addresses::new(self, segment);
        let is_start = segment.pass == 0 && segment.slice == 0;
        for index in if is_start { 2 } else { 0 }..length {
            let column = segment.slice * length + index;
            let previous = (column + self.columns - 1) % self.columns;
            let start = segment.lane * self.columns;
            let choice = if is_independent {
                addresses.get(index)
            } else {
                self.memory[start + previous].0[0]
            };
            let reference = self.reference(segment, index, choice);
            let mut block = compress(&self.memory[start + previous], &self.memory[reference]);
            if segment.pass > 0 {
                block.mix_in(&self.memory[start + column]);
            }
            self.memory[start + column] = block;
        }
    }

    /// Where the block lies that `choice` stands for.
    fn reference(&self, segment: Segment, index: usize, choice: u64) -> usize {
        let length = self.columns / SLICES;
        let lane = if segment.pass == 0 && segment.slice == 0 {
            segment.lane
        } else {
            (choice >> 32) as usize % self.lanes
        };
        let finished = if segment.pass == 0 { segment.slice } else { SLICES - 1 } * length;
        let candidates = if lane == segment.lane {
            finished + index - 1
        } else if index == 0 {
            finished - 1
        } else {
            finished
        } as u64;
        let square = (choice & u64::from(u32::MAX)).pow(2) >> 32;
        let distance = (candidates * square) >> 32;
        let position = (candidates - 1 - distance) as usize;
        let first = if segment.pass == 0 { 0 } else { (segment.slice + 1) * length };
        lane * self.columns + (first + position) % self.columns
    }
}

/// The numbers that choose blocks without the password.
struct Addresses {
    input: Block,
    numbers: Block,
}

impl Addresses {
    const COUNTER: usize = 6;

    fn new(filling: &Filling, segment: Segment) -> Self {
        let mut input = Block::ZERO;
        let words = [
            segment.pass,
            segment.lane,
            segment.slice,
            filling.memory.len(),
            filling.passes,
            VARIANT as usize,
        ];
        for (target, word) in input.0.iter_mut().zip(words) {
            *target = word as u64;
        }
        Self { input, numbers: Block::ZERO }
    }

    /// The number for a block of the segment. They are asked for in order.
    fn get(&mut self, index: usize) -> u64 {
        let counter = (index / WORDS + 1) as u64;
        if self.input.0[Self::COUNTER] != counter {
            self.input.0[Self::COUNTER] = counter;
            self.numbers = compress(&Block::ZERO, &compress(&Block::ZERO, &self.input));
        }
        self.numbers.0[index % WORDS]
    }
}

/// `G` in the RFC.
fn compress(first: &Block, second: &Block) -> Block {
    let mut start = *first;
    start.mix_in(second);
    let mut block = start;
    for row in 0..8 {
        permute(&mut block.0, core::array::from_fn(|index| 16 * row + index));
    }
    for column in 0..8 {
        permute(
            &mut block.0,
            core::array::from_fn(|index| 2 * column + 16 * (index / 2) + index % 2),
        );
    }
    block.mix_in(&start);
    block
}

/// `P` in the RFC, on the words at these places.
#[inline(always)]
fn permute(words: &mut [u64; WORDS], places: [usize; 16]) {
    let mut work = places.map(|place| words[place]);
    for column in 0..4 {
        mix(&mut work, [column, column + 4, column + 8, column + 12]);
    }
    for diagonal in 0..4 {
        mix(
            &mut work,
            [diagonal, 4 + (diagonal + 1) % 4, 8 + (diagonal + 2) % 4, 12 + (diagonal + 3) % 4],
        );
    }
    for (place, word) in places.into_iter().zip(work) {
        words[place] = word;
    }
}

#[inline(always)]
fn mix(work: &mut [u64; 16], [a, b, c, d]: [usize; 4]) {
    for (first_turn, second_turn) in [(32, 24), (16, 63)] {
        work[a] = add(work[a], work[b]);
        work[d] = (work[d] ^ work[a]).rotate_right(first_turn);
        work[c] = add(work[c], work[d]);
        work[b] = (work[b] ^ work[c]).rotate_right(second_turn);
    }
}

/// An addition that also needs a multiplier, so that special hardware saves less.
#[inline(always)]
fn add(first: u64, second: u64) -> u64 {
    let low = u64::from(u32::MAX);
    let product = (first & low).wrapping_mul(second & low);
    first.wrapping_add(second).wrapping_add(product.wrapping_mul(2))
}
