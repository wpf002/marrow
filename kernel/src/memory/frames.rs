//! Hands out physical 4 KiB frames, tracked by one bit each.

use super::memory_map::MemoryMap;
use bootinfo::layout::PAGE_SIZE;
use core::ops::Range;

const WORD_BITS: u64 = u64::BITS as u64;

/// Where the bitmap for `map` can go: the lowest allocatable range that is big enough. `None` if
/// there is no such range.
pub fn place_bitmap(map: MemoryMap) -> Option<Range<u64>> {
    let frame_limit = map.allocatable().last()?.end / PAGE_SIZE;
    let byte_length =
        (frame_limit.div_ceil(WORD_BITS) * size_of::<u64>() as u64).next_multiple_of(PAGE_SIZE);
    map.allocatable()
        .find(|range| range.end - range.start >= byte_length)
        .map(|range| range.start..range.start + byte_length)
}

/// Frames are named by their physical address.
pub struct FrameAllocator<'a> {
    map: MemoryMap<'a>,
    /// One bit per frame from address 0. A set bit means that the frame can't be handed out,
    /// either because it is in use or because it isn't allocatable at all.
    bitmap: &'a mut [u64],
    /// Allocatable memory that holds the bitmap itself.
    bitmap_location: Range<u64>,
    usable_count: u64,
    free_count: u64,
    /// No word of the bitmap below this one has a clear bit.
    first_candidate: usize,
}

impl<'a> FrameAllocator<'a> {
    /// `bitmap` must lie at `bitmap_location`, as returned by [`place_bitmap`]. Its contents don't
    /// matter.
    pub fn new(map: MemoryMap<'a>, bitmap: &'a mut [u64], bitmap_location: Range<u64>) -> Self {
        bitmap.fill(u64::MAX);
        let mut allocator = Self {
            map,
            bitmap,
            bitmap_location,
            usable_count: 0,
            free_count: 0,
            first_candidate: 0,
        };
        for range in map.allocatable() {
            for address in range.step_by(PAGE_SIZE as usize) {
                if !allocator.bitmap_location.contains(&address) {
                    allocator.set_used(address / PAGE_SIZE, false);
                    allocator.usable_count += 1;
                }
            }
        }
        allocator.free_count = allocator.usable_count;
        allocator
    }

    /// Frames that are free or handed out.
    pub fn usable_count(&self) -> u64 {
        self.usable_count
    }

    pub fn free_count(&self) -> u64 {
        self.free_count
    }

    /// Returns the lowest free frame. Its contents are whatever the last user left there.
    pub fn allocate(&mut self) -> Option<u64> {
        let candidates = &self.bitmap[self.first_candidate..];
        let Some(offset) = candidates.iter().position(|word| *word != u64::MAX) else {
            self.first_candidate = self.bitmap.len();
            return None;
        };
        self.first_candidate += offset;
        let bit = u64::from(self.bitmap[self.first_candidate].trailing_ones());
        let frame = self.first_candidate as u64 * WORD_BITS + bit;
        self.set_used(frame, true);
        self.free_count -= 1;
        Some(frame * PAGE_SIZE)
    }

    /// Returns the start of the lowest run of `frame_count` free frames that is aligned to
    /// `alignment` bytes, a power of two. Each frame is freed on its own.
    pub fn allocate_contiguous(&mut self, frame_count: u64, alignment: u64) -> Option<u64> {
        assert!(alignment.is_power_of_two(), "alignment {alignment:#x} is not a power of two");
        if frame_count == 0 || frame_count > self.free_count {
            return None;
        }
        let step = alignment.div_ceil(PAGE_SIZE);
        let mut start = (self.first_candidate as u64 * WORD_BITS).checked_next_multiple_of(step)?;
        loop {
            let end = start.checked_add(frame_count).filter(|end| *end <= self.frame_limit())?;
            match (start..end).rev().find(|frame| self.is_used(*frame)) {
                Some(obstacle) => start = (obstacle + 1).checked_next_multiple_of(step)?,
                None => {
                    (start..end).for_each(|frame| self.set_used(frame, true));
                    self.free_count -= frame_count;
                    return Some(start * PAGE_SIZE);
                }
            }
        }
    }

