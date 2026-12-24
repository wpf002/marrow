//! Exercises frames, heap and stacks on the running kernel.

use super::random::Random;
use super::stack::KernelStack;
use super::{
    MemoryError, allocate_contiguous, allocate_frame, direct_map_address, free_frame,
    free_frame_count, global_heap, translate,
};
use crate::info;
use alloc::alloc::{alloc, dealloc};
use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::vec::Vec;
use bootinfo::layout::PAGE_SIZE;
use core::alloc::Layout;
use core::fmt;
use core::hint::black_box;
use core::ptr::with_exposed_provenance_mut;

const SEED: u64 = 0x6d61_7272_6f77;
const WORDS_PER_FRAME: usize = PAGE_SIZE as usize / size_of::<u64>();

#[derive(Clone, Copy, Debug)]
pub enum StressFailure {
    Memory(MemoryError),
    OutOfFrames,
    FrameContents(u64),
    ContiguousRun(u64),
    /// Free frames before and after a step that should give everything back.
    FrameCount {
        before: u64,
        after: u64,
    },
    HeapRefused(Layout),
    HeapAlignment(u64),
    HeapContents(u64),
    HeapDidNotGrow,
    /// Bytes mapped by the first and the second run of the same load.
    HeapDidNotReuse {
        first: u64,
        second: u64,
    },
    HugeAllocationSucceeded,
    Collections,
    StackContents(u64),
    StackMapping(u64),
    StackSlotNotReused(u64),
    /// A write to a reused address didn't reach the new frame.
    StaleTranslation(u64),
    /// The check for stale translations needs a new frame behind the same address.
    FrameNotReplaced(u64),
}

impl fmt::Display for StressFailure {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Memory(error) => write!(formatter, "{error}"),
            Self::OutOfFrames => write!(formatter, "ran out of frames too early"),
            Self::FrameContents(address) => {
                write!(formatter, "frame {address:#x} lost its contents")
            }
            Self::ContiguousRun(address) => {
                write!(formatter, "contiguous run at {address:#x} is misaligned")
            }
            Self::FrameCount { before, after } => {
                write!(formatter, "{before} frames were free before and {after} after")
            }
            Self::HeapRefused(layout) => write!(formatter, "the heap refused {layout:?}"),
            Self::HeapAlignment(address) => {
                write!(formatter, "heap block {address:#x} is misaligned")
            }
            Self::HeapContents(address) => {
                write!(formatter, "heap block {address:#x} lost its contents")
            }
            Self::HeapDidNotGrow => write!(formatter, "the heap never grew"),
            Self::HeapDidNotReuse { first, second } => {
                write!(formatter, "the heap mapped {first} bytes for a load and {second} after it")
            }
            Self::HugeAllocationSucceeded => {
                write!(formatter, "the heap returned more memory than there is")
            }
            Self::Collections => write!(formatter, "a collection returned wrong values"),
            Self::StackContents(address) => {
                write!(formatter, "stack word {address:#x} lost its contents")
            }
            Self::StackMapping(address) => {
                write!(formatter, "stack address {address:#x} has the wrong mapping")
            }
            Self::StackSlotNotReused(address) => {
                write!(formatter, "the freed stack slot at {address:#x} was not reused")
            }
            Self::StaleTranslation(address) => {
                write!(formatter, "a write to {address:#x} went to the frame it had before")
            }
            Self::FrameNotReplaced(address) => {
                write!(formatter, "{address:#x} got the same frame again")
            }
        }
    }
}

impl From<MemoryError> for StressFailure {
    fn from(error: MemoryError) -> Self {
        Self::Memory(error)
    }
}

/// Runs every part and stops at the first failure.
pub fn run() -> Result<(), StressFailure> {
    stress_frames()?;
    stress_contiguous_runs()?;
    stress_heap()?;
    stress_collections()?;
    refuse_huge_allocation()?;
    stress_stacks()
}

/// Fills three quarters of free memory, then gives it back in random order.
fn stress_frames() -> Result<(), StressFailure> {
    let target = free_frame_count() / 4 * 3;
    // Reserved up front, so that the heap takes no frames between the two counts.
    let mut frames: Vec<u64> = Vec::with_capacity(target as usize);
    let before = free_frame_count();
    for _ in 0..target {
        let frame = allocate_frame().ok_or(StressFailure::OutOfFrames)?;
        fill_frame(frame);
        frames.push(frame);
    }
    if let Some(frame) = frames.iter().find(|frame| !frame_is_intact(**frame)) {
        return Err(StressFailure::FrameContents(*frame));
    }
    let mut random = Random::new(SEED);
    while !frames.is_empty() {
        let frame = frames.swap_remove(random.below(frames.len() as u64) as usize);
        // SAFETY: the frame came from `allocate_frame`, and its only record was just removed.
        unsafe { free_frame(frame) };
    }
    expect_free_frames(before)?;
    info!("stress: {target} frames filled, verified and freed");
    Ok(())
}

