//! A window with a shell.
#![cfg_attr(target_os = "none", no_std, no_main)]

#[cfg(target_os = "none")]
extern crate alloc;

#[cfg(target_os = "none")]
mod program {
    use abi::{Error, Readiness, modifiers};
    use alloc::vec::Vec;
    use desktop::grid::Grid;
    use desktop::window::{Event, Window};
    use graphics::palette::{BONE, INK};
    use graphics::{Canvas, PointerShape, Rectangle, Scale, TextStyle};
    use user::arguments::Arguments;
    use user::output::{Output, OutputFailed};
    use user::poll::{entry, poll};
    use user::process::{Command, Group};
    use user::system::WaitLimit;
    use user::terminal::TerminalWindow;
    use user::{error_line, message};
    use windows::keys::usage;

    const COLUMNS: usize = 80;
    const ROWS: usize = 25;
    const FEWEST_COLUMNS: usize = 20;
    const FEWEST_ROWS: usize = 4;
    const MOST_COLUMNS: usize = 512;
    const MOST_ROWS: usize = 256;
    const MARGIN: i32 = 4;
    /// Rows for one step of the wheel.
    const WHEEL_ROWS: isize = 3;
    /// Output that is taken before the window looks for input again.
    const OUTPUT_BYTES: usize = 16 * 1024;

    struct Screen {
        grid: Grid,
        columns: usize,
        rows: usize,
        /// What the window shows, with the place of the cursor.
        shown: (Vec<u8>, Option<usize>),
    }

    fn cell(scale: Scale) -> (i32, i32) {
        let style = TextStyle::plain(scale);
        (style.cell_width(), style.height())
    }

    /// The desktop multiplies it by the scale.
    fn content_size(columns: usize, rows: usize) -> (i32, i32) {
        let (width, height) = cell(Scale::ONE);
        let margins = 2 * MARGIN;
        (columns as i32 * width + margins, rows as i32 * height + margins)
    }

    /// Columns and rows that fit into the window.
    fn grid_size(window: &Window) -> (usize, usize) {
        let inner = window.bounds().inset(window.scale().of(MARGIN));
        let (width, height) = cell(window.scale());
        let count = |pixels: i32, size| usize::try_from(pixels / size).unwrap_or_default();
        (
            count(inner.width(), width).clamp(FEWEST_COLUMNS, MOST_COLUMNS),
            count(inner.height(), height).clamp(FEWEST_ROWS, MOST_ROWS),
        )
    }

    impl Screen {
        /// Marks the rows that look different from what the window shows.
        fn update(&mut self, window: &mut Window) {
            let view = self.grid.view();
            let (_, height) = cell(window.scale());
            let top = window.scale().of(MARGIN);
            let row_of = |place: Option<usize>| place.map(|place| place / self.columns);
            for row in 0..self.rows {
                let cells = row * self.columns..(row + 1) * self.columns;
                let has_cursor = [row_of(view.1), row_of(self.shown.1)].contains(&Some(row));
                let is_same = view.0.get(cells.clone()) == self.shown.0.get(cells)
                    && (view.1 == self.shown.1 || !has_cursor);
                if !is_same {
                    let y = top + row as i32 * height;
                    window.damage(Rectangle::new(0, y, window.bounds().width(), height));
                }
            }
            self.shown = view;
        }

        fn draw(&self, canvas: &Canvas, scale: Scale) {
            canvas.fill(canvas.bounds(), INK);
            let style = TextStyle::plain(scale);
            let (width, height) = cell(scale);
            for (index, &character) in self.shown.0.iter().enumerate() {
                let x = scale.of(MARGIN) + (index % self.columns) as i32 * width;
                let y = scale.of(MARGIN) + (index / self.columns) as i32 * height;
                let color = if self.shown.1 == Some(index) {
                    canvas.fill(Rectangle::new(x, y, width, height), BONE);
                    INK
                } else {
                    BONE
                };
                canvas.character(x, y, character, style, color);
            }
        }
    }

