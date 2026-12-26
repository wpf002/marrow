//! Which row of a list is selected and which rows are in view.

use windows::keys::usage;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct List {
    pub selected: usize,
    /// The first row in view.
    pub first: usize,
    length: usize,
    /// Rows that fit in the view.
    visible: usize,
}

impl List {
    /// Must be called when the number of rows or the size of the view has changed.
    pub fn resize(&mut self, length: usize, visible: usize) {
        self.length = length;
        self.visible = visible.max(1);
        self.select(self.selected);
    }

    /// Goes to a row, or to the last if there are fewer, and brings it into view.
    pub fn select(&mut self, row: usize) {
        self.selected = row.min(self.length.saturating_sub(1));
        let lowest = (self.selected + 1).saturating_sub(self.visible);
        self.first = self.first.clamp(lowest, self.selected);
        self.scroll(0);
    }

    /// Moves the view without the selection.
    pub fn scroll(&mut self, rows: isize) {
        let last = self.length.saturating_sub(self.visible);
        self.first = self.first.saturating_add_signed(rows).min(last);
    }

    /// Returns whether the key means something here.
    pub fn press(&mut self, key: u32) -> bool {
        let page = self.visible.saturating_sub(1).max(1);
        let row = match key {
            usage::UP => self.selected.saturating_sub(1),
            usage::DOWN => self.selected.saturating_add(1),
            usage::PAGE_UP => self.selected.saturating_sub(page),
            usage::PAGE_DOWN => self.selected.saturating_add(page),
            usage::HOME => 0,
            usage::END => usize::MAX,
            _ => return false,
        };
        self.select(row);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_selection_stays_in_view() {
        let mut list = List::default();
        list.resize(100, 10);
        let keys =
            [usage::END, usage::UP, usage::PAGE_UP, usage::PAGE_UP, usage::HOME, usage::DOWN];
        for key in keys {
            assert!(list.press(key));
            assert!((list.first..list.first + 10).contains(&list.selected), "{list:?}");
        }
        assert_eq!((list.selected, list.first), (1, 0));
        list.press(usage::END);
        assert_eq!((list.selected, list.first), (99, 90));
        list.resize(5, 10);
        assert_eq!((list.selected, list.first), (4, 0));
        list.resize(0, 10);
        assert_eq!((list.selected, list.first), (0, 0));
        assert!(!list.press(usage::TAB));
    }

    #[test]
    fn scrolling_stops_at_the_ends() {
        let mut list = List::default();
        list.resize(30, 10);
        list.scroll(isize::MAX);
        assert_eq!((list.first, list.selected), (20, 0));
        list.scroll(isize::MIN);
        assert_eq!(list.first, 0);
    }
}