fn stress_contiguous_runs() -> Result<(), StressFailure> {
    const ALIGNMENTS: [u64; 4] = [PAGE_SIZE, 1 << 16, 1 << 20, 1 << 21];
    const RUNS: usize = 64;
    let mut runs: Vec<(u64, u64)> = Vec::with_capacity(RUNS);
    let before = free_frame_count();
    let mut random = Random::new(SEED);
    for index in 0..RUNS {
        let frame_count = 1 + random.below(64);
        let alignment = ALIGNMENTS[index % ALIGNMENTS.len()];
        let start =
            allocate_contiguous(frame_count, alignment).ok_or(StressFailure::OutOfFrames)?;
        if !start.is_multiple_of(alignment) {
            return Err(StressFailure::ContiguousRun(start));
        }
        run_frames(start, frame_count).for_each(fill_frame);
        runs.push((start, frame_count));
    }
    for (start, frame_count) in runs {
        for frame in run_frames(start, frame_count) {
            if !frame_is_intact(frame) {
                return Err(StressFailure::FrameContents(frame));
            }
            // SAFETY: the frame belongs to a run from `allocate_contiguous` that isn't used again.
            unsafe { free_frame(frame) };
        }
    }
    expect_free_frames(before)?;
    info!("stress: {RUNS} contiguous runs verified and freed");
    Ok(())
}

fn run_frames(start: u64, frame_count: u64) -> impl Iterator<Item = u64> {
    (0..frame_count).map(move |index| start + index * PAGE_SIZE)
}

/// Every word of every frame gets a different value, so a frame handed out twice or reachable at
/// two addresses shows up.
fn frame_word(frame: u64, index: usize) -> u64 {
    (frame + (index * size_of::<u64>()) as u64) ^ SEED
}

fn frame_words(frame: u64) -> *mut u64 {
    with_exposed_provenance_mut(direct_map_address(frame) as usize)
}

/// `frame` must be allocated by this test, like for [`frame_is_intact`].
fn fill_frame(frame: u64) {
    for index in 0..WORDS_PER_FRAME {
        // SAFETY: the test owns the frame, and the direct map has all allocatable RAM writable.
        unsafe { frame_words(frame).add(index).write_volatile(frame_word(frame, index)) };
    }
}

fn frame_is_intact(frame: u64) -> bool {
    (0..WORDS_PER_FRAME).all(|index| {
        // SAFETY: as in `fill_frame`, which initialised the frame.
        let word = unsafe { frame_words(frame).add(index).read_volatile() };
        word == frame_word(frame, index)
    })
}

fn expect_free_frames(before: u64) -> Result<(), StressFailure> {
    let after = free_frame_count();
    if after == before { Ok(()) } else { Err(StressFailure::FrameCount { before, after }) }
}

/// A raw heap block whose bytes all hold `fill`.
struct Block {
    start: *mut u8,
    layout: Layout,
    fill: u8,
}

impl Block {
    fn new(layout: Layout, fill: u8) -> Result<Self, StressFailure> {
        // SAFETY: the callers never ask for zero bytes.
        let start = unsafe { alloc(layout) };
        if start.is_null() {
            return Err(StressFailure::HeapRefused(layout));
        }
        if !start.addr().is_multiple_of(layout.align()) {
            return Err(StressFailure::HeapAlignment(start.addr() as u64));
        }
        // SAFETY: the allocation has this many bytes.
        unsafe { start.write_bytes(fill, layout.size()) };
        Ok(Self { start, layout, fill })
    }

    /// Checks the contents, then frees the block.
    fn release(self) -> Result<(), StressFailure> {
        // SAFETY: the block is live, and `new` initialised all of its bytes.
        let bytes = unsafe { core::slice::from_raw_parts(self.start, self.layout.size()) };
        if bytes.iter().any(|byte| *byte != self.fill) {
            return Err(StressFailure::HeapContents(self.start.addr() as u64));
        }
        // SAFETY: `new` allocated the block with this layout, and `self` was its only owner.
        unsafe { dealloc(self.start, self.layout) };
        Ok(())
    }
}