    /// What a serial terminal sends for a key.
    fn bytes_for<'a>(
        key: u32,
        held: u32,
        character: &'a [u8; 1],
        control: &'a mut [u8; 1],
    ) -> &'a [u8] {
        if held & modifiers::CONTROL != 0 {
            let code = match key {
                key if usage::LETTERS.contains(&key) => (key - usage::LETTERS.start()) as u8 + 1,
                usage::BACKSLASH => 0x1c,
                _ => return &[],
            };
            *control = [code];
            return control;
        }
        match key {
            usage::ENTER | usage::KEYPAD_ENTER => b"\r",
            usage::BACKSPACE => b"\x7f",
            usage::TAB => b"\t",
            usage::DELETE => b"\x1b[3~",
            usage::UP => b"\x1b[A",
            usage::DOWN => b"\x1b[B",
            usage::RIGHT => b"\x1b[C",
            usage::LEFT => b"\x1b[D",
            usage::HOME => b"\x1b[H",
            usage::END => b"\x1b[F",
            _ if character[0] != 0 => character,
            _ => &[],
        }
    }

    struct Program {
        window: Window,
        terminal: TerminalWindow,
        screen: Screen,
    }

    impl Program {
        /// Returns whether the window stays open.
        fn handle(&mut self, event: Event) -> Result<bool, Error> {
            match event {
                Event::Changed => {
                    let (columns, rows) = grid_size(&self.window);
                    if (columns, rows) != (self.screen.columns, self.screen.rows) {
                        self.screen.grid.resize(columns, rows);
                        (self.screen.columns, self.screen.rows) = (columns, rows);
                        self.terminal.resize(columns as u64, rows as u64)?;
                    }
                }
                Event::Key { usage: key, modifiers: held, character } => {
                    let page = self.screen.grid.page();
                    match key {
                        usage::PAGE_UP if held & modifiers::SHIFT != 0 => {
                            self.screen.grid.scroll(page);
                        }
                        usage::PAGE_DOWN if held & modifiers::SHIFT != 0 => {
                            self.screen.grid.scroll(-page);
                        }
                        _ => {
                            let bytes = bytes_for(key, held, &[character], &mut [0]).to_vec();
                            if !bytes.is_empty() {
                                self.screen.grid.scroll_to_end();
                                self.terminal.send_keys(&bytes)?;
                            }
                        }
                    }
                }
                Event::Wheel { steps } => {
                    let rows = isize::try_from(steps).unwrap_or(0).saturating_mul(WHEEL_ROWS);
                    self.screen.grid.scroll(rows.saturating_neg());
                }
                Event::Pointer { .. } | Event::Press { .. } => {}
                Event::Close => return Ok(false),
            }
            Ok(true)
        }

        /// Returns when the window is to close or no program is left at the terminal.
        fn run(&mut self) -> Result<(), Error> {
            let mut buffer = alloc::vec![0; OUTPUT_BYTES];
            let output = self.terminal.descriptor();
            loop {
                let mut entries = [self.window.poll_entry(), entry(output, Readiness::READABLE)];
                poll(&mut entries, WaitLimit::Forever)?;
                while let Some(event) = self.window.next_event()? {
                    if !self.handle(event)? {
                        return Ok(());
                    }
                }
                if entries[1].ready != 0 {
                    let count = self.terminal.read(&mut buffer)?;
                    if count == 0 {
                        return Ok(());
                    }
                    self.screen.grid.write(&buffer[..count]);
                }
                if !self.window.is_waiting() {
                    self.screen.update(&mut self.window);
                    let screen = &self.screen;
                    self.window.show(|canvas, scale| screen.draw(canvas, scale))?;
                }
            }
        }
    }

    fn run() -> Result<(), Error> {
        let size = content_size(COLUMNS, ROWS);
        let minimum = content_size(FEWEST_COLUMNS, FEWEST_ROWS);
        let mut window = Window::open("Terminal", size, minimum)?;
        window.set_pointer(PointerShape::Text)?;
        let (terminal, programs) = TerminalWindow::new(COLUMNS as u64, ROWS as u64)?;
        let descriptor = programs.descriptor() as u32;
        Command::new("/bin/sh", "sh")
            .streams([descriptor; 3])
            .group(Group::New)
            .in_foreground(true)
            .own_terminal(true)
            .start()?;
        // Reading ends when the last program has closed its side.
        drop(programs);
        let screen = Screen {
            grid: Grid::new(COLUMNS, ROWS),
            columns: COLUMNS,
            rows: ROWS,
            shown: (Vec::new(), None),
        };
        Program { window, terminal, screen }.run()
    }

    fn main(_: &Arguments, _: &mut Output) -> Result<u8, OutputFailed> {
        match run() {
            Ok(()) | Err(Error::BrokenPipe) => Ok(0),
            Err(error) => {
                error_line!("terminal: {}", message::describe(error));
                Ok(1)
            }
        }
    }

    user::program!(main);
}

user::host_main!();
