//! What a program may send in which order.

use crate::message::ToDesktop;
use crate::title::Title;
use graphics::{PointerShape, Rectangle};

/// The largest width or height of a surface.
const LONGEST_SIDE: u32 = 16 * 1024;
const PIXEL_BYTES: u64 = 4;

/// The program broke a rule, and its window has to go.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Broken;

/// A message that kept all rules.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Request {
    Open {
        title: Title,
        width: i32,
        height: i32,
        minimum_width: i32,
        minimum_height: i32,
    },
    /// The attached memory is large enough for the pixels.
    Surface {
        width: i32,
        height: i32,
    },
    /// Only inside the last surface.
    Damage {
        area: Rectangle,
        number: u32,
    },
    Title(Title),
    Pointer(PointerShape),
}

/// How far a program has come.
#[derive(Clone, Copy, Debug, Default)]
pub struct Client {
    is_open: bool,
    surface: Rectangle,
}

impl Client {
    /// Checks the bytes of a message. `attached` is the size of the shared memory that came with it.
    pub fn receive(&mut self, bytes: &[u8], attached: Option<u64>) -> Result<Request, Broken> {
        let message = ToDesktop::decode(bytes).ok_or(Broken)?;
        let is_surface = matches!(message, ToDesktop::Surface { .. });
        let is_first = matches!(message, ToDesktop::Open { .. });
        if is_surface != attached.is_some() || is_first == self.is_open {
            return Err(Broken);
        }
        Ok(match message {
            ToDesktop::Open { title, width, height, minimum_width, minimum_height } => {
                self.is_open = true;
                let (width, height) = checked_size(width, height)?;
                let (minimum_width, minimum_height) = checked_size(minimum_width, minimum_height)?;
                Request::Open { title, width, height, minimum_width, minimum_height }
            }
            ToDesktop::Surface { width, height } => {
                let (width, height) = checked_size(width, height)?;
                let surface = Rectangle::new(0, 0, width, height);
                if attached.is_none_or(|bytes| bytes < surface.area() as u64 * PIXEL_BYTES) {
                    return Err(Broken);
                }
                self.surface = surface;
                Request::Surface { width, height }
            }
            ToDesktop::Damage { area, number } => {
                if area.is_empty() || !self.surface.covers(area) {
                    return Err(Broken);
                }
                Request::Damage { area, number }
            }
            ToDesktop::Title(title) => Request::Title(title),
            ToDesktop::Pointer(shape) => Request::Pointer(shape),
        })
    }
}

fn checked_size(width: u32, height: u32) -> Result<(i32, i32), Broken> {
    let is_valid = |side: &u32| (1..=LONGEST_SIDE).contains(side);
    if [width, height].iter().all(is_valid) {
        Ok((width as i32, height as i32))
    } else {
        Err(Broken)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OPEN: ToDesktop = ToDesktop::Open {
        title: Title::EMPTY,
        width: 10,
        height: 10,
        minimum_width: 1,
        minimum_height: 1,
    };

    fn send(client: &mut Client, message: ToDesktop, attached: Option<u64>) -> bool {
        client.receive(message.encode().as_bytes(), attached).is_ok()
    }

    fn opened() -> Client {
        let mut client = Client::default();
        assert!(send(&mut client, OPEN, None));
        client
    }

    #[test]
    fn the_window_opens_first_and_once() {
        let surface = ToDesktop::Surface { width: 1, height: 1 };
        assert!(!send(&mut Client::default(), surface, Some(4096)));
        assert!(!send(&mut Client::default(), ToDesktop::Title(Title::EMPTY), None));
        assert!(!send(&mut opened(), OPEN, None));
        assert!(!send(&mut Client::default(), OPEN, Some(4096)));
        assert!(Client::default().receive(&[], None).is_err());
    }

    #[test]
    fn a_surface_needs_enough_memory() {
        let surface = |width, height| ToDesktop::Surface { width, height };
        assert!(send(&mut opened(), surface(32, 32), Some(4096)));
        assert!(!send(&mut opened(), surface(32, 33), Some(4096)));
        assert!(!send(&mut opened(), surface(32, 32), None));
        assert!(!send(&mut opened(), surface(0, 32), Some(4096)));
        assert!(!send(&mut opened(), surface(LONGEST_SIDE + 1, 1), Some(u64::MAX)));
        assert!(!send(&mut opened(), surface(u32::MAX, u32::MAX), Some(4)));
        assert!(send(&mut opened(), surface(LONGEST_SIDE, LONGEST_SIDE), Some(1 << 30)));
    }

    #[test]
    fn damage_lies_in_the_last_surface() {
        let damage = |x, y, width, height| ToDesktop::Damage {
            area: Rectangle::new(x, y, width, height),
            number: 1,
        };
        let mut client = opened();
        assert!(!send(&mut client, damage(0, 0, 1, 1), None));
        assert!(send(&mut client, ToDesktop::Surface { width: 9, height: 9 }, Some(4096)));
        assert!(send(&mut client, damage(0, 0, 9, 9), None));
        for (x, y, width, height) in [(1, 0, 9, 9), (-1, 0, 2, 2), (0, 0, 0, 0), (9, 9, 1, 1)] {
            assert!(!send(&mut client, damage(x, y, width, height), None));
        }
        assert!(send(&mut client, ToDesktop::Surface { width: 5, height: 5 }, Some(4096)));
        assert!(!send(&mut client, damage(0, 0, 9, 9), None));
    }
}