/// Runs the same load twice. The second time must fit into what the first one mapped.
fn stress_heap() -> Result<(), StressFailure> {
    let at_start = global_heap::mapped_size();
    churn_heap()?;
    let first = global_heap::mapped_size();
    if first <= at_start {
        return Err(StressFailure::HeapDidNotGrow);
    }
    churn_heap()?;
    let second = global_heap::mapped_size();
    if second != first {
        return Err(StressFailure::HeapDidNotReuse { first, second });
    }
    info!("stress: heap grew from {at_start} to {first} bytes and was reused");
    Ok(())
}

/// Allocates and frees blocks of mixed sizes and alignments in random order.
fn churn_heap() -> Result<(), StressFailure> {
    const STEPS: u32 = 20_000;
    const SIZE_CLASSES: u64 = 16;
    const ALIGNMENT_CLASSES: u64 = 13;
    /// Out of 100 steps while filling and while draining.
    const ALLOCATION_SHARES: [u64; 2] = [70, 35];
    let mut random = Random::new(SEED);
    let mut blocks: Vec<Block> = Vec::new();
    for step in 0..STEPS {
        let share = ALLOCATION_SHARES[(step / (STEPS / 2)) as usize];
        if random.below(100) < share {
            let size_limit = 2 << random.below(SIZE_CLASSES);
            let size = 1 + random.below(size_limit) as usize;
            let alignment = 1 << random.below(ALIGNMENT_CLASSES);
            let layout =
                Layout::from_size_align(size, alignment).expect("sizes and alignments are small");
            blocks.push(Block::new(layout, step as u8)?);
        } else if !blocks.is_empty() {
            let index = random.below(blocks.len() as u64) as usize;
            blocks.swap_remove(index).release()?;
        }
    }
    blocks.into_iter().try_for_each(Block::release)
}

fn stress_collections() -> Result<(), StressFailure> {
    const ENTRIES: u64 = 5_000;
    const REMOVED_STRIDE: u64 = 3;
    let square = |key: u64| key * key;
    let mut map: BTreeMap<u64, Box<u64>> = BTreeMap::new();
    let mut keys: Vec<u64> = Vec::new();
    let mut random = Random::new(SEED);
    for _ in 0..ENTRIES {
        let key = random.below(1 << 30);
        if map.insert(key, Box::new(square(key))).is_none() {
            keys.push(key);
        }
    }
    let (removed, kept): (Vec<u64>, Vec<u64>) =
        keys.iter().partition(|key| key.is_multiple_of(REMOVED_STRIDE));
    let removed_right = removed.iter().all(|key| map.remove(key).as_deref() == Some(&square(*key)));
    let kept_right = kept.iter().all(|key| map.get(key).map(|value| **value) == Some(square(*key)));
    let sorted = map.keys().is_sorted();
    if removed_right && kept_right && sorted && map.len() == kept.len() {
        info!("stress: map, vectors and boxes with {} entries verified", keys.len());
        Ok(())
    } else {
        Err(StressFailure::Collections)
    }
}

/// Asks for more than all free memory and checks that nothing is lost by it.
fn refuse_huge_allocation() -> Result<(), StressFailure> {
    let before = free_frame_count();
    let byte_length = ((before + 1) * PAGE_SIZE) as usize + global_heap::mapped_size() as usize;
    for size in [byte_length, isize::MAX as usize - PAGE_SIZE as usize] {
        let layout = Layout::from_size_align(size, 16).expect("the size is below isize::MAX");
        // SAFETY: the size is not zero. `black_box` keeps the call from being optimised out.
        if !black_box(unsafe { alloc(layout) }).is_null() {
            return Err(StressFailure::HugeAllocationSucceeded);
        }
    }
    expect_free_frames(before)
}

fn stress_stacks() -> Result<(), StressFailure> {
    const PAGE_COUNTS: [u64; 5] = [1, 4, 63, 16, 2];
    // The first round may add page tables, which stay. From the second on, no frame may be lost.
    use_stacks(&PAGE_COUNTS)?;
    let before = free_frame_count();
    let first_guard_pages = use_stacks(&PAGE_COUNTS)?;
    expect_free_frames(before)?;
    let guard_pages = use_stacks(&PAGE_COUNTS)?;
    expect_free_frames(before)?;
    if let Some((guard_page, _)) =
        first_guard_pages.iter().zip(&guard_pages).find(|(first, second)| first != second)
    {
        return Err(StressFailure::StackSlotNotReused(*guard_page));
    }
    refuse_stale_translation()?;
    expect_free_frames(before)?;
    info!("stress: {} guarded stacks written, verified and freed", PAGE_COUNTS.len());
    Ok(())
}

