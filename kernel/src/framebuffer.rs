//! Bounds-checked pixel access to a linear framebuffer.

use bootinfo::{FramebufferInfo, PixelFormat};
use core::ptr::{NonNull, with_exposed_provenance_mut};
use font::{GLYPH_HEIGHT, GLYPH_WIDTH};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Color {
    pub red: u8,
    pub green: u8,
    pub blue: u8,
}

impl Color {
    fn encode(self, format: PixelFormat) -> u32 {
        const UNUSED: u8 = 0;
        u32::from_le_bytes(match format {
            PixelFormat::Rgbx => [self.red, self.green, self.blue, UNUSED],
            PixelFormat::Bgrx => [self.blue, self.green, self.red, UNUSED],
        })
    }
}

/// The description from the loader is unusable: a size, the pixel format or the address is wrong.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InvalidFramebuffer;

/// Write-only: reads from uncached video memory are far too slow to rely on.
pub struct Framebuffer {
    pixels: NonNull<u32>,
    width: usize,
    height: usize,
    stride: usize,
    format: PixelFormat,
}

// SAFETY: `pixels` points to memory that this value has exclusive use of (see `new`), so moving
// it to another context moves that exclusive use along.
unsafe impl Send for Framebuffer {}

impl Framebuffer {
    /// # Safety
    /// If `info` is consistent, `byte_length` bytes at its virtual address must stay mapped and
    /// writable, and nothing else may access them, for as long as the framebuffer is in use.
    pub unsafe fn new(info: &FramebufferInfo) -> Result<Self, InvalidFramebuffer> {
        let pixels =
            NonNull::new(with_exposed_provenance_mut::<u32>(info.virtual_address as usize))
                .filter(|pixels| pixels.is_aligned())
                .ok_or(InvalidFramebuffer)?;
        let format = info.pixel_format().ok_or(InvalidFramebuffer)?;
        if !info.is_consistent() {
            return Err(InvalidFramebuffer);
        }
        Ok(Self {
            pixels,
            width: info.width as usize,
            height: info.height as usize,
            stride: info.stride as usize,
            format,
        })
    }

    pub fn width(&self) -> usize {
        self.width
    }

    pub fn height(&self) -> usize {
        self.height
    }

    /// Paints every visible pixel. Memory between the width and the stride is left alone.
    pub fn fill(&mut self, color: Color) {
        let pixel = color.encode(self.format);
        for y in 0..self.height {
            for x in 0..self.width {
                self.write_pixel(x, y, pixel);
            }
        }
    }

    /// Draws pixels as [`abi::RawDisplay`] describes them, from (`x`, `y`) on. They must fit in the
    /// row.
    pub fn write_row(&mut self, (x, y): (usize, usize), pixels: impl Iterator<Item = u32>) {
        for (offset, pixel) in pixels.enumerate() {
            let [blue, green, red, _] = pixel.to_le_bytes();
            self.write_pixel(x + offset, y, Color { red, green, blue }.encode(self.format));
        }
    }

    /// Draws a glyph with its top left corner at (`left`, `top`).
    pub fn draw_glyph(
        &mut self,
        (left, top): (usize, usize),
        glyph: &[u8; GLYPH_HEIGHT],
        foreground: Color,
        background: Color,
    ) {
        let foreground = foreground.encode(self.format);
        let background = background.encode(self.format);
        for (row, bits) in glyph.iter().enumerate() {
            for column in 0..GLYPH_WIDTH {
                let lit = bits & (0x80 >> column) != 0;
                let pixel = if lit { foreground } else { background };
                self.write_pixel(left + column, top + row, pixel);
            }
        }
    }

    fn write_pixel(&mut self, x: usize, y: usize, pixel: u32) {
        assert!(x < self.width && y < self.height, "pixel ({x}, {y}) is outside the framebuffer");
        // SAFETY: `new` checked that stride * height pixels fit in the buffer and that
        // width <= stride, so this index is inside it. The caller of `new` guarantees that the
        // buffer is mapped, writable and not used elsewhere.
        unsafe { self.pixels.add(y * self.stride + x).write_volatile(pixel) }
    }
}

