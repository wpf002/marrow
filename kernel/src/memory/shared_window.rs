//! Where a process has shared memory.

use abi::Error;
use abi::layout::{PAGE_SIZE, SHARED_END, SHARED_START};
use abi::limits::SHARED_OBJECTS;

const PAGE_COUNT: u64 = (SHARED_END - SHARED_START) / PAGE_SIZE;

#[derive(Clone, Copy)]
struct Mapping<Object> {
    first: u64,
    pages: u64,
    object: Object,
}

/// The mappings of a process, in the order of their addresses, without gaps in the array.
pub struct SharedWindow<Object>([Option<Mapping<Object>>; SHARED_OBJECTS]);

impl<Object: Copy> SharedWindow<Object> {
    pub const EMPTY: Self = Self([const { None }; SHARED_OBJECTS]);

    /// Takes the lowest gap that is long enough, and returns its address.
    pub fn insert(&mut self, object: Object, pages: u64) -> Result<u64, Error> {
        let count = self.0.iter().flatten().count();
        if count == SHARED_OBJECTS {
            return Err(Error::LimitReached);
        }
        let (mut index, mut first) = (0, 0);
        for mapping in self.0.iter().flatten() {
            if mapping.first - first >= pages {
                break;
            }
            first = mapping.first + mapping.pages;
            index += 1;
        }
        if pages > PAGE_COUNT - first {
            return Err(Error::LimitReached);
        }
        self.0[index..=count].rotate_right(1);
        self.0[index] = Some(Mapping { first, pages, object });
        Ok(SHARED_START + first * PAGE_SIZE)
    }

    /// Returns the object that is mapped from `address` on, and its pages.
    pub fn remove(&mut self, address: u64) -> Option<(Object, u64)> {
        let starts_there =
            |mapping: &Mapping<Object>| SHARED_START + mapping.first * PAGE_SIZE == address;
        let index = self.0.iter().position(|mapping| mapping.as_ref().is_some_and(starts_there))?;
        let mapping = self.0[index].take()?;
        self.0[index..].rotate_left(1);
        Some((mapping.object, mapping.pages))
    }

    pub fn first_address(&self) -> Option<u64> {
        self.0[0].as_ref().map(|mapping| SHARED_START + mapping.first * PAGE_SIZE)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mappings_never_overlap_and_gaps_are_used_again() {
        let mut window = SharedWindow::EMPTY;
        let page = |number: u64| SHARED_START + number * PAGE_SIZE;
        assert_eq!(window.insert('a', 3), Ok(page(0)));
        assert_eq!(window.insert('b', 2), Ok(page(3)));
        assert_eq!(window.insert('c', 1), Ok(page(5)));
        assert_eq!(window.remove(page(1)), None, "nothing starts there");
        assert_eq!(window.remove(page(3)), Some(('b', 2)));
        assert_eq!(window.insert('d', 3), Ok(page(6)), "the gap is too short");
        assert_eq!(window.insert('e', 1), Ok(page(3)));
        assert_eq!(window.insert('f', 1), Ok(page(4)));
        assert_eq!(window.insert('g', PAGE_COUNT - 9), Ok(page(9)));
        assert_eq!(window.insert('h', 1), Err(Error::LimitReached));
        let mut left = Vec::new();
        while let Some(address) = window.first_address() {
            left.extend(window.remove(address));
        }
        assert_eq!(left.iter().map(|(object, _)| object).collect::<String>(), "aefcdg");
    }

    #[test]
    fn there_is_a_limit_to_the_number_of_mappings() {
        let mut window = SharedWindow::EMPTY;
        for number in 0..SHARED_OBJECTS as u64 {
            assert_eq!(window.insert((), 1), Ok(SHARED_START + number * PAGE_SIZE));
        }
        assert_eq!(window.insert((), 1), Err(Error::LimitReached));
        assert!(window.remove(SHARED_START).is_some());
        assert_eq!(window.insert((), 1), Ok(SHARED_START));
    }
}