/// Allocates a stack per entry, fills all of them, checks them and frees them. Returns the
/// addresses of the guard pages.
fn use_stacks(page_counts: &[u64]) -> Result<Vec<u64>, StressFailure> {
    let stacks: Vec<KernelStack> =
        page_counts.iter().map(|count| KernelStack::allocate(*count)).collect::<Result<_, _>>()?;
    for (stack, page_count) in stacks.iter().zip(page_counts) {
        check_stack_mapping(stack, *page_count)?;
        for word in stack_words(stack) {
            // SAFETY: the word is mapped, as was just checked, and nothing runs on this stack.
            unsafe { word.write_volatile(word.addr() as u64) };
        }
    }
    for stack in &stacks {
        // SAFETY: the loop above wrote every word.
        let is_intact = |word: &*mut u64| unsafe { word.read_volatile() } == word.addr() as u64;
        if let Some(word) = stack_words(stack).find(|word| !is_intact(word)) {
            return Err(StressFailure::StackContents(word.addr() as u64));
        }
    }
    let guard_pages: Vec<u64> = stacks.iter().map(KernelStack::guard_page).collect();
    let tops: Vec<u64> = stacks.iter().map(KernelStack::top).collect();
    drop(stacks);
    match tops.iter().find(|top| translate(**top - PAGE_SIZE).is_some()) {
        Some(top) => Err(StressFailure::StackMapping(*top)),
        None => Ok(guard_pages),
    }
}

/// Uses an address, unmaps it and maps it to another frame. If the CPU kept the old translation,
/// the second write misses the new frame.
fn refuse_stale_translation() -> Result<(), StressFailure> {
    let (old_address, old_frame) = write_to_new_stack()?;
    // The freed frame is the first in line, so holding it gives the next stack another one.
    let held = allocate_frame().ok_or(StressFailure::OutOfFrames)?;
    let result = write_to_new_stack();
    // SAFETY: the frame was allocated above and never used.
    unsafe { free_frame(held) };
    let (address, frame) = result?;
    if address != old_address {
        return Err(StressFailure::StackSlotNotReused(old_address));
    }
    if frame == old_frame { Err(StressFailure::FrameNotReplaced(address)) } else { Ok(()) }
}

/// Writes one word to a new stack and checks through the direct map that it reached the stack's
/// frame. Returns the word's virtual and physical address after freeing the stack.
fn write_to_new_stack() -> Result<(u64, u64), StressFailure> {
    let stack = KernelStack::allocate(1)?;
    let address = stack.guard_page() + PAGE_SIZE;
    let physical = translate(address).ok_or(StressFailure::StackMapping(address))?;
    let word = with_exposed_provenance_mut::<u64>(address as usize);
    let alias = with_exposed_provenance_mut::<u64>(direct_map_address(physical) as usize);
    // SAFETY: both addresses are mapped, aligned and lead to a frame that only this stack owns,
    // and nothing runs on the stack.
    let is_intact = unsafe {
        alias.write_volatile(0);
        word.write_volatile(address);
        alias.read_volatile() == address
    };
    if is_intact { Ok((address, physical)) } else { Err(StressFailure::StaleTranslation(address)) }
}

fn check_stack_mapping(stack: &KernelStack, page_count: u64) -> Result<(), StressFailure> {
    let bottom = stack.guard_page() + PAGE_SIZE;
    if stack.top() != bottom + page_count * PAGE_SIZE {
        return Err(StressFailure::StackMapping(stack.top()));
    }
    let unmapped = (bottom..stack.top())
        .step_by(PAGE_SIZE as usize)
        .find(|address| translate(*address).is_none());
    let guard_is_mapped =
        translate(stack.guard_page()).is_some() || translate(bottom - 1).is_some();
    match unmapped {
        Some(address) => Err(StressFailure::StackMapping(address)),
        None if guard_is_mapped => Err(StressFailure::StackMapping(stack.guard_page())),
        None => Ok(()),
    }
}

fn stack_words(stack: &KernelStack) -> impl Iterator<Item = *mut u64> {
    (stack.guard_page() + PAGE_SIZE..stack.top())
        .step_by(size_of::<u64>())
        .map(|address| with_exposed_provenance_mut(address as usize))
}
