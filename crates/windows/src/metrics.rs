//! Where the parts of the desktop are on a screen of some size.

use graphics::{Rectangle, Scale};

const TITLE_HEIGHT: i32 = 28;
const PANEL_HEIGHT: i32 = 36;
const BORDER: i32 = 2;
/// How far outside its border a window can still be taken to change its size.
const GRAB_MARGIN: i32 = 4;
/// How long the ends of an edge are that change the size in both directions.
const CORNER: i32 = 16;
/// The part of a title bar that always stays on the screen.
const REACHABLE: i32 = 64;
/// The buttons in the title bar and some of the title fit into this.
const MINIMUM_CONTENT: (i32, i32) = (160, 40);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Metrics {
    pub scale: Scale,
    pub screen: Rectangle,
}

impl Metrics {
    pub fn new(width: u32, height: u32) -> Self {
        let side = |pixels| i32::try_from(pixels).unwrap_or(i32::MAX);
        let screen = Rectangle::new(0, 0, side(width), side(height));
        Self { scale: Scale::for_rows(height), screen }
    }

    pub(crate) fn title_height(self) -> i32 {
        self.scale.of(TITLE_HEIGHT)
    }

    pub(crate) fn border(self) -> i32 {
        self.scale.of(BORDER)
    }

    pub(crate) fn grab_margin(self) -> i32 {
        self.scale.of(GRAB_MARGIN)
    }

    pub(crate) fn corner(self) -> i32 {
        self.scale.of(CORNER)
    }

    pub(crate) fn reachable(self) -> i32 {
        self.scale.of(REACHABLE)
    }

    /// The part of the screen for windows.
    pub fn usable(self) -> Rectangle {
        self.screen.split_bottom(self.scale.of(PANEL_HEIGHT)).0
    }

    pub fn panel(self) -> Rectangle {
        self.screen.split_bottom(self.scale.of(PANEL_HEIGHT)).1
    }

    /// Width and height of a window around content of that size.
    pub(crate) fn frame_size(self, width: i32, height: i32) -> (i32, i32) {
        let borders = 2 * self.border();
        (width.saturating_add(borders), height.saturating_add(borders + self.title_height()))
    }

    /// The smallest frame that a window can have which asks for this. It always fits on the screen.
    pub(crate) fn minimum_frame(self, width: i32, height: i32) -> (i32, i32) {
        let width = width.max(self.scale.of(MINIMUM_CONTENT.0));
        let height = height.max(self.scale.of(MINIMUM_CONTENT.1));
        let (width, height) = self.frame_size(width, height);
        (width.min(self.usable().width()), height.min(self.usable().height()))
    }

    pub(crate) fn title_bar(self, frame: Rectangle) -> Rectangle {
        frame.inset(self.border()).split_top(self.title_height()).0
    }

    pub(crate) fn content(self, frame: Rectangle) -> Rectangle {
        frame.inset(self.border()).split_top(self.title_height()).1
    }

    /// The buttons to maximize and to close in a title bar.
    pub(crate) fn title_buttons(self, frame: Rectangle) -> (Rectangle, Rectangle) {
        let bar = self.title_bar(frame);
        let (rest, close) = bar.split_right(bar.height());
        (rest.split_right(bar.height()).1, close)
    }
}
