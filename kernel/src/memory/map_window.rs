//! Which pages a process gets from the range that [`abi::Call::Map`] hands out. Pages are numbered
//! from the start of that range.

use abi::Error;
use abi::layout::{MAP_END, MAP_START, PAGE_SIZE};
use abi::limits::MAPPED_PAGES;
use core::ops::Range;

pub const PAGE_COUNT: u64 = (MAP_END - MAP_START) / PAGE_SIZE;

pub const fn address(page: u64) -> u64 {
    MAP_START + page * PAGE_SIZE
}

/// Pages for a request of `byte_length` bytes by a process that has `mapped_pages` already.
pub fn requested_pages(byte_length: u64, mapped_pages: u64) -> Result<u64, Error> {
    let rounded = byte_length.checked_next_multiple_of(PAGE_SIZE).filter(|length| *length > 0);
    let page_count = rounded.ok_or(Error::InvalidArgument)? / PAGE_SIZE;
    if page_count > MAPPED_PAGES.saturating_sub(mapped_pages) {
        return Err(Error::LimitReached);
    }
    Ok(page_count)
}

/// The pages of a range that a process names. They need not be mapped.
pub fn named_pages(address: u64, byte_length: u64) -> Result<Range<u64>, Error> {
    let end = address.checked_add(byte_length).ok_or(Error::InvalidArgument)?;
    let is_aligned = address.is_multiple_of(PAGE_SIZE) && byte_length.is_multiple_of(PAGE_SIZE);
    if byte_length == 0 || !is_aligned || address < MAP_START || end > MAP_END {
        return Err(Error::InvalidArgument);
    }
    Ok((address - MAP_START) / PAGE_SIZE..(end - MAP_START) / PAGE_SIZE)
}

/// The start of the lowest run of `page_count` pages, at least one, that are all free.
pub fn find_free_run(page_count: u64, is_mapped: impl Fn(u64) -> bool) -> Option<u64> {
    let mut start = 0;
    for page in 0..PAGE_COUNT {
        if is_mapped(page) {
            start = page + 1;
        } else if page + 1 - start == page_count {
            return Some(start);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_are_rounded_up_to_whole_pages() {
        assert_eq!(requested_pages(1, 0), Ok(1));
        assert_eq!(requested_pages(4096, 0), Ok(1));
        assert_eq!(requested_pages(4097, 0), Ok(2));
        for byte_length in [0, u64::MAX, u64::MAX - 4094] {
            assert_eq!(requested_pages(byte_length, 0), Err(Error::InvalidArgument));
        }
    }

    #[test]
    fn requests_stop_at_the_quota() {
        assert_eq!(requested_pages(1024 * 4096, 0), Ok(1024));
        assert_eq!(requested_pages(1024 * 4096 + 1, 0), Err(Error::LimitReached));
        assert_eq!(requested_pages(4096, 1023), Ok(1));
        assert_eq!(requested_pages(4097, 1023), Err(Error::LimitReached));
        assert_eq!(requested_pages(1, 1024), Err(Error::LimitReached));
        assert_eq!(requested_pages(u64::MAX - 4095, 0), Err(Error::LimitReached));
    }

    #[test]
    fn only_whole_pages_inside_the_window_can_be_named() {
        assert_eq!(named_pages(MAP_START, 4096), Ok(0..1));
        assert_eq!(named_pages(MAP_END - 8192, 8192), Ok(PAGE_COUNT - 2..PAGE_COUNT));
        let refused = [
            (MAP_START, 0),
            (MAP_START, 1),
            (MAP_START + 1, 4096),
            (MAP_START - 4096, 8192),
            (MAP_END, 4096),
            (MAP_END - 4096, 8192),
            (MAP_START, u64::MAX - 4095),
            (0, 4096),
            (u64::MAX - 4095, 4096),
        ];
        for (address, byte_length) in refused {
            assert_eq!(named_pages(address, byte_length), Err(Error::InvalidArgument));
        }
    }

    #[test]
    fn the_lowest_run_that_is_long_enough_is_found() {
        let mapped = [0, 3, 4, 8];
        let find = |count| find_free_run(count, |page| mapped.contains(&page));
        assert_eq!(find(1), Some(1));
        assert_eq!(find(2), Some(1));
        assert_eq!(find(3), Some(5));
        assert_eq!(find(4), Some(9));
        assert_eq!(find(PAGE_COUNT - 9), Some(9));
        assert_eq!(find(PAGE_COUNT - 8), None);
        assert_eq!(find_free_run(PAGE_COUNT, |_| false), Some(0));
        assert_eq!(find_free_run(1, |_| true), None);
        assert_eq!(address(find(1).unwrap()), MAP_START + 4096);
    }
}
