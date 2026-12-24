//! The two legacy 8259 interrupt controllers. The kernel doesn't use them.

use super::cpu::write_port;
use super::exception::VECTOR_COUNT;

const FIRST_COMMAND: u16 = 0x20;
const FIRST_DATA: u16 = 0x21;
const SECOND_COMMAND: u16 = 0xa0;
const SECOND_DATA: u16 = 0xa1;
/// Writes here reach no device. Each takes about 1 us, which old controllers need between commands.
const DELAY: u16 = 0x80;

const INITIALIZE_WITH_FOURTH_WORD: u8 = 0x11;
const FIRST_VECTOR: u8 = VECTOR_COUNT as u8;
const LINES_PER_CONTROLLER: u8 = 8;
/// The second controller hangs off line 2 of the first, given as a bit mask to one and as a number
/// to the other.
const CASCADE_MASK: u8 = 1 << 2;
const CASCADE_LINE: u8 = 2;
const MODE_8086: u8 = 1;
const ALL_LINES: u8 = 0xff;

/// Masks every line. The vectors move out of the CPU's exception range first, because a masked
/// controller can still raise a spurious interrupt.
pub fn remap_and_mask() {
    let commands = [
        (FIRST_COMMAND, INITIALIZE_WITH_FOURTH_WORD),
        (SECOND_COMMAND, INITIALIZE_WITH_FOURTH_WORD),
        (FIRST_DATA, FIRST_VECTOR),
        (SECOND_DATA, FIRST_VECTOR + LINES_PER_CONTROLLER),
        (FIRST_DATA, CASCADE_MASK),
        (SECOND_DATA, CASCADE_LINE),
        (FIRST_DATA, MODE_8086),
        (SECOND_DATA, MODE_8086),
        (FIRST_DATA, ALL_LINES),
        (SECOND_DATA, ALL_LINES),
    ];
    for (port, value) in commands {
        // SAFETY: only this function uses the controllers, and they don't access memory. The
        // sequence leaves them masked.
        unsafe {
            write_port(port, value);
            write_port(DELAY, 0);
        }
    }
}