#[cfg(test)]
pub mod test_support {
    use super::*;

    pub const UNTOUCHED: u32 = 0xdead_beef;

    /// A framebuffer in ordinary memory.
    pub struct Memory {
        pixels: Vec<u32>,
        pub info: FramebufferInfo,
    }

    impl Memory {
        pub fn new((width, height, stride): (u32, u32, u32), format: PixelFormat) -> Self {
            let mut pixels = vec![UNTOUCHED; (stride * height) as usize];
            let address = pixels.as_mut_ptr().expose_provenance() as u64;
            let byte_length = size_of_val(pixels.as_slice()) as u64;
            let dimensions = (width, height, stride);
            let info = FramebufferInfo::new(address, address, byte_length, dimensions, format);
            Self { pixels, info }
        }

        pub fn framebuffer(&mut self) -> Framebuffer {
            // SAFETY: `info` describes `pixels`, which outlives every use in these tests, and
            // the tests read it through `pixel` only between writes on the same thread.
            unsafe { Framebuffer::new(&self.info) }.unwrap()
        }

        pub fn pixel(&self, x: usize, y: usize) -> u32 {
            let index = y * self.info.stride as usize + x;
            // SAFETY: indexing the slice checks the bounds; the volatile read sees writes made
            // through the framebuffer's pointer.
            unsafe { (&raw const self.pixels[index]).read_volatile() }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::{Memory, UNTOUCHED};
    use super::*;

    const RED: Color = Color { red: 0x11, green: 0x22, blue: 0x33 };
    const DARK: Color = Color { red: 1, green: 2, blue: 3 };

    #[test]
    fn pixel_bytes_follow_the_format() {
        assert_eq!(RED.encode(PixelFormat::Rgbx).to_le_bytes(), [0x11, 0x22, 0x33, 0]);
        assert_eq!(RED.encode(PixelFormat::Bgrx).to_le_bytes(), [0x33, 0x22, 0x11, 0]);
    }

    #[test]
    fn fill_covers_the_visible_pixels_and_skips_the_padding() {
        let mut memory = Memory::new((10, 3, 13), PixelFormat::Rgbx);
        memory.framebuffer().fill(RED);
        for y in 0..3 {
            for x in 0..13 {
                let expected = if x < 10 { 0x0033_2211 } else { UNTOUCHED };
                assert_eq!(memory.pixel(x, y), expected, "({x}, {y})");
            }
        }
    }

    #[test]
    fn glyph_rows_start_at_the_most_significant_bit() {
        let mut memory = Memory::new((9, 17, 11), PixelFormat::Bgrx);
        let mut glyph = [0; GLYPH_HEIGHT];
        glyph[0] = 0x80;
        glyph[15] = 0x01;
        memory.framebuffer().draw_glyph((1, 1), &glyph, RED, DARK);
        for y in 0..17 {
            for x in 0..11 {
                let expected = match (x, y) {
                    (1, 1) | (8, 16) => 0x0011_2233,
                    (1..=8, 1..=16) => 0x0001_0203,
                    _ => UNTOUCHED,
                };
                assert_eq!(memory.pixel(x, y), expected, "({x}, {y})");
            }
        }
    }

    #[test]
    #[should_panic(expected = "outside the framebuffer")]
    fn drawing_past_the_visible_width_is_refused() {
        let mut memory = Memory::new((10, 16, 32), PixelFormat::Rgbx);
        memory.framebuffer().draw_glyph((3, 0), &[0; GLYPH_HEIGHT], RED, DARK);
    }

    #[test]
    fn unusable_descriptions_are_refused() {
        let memory = Memory::new((10, 16, 10), PixelFormat::Rgbx);
        let break_field: [fn(&mut FramebufferInfo); 4] = [
            |info| info.virtual_address = 0,
            |info| info.virtual_address += 2,
            |info| info.stride -= 1,
            |info| info.byte_length -= 4,
        ];
        for break_field in break_field {
            let mut info = memory.info;
            break_field(&mut info);
            // SAFETY: every case is rejected before the memory is used.
            assert_eq!(unsafe { Framebuffer::new(&info) }.err(), Some(InvalidFramebuffer));
        }
    }
}