    /// Panics if `address` isn't a frame that this allocator handed out and that is still in use.
    pub fn free(&mut self, address: u64) {
        let is_owned = address.is_multiple_of(PAGE_SIZE)
            && self.map.is_allocatable(address)
            && !self.bitmap_location.contains(&address);
        assert!(is_owned, "freed {address:#x}, which the frame allocator doesn't own");
        let frame = address / PAGE_SIZE;
        assert!(self.is_used(frame), "freed frame {address:#x} twice");
        self.set_used(frame, false);
        self.free_count += 1;
        self.first_candidate = self.first_candidate.min((frame / WORD_BITS) as usize);
    }

    fn frame_limit(&self) -> u64 {
        self.bitmap.len() as u64 * WORD_BITS
    }

    fn is_used(&self, frame: u64) -> bool {
        self.bitmap[(frame / WORD_BITS) as usize] & (1 << (frame % WORD_BITS)) != 0
    }

    fn set_used(&mut self, frame: u64, used: bool) {
        let word = &mut self.bitmap[(frame / WORD_BITS) as usize];
        let bit = 1 << (frame % WORD_BITS);
        if used { *word |= bit } else { *word &= !bit }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::random::Random;
    use bootinfo::{MemoryRegion, RegionKind};

    const MIB: u64 = 1 << 20;

    /// 16 frames at 1 MiB, a hole, 8 frames at 2 MiB and 600 at 4 MiB. The bitmap takes the first
    /// frame.
    const REGIONS: [MemoryRegion; 5] = [
        MemoryRegion::new(0, 0x9f, RegionKind::Usable),
        MemoryRegion::new(MIB, 16, RegionKind::Usable),
        MemoryRegion::new(MIB + 16 * PAGE_SIZE, 4, RegionKind::Loader),
        MemoryRegion::new(2 * MIB, 8, RegionKind::Usable),
        MemoryRegion::new(4 * MIB, 600, RegionKind::Usable),
    ];
    const FRAME_COUNT: u64 = 15 + 8 + 600;

    fn with_allocator(test: impl FnOnce(FrameAllocator)) {
        let map = MemoryMap::new(&REGIONS, 64 * MIB).unwrap();
        let location = place_bitmap(map).unwrap();
        assert_eq!(location, MIB..MIB + PAGE_SIZE);
        let mut bitmap = vec![0; (PAGE_SIZE / 8) as usize];
        test(FrameAllocator::new(map, &mut bitmap, location));
    }

    #[test]
    fn the_bitmap_goes_where_it_fits() {
        // 1 GiB needs 32 KiB of bitmap, which is more than the first region holds.
        let regions = [
            MemoryRegion::new(0, 0x9f, RegionKind::Usable),
            MemoryRegion::new(MIB, 7, RegionKind::Usable),
            MemoryRegion::new(2 * MIB, 510 * 256, RegionKind::Usable),
            MemoryRegion::new(1023 * MIB, 256, RegionKind::Usable),
        ];
        let map = |count| MemoryMap::new(&regions[..count], 1 << 30).unwrap();
        assert_eq!(place_bitmap(map(4)), Some(2 * MIB..2 * MIB + 0x8000));
        assert_eq!(place_bitmap(map(2)), Some(MIB..MIB + PAGE_SIZE));
        assert_eq!(place_bitmap(map(1)), None);
    }

    #[test]
    fn hands_out_every_usable_frame_once_and_nothing_else() {
        with_allocator(|mut allocator| {
            assert_eq!(allocator.usable_count(), FRAME_COUNT);
            let frames: Vec<u64> = std::iter::from_fn(|| allocator.allocate()).collect();
            let expected: Vec<u64> = [
                MIB + PAGE_SIZE..MIB + 16 * PAGE_SIZE,
                2 * MIB..2 * MIB + 8 * PAGE_SIZE,
                4 * MIB..4 * MIB + 600 * PAGE_SIZE,
            ]
            .into_iter()
            .flat_map(|range| range.step_by(PAGE_SIZE as usize))
            .collect();
            assert_eq!(frames, expected);
            assert_eq!(allocator.free_count(), 0);
            assert_eq!(allocator.allocate(), None);

            allocator.free(2 * MIB);
            assert_eq!(allocator.allocate(), Some(2 * MIB));
            assert_eq!(allocator.allocate(), None);
            assert_eq!(allocator.usable_count(), FRAME_COUNT);
        });
    }

    #[test]
    fn contiguous_runs_are_aligned_and_stay_inside_a_region() {
        with_allocator(|mut allocator| {
            assert_eq!(allocator.allocate_contiguous(8, PAGE_SIZE), Some(MIB + PAGE_SIZE));
            assert_eq!(allocator.allocate_contiguous(8, 1), Some(2 * MIB));
            assert_eq!(allocator.allocate_contiguous(512, 2 * MIB), Some(4 * MIB));
            assert_eq!(allocator.allocate_contiguous(9, PAGE_SIZE), Some(6 * MIB));
            assert_eq!(allocator.allocate_contiguous(4, 0x8000), Some(6 * MIB + 0x10000));
            assert_eq!(allocator.free_count(), FRAME_COUNT - 8 - 8 - 512 - 9 - 4);
            assert_eq!(allocator.allocate_contiguous(1, 2 * MIB), None);
            assert_eq!(allocator.allocate_contiguous(0, PAGE_SIZE), None);
            assert_eq!(allocator.allocate_contiguous(80, PAGE_SIZE), None);
            assert_eq!(allocator.allocate_contiguous(u64::MAX, PAGE_SIZE), None);
            assert_eq!(allocator.allocate_contiguous(1, 1 << 63), None);
        });
    }

    #[test]
    fn a_run_needs_neighbouring_free_frames() {
        with_allocator(|mut allocator| {
            let frames: Vec<u64> = std::iter::from_fn(|| allocator.allocate()).collect();
            for frame in frames.iter().filter(|frame| frame.is_multiple_of(2 * PAGE_SIZE)) {
                allocator.free(*frame);
            }
            assert!(allocator.free_count() > 300);
            assert_eq!(allocator.allocate_contiguous(2, PAGE_SIZE), None);
            allocator.free(4 * MIB + 101 * PAGE_SIZE);
            let run = allocator.allocate_contiguous(3, PAGE_SIZE);
            assert_eq!(run, Some(4 * MIB + 100 * PAGE_SIZE));
        });
    }

    #[test]
    fn random_use_never_hands_out_a_frame_in_use() {
        with_allocator(|mut allocator| {
            let mut random = Random::new(7);
            let mut in_use: Vec<u64> = Vec::new();
            for _ in 0..20_000 {
                let count = 1 + random.below(6);
                if random.below(2) == 0 {
                    if let Some(start) = allocator.allocate_contiguous(count, PAGE_SIZE) {
                        let run = (0..count).map(|index| start + index * PAGE_SIZE);
                        run.for_each(|frame| {
                            assert!(!in_use.contains(&frame));
                            in_use.push(frame);
                        });
                    }
                } else {
                    for _ in 0..count.min(in_use.len() as u64) {
                        let index = random.below(in_use.len() as u64) as usize;
                        allocator.free(in_use.swap_remove(index));
                    }
                }
                assert_eq!(allocator.free_count(), FRAME_COUNT - in_use.len() as u64);
            }
            in_use.into_iter().for_each(|frame| allocator.free(frame));
            let run = allocator.allocate_contiguous(600, PAGE_SIZE);
            assert_eq!(run, Some(4 * MIB));
        });
    }

    #[test]
    #[should_panic(expected = "freed frame 0x101000 twice")]
    fn a_double_free_panics() {
        with_allocator(|mut allocator| {
            let frame = allocator.allocate().unwrap();
            allocator.free(frame);
            allocator.free(frame);
        });
    }

    #[test]
    fn freeing_foreign_memory_panics() {
        // Low memory, the bitmap, a loader region, a hole, a misaligned address, past the end.
        for address in [0x1000, MIB, MIB + 0x1_0000, 3 * MIB, 2 * MIB + 8, 1 << 45] {
            let free = || with_allocator(|mut allocator| allocator.free(address));
            let panic = std::panic::catch_unwind(free).unwrap_err();
            let message = panic.downcast_ref::<String>().unwrap();
            assert_eq!(
                *message,
                format!("freed {address:#x}, which the frame allocator doesn't own")
            );
        }
    }
}
