//! Drawing for the desktop and its programs: rectangles, damage, a canvas, colours and the pointer.
//!
//! Every position and size that comes from another program is safe to pass in. What lies outside a
//! canvas isn't drawn.
#![cfg_attr(not(test), no_std)]

mod canvas;
mod damage;
mod geometry;
pub mod palette;
mod pointer;
mod scale;

pub use canvas::{Canvas, TextStyle, as_pixels};
pub use damage::Damage;
pub use geometry::Rectangle;
pub use palette::Color;
pub use pointer::PointerShape;
pub use scale::Scale;
