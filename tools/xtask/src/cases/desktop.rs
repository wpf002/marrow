//! The desktop of the released system, used as a person uses it.

mod hostile;

use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use super::{BOOT_COMPLETE, TIME_LIMIT};
use crate::desktop::Desktop;
use crate::guest::Guest;
use crate::guest::session::Session;
use crate::harness::{DISK_FILE, Expectation, Startup, TestCase};
use crate::qemu::{DEFAULT_CPU, DEFAULT_IMAGE_INTERFACE, DEFAULT_MACHINE};
use crate::qmp::MouseButton;
use crate::rig::{BuildRig, Rig};
use crate::root_volume;

const NAME: &str = "ada";
/// Made up for these tests. The accounts exist only on the disposable disks of the cases.
const PASSWORD: &str = "tin-Kettle 42";
const OTHER_NAME: &str = "bela";
const OTHER_PASSWORD: &str = "wax_Lantern 17";

const USB_INPUT: &[&str] = &["-device", "qemu-xhci", "-device", "usb-kbd", "-device", "usb-mouse"];

const MOUSE_ID: &str = "mouse";
const USB_MOUSE: &str = "usb-mouse,id=mouse";

type Exercise = fn(&mut Desktop) -> Result<(), String>;

/// Hands the guest to a person made of code.
struct Person {
    directory: PathBuf,
    arguments: &'static [&'static str],
    exercise: Exercise,
    /// Looks at what the case has left in its directory.
    verify: fn(&Path) -> Result<(), String>,
}

impl Rig for Person {
    fn arguments(&self) -> Result<Vec<String>, String> {
        Ok(self.arguments.iter().map(|&argument| argument.to_owned()).collect())
    }

    fn exercise(&mut self, guest: &mut Guest) -> Result<(), String> {
        (self.exercise)(&mut Desktop::new(guest, &self.directory))
    }

    fn verify(&mut self) -> Result<(), String> {
        (self.verify)(&self.directory)
    }
}

fn person(
    directory: &Path,
    arguments: &'static [&'static str],
    exercise: Exercise,
) -> Result<Box<dyn Rig>, String> {
    Ok(Box::new(Person {
        directory: directory.to_owned(),
        arguments,
        exercise,
        verify: |_| Ok(()),
    }))
}

const fn case(name: &'static str, rig: BuildRig) -> TestCase {
    TestCase {
        name,
        guest_test: None,
        startup: Startup::Login,
        machine: DEFAULT_MACHINE,
        cpu: DEFAULT_CPU,
        memory: "512M",
        image_interface: DEFAULT_IMAGE_INTERFACE,
        rig: Some(rig),
        earlier_boots: &[],
        time_limit: TIME_LIMIT,
        is_timed: false,
        has_screen: true,
        counts_instructions: false,
        nmi_after: None,
        required_line: None,
        warnings: &[],
        expectation: Expectation::Completion { line: BOOT_COMPLETE, check: |_| Ok(()) },
    }
}

pub const ALL: &[TestCase] = &[
    case("desktop-first-boot-ps2", |directory| person(directory, &[], first_boot)),
    case("desktop-first-boot-usb", |directory| person(directory, USB_INPUT, first_boot)),
    case("desktop-old-disk", |directory| {
        let image = directory.join(DISK_FILE);
        root_volume::downgrade(&image)?;
        person(directory, &[], use_old_disk)
    }),
    case("desktop-mouse-replug", |directory| {
        person(directory, &["-device", "qemu-xhci", "-device", USB_MOUSE], replug_mouse)
    }),
    case("desktop-size-800", |directory| {
        person(directory, &["-device", "VGA,xres=800,yres=600"], size_800)
    }),
    case("desktop-size-2560", |directory| {
        person(directory, &["-device", "VGA,xres=2560,yres=1440"], size_2560)
    }),
    TestCase {
        guest_test: Some("desktop-stride"),
        ..case("desktop-stride", |directory| person(directory, &[], narrow))
    },
    case("desktop-files", |directory| person(directory, &[], files)),
    case("desktop-login", |directory| person(directory, &[], logins)),
    case("desktop-no-mouse", |directory| person(directory, &[], keyboard_only)),
    case("desktop-many", |directory| person(directory, &[], hostile::open_many)),
    TestCase {
        guest_test: Some("desktop-hostile"),
        time_limit: Duration::from_secs(300),
        ..case("desktop-hostile", |directory| {
            hostile::install(directory)?;
            let (exercise, verify) = (hostile::endure, hostile::check_counts);
            Ok(Box::new(Person { directory: directory.into(), arguments: &[], exercise, verify }))
        })
    },
    TestCase {
        has_screen: false,
        warnings: &["no screen, going on with the serial port"],
        ..case("desktop-no-screen", |directory| person(directory, &["-vga", "none"], serial_only))
    },
    TestCase { is_timed: true, ..case("desktop-rest", |directory| person(directory, &[], rest)) },
];

fn create_first_user(desktop: &mut Desktop) -> Result<(), String> {
    desktop.wait_for("Create Account")?;
    desktop.capture("create")?;
    desktop.type_text(NAME)?;
    desktop.press(&["tab"])?;
    desktop.type_text(PASSWORD)?;
    desktop.press(&["tab"])?;
    desktop.type_text(PASSWORD)?;
    desktop.wait_for(NAME)?;
    desktop.expect_hidden(PASSWORD)?;
    desktop.press(&["ret"])?;
    desktop.wait_for("Log Out").map(drop)
}

fn log_in(desktop: &mut Desktop, name: &str, password: &str) -> Result<(), String> {
    desktop.wait_for("Password")?;
    desktop.enter(name)?;
    desktop.enter(password)
}

/// Opens a program from the panel, whose button is below all windows.
fn open(desktop: &mut Desktop, program: &str) -> Result<(), String> {
    let (x, y) = desktop.wait_for_lowest(program)?.center();
    desktop.click(x, y)?;
    desktop.wait_for_window(program).map(drop)
}

fn check_password_is_nowhere(desktop: &mut Desktop) -> Result<(), String> {
    desktop.expect_hidden(PASSWORD)?;
    check_password_is_nowhere_on_serial(desktop)
}

fn check_password_is_nowhere_on_serial(desktop: &mut Desktop) -> Result<(), String> {
    match desktop.serial()?.iter().find(|line| line.contains(PASSWORD)) {
        Some(line) => Err(format!("the password is on serial: {line:?}")),
        None => Ok(()),
    }
}

/// The files on a disk from before there were users belong to the system.
fn use_old_disk(desktop: &mut Desktop) -> Result<(), String> {
    create_first_user(desktop)?;
    open(desktop, "Terminal")?;
    desktop.wait_for("/home/ada$")?;
    desktop.enter("cat /text")?;
    desktop.wait_for("written before files had owners")?;
    desktop.enter("rm /text")?;
    desktop.wait_for("not permitted")?;
    Ok(())
}

fn first_boot(desktop: &mut Desktop) -> Result<(), String> {
    create_first_user(desktop)?;
    desktop.capture("desktop")?;
    open(desktop, "Files")?;
    desktop.wait_for("Empty Folder")?;
    open(desktop, "Terminal")?;
    desktop.wait_for("/home/ada$")?;
    desktop.capture("programs")?;

    let before = desktop.wait_for_window("Terminal")?;
    let (x, y) = (before.x as i32 + 200, before.y as i32 + 14);
    desktop.drag((x, y), (x + 130, y + 70))?;
    let moved = desktop.wait_for_frame("Terminal", |frame| frame.x != before.x)?;
    if (moved.x, moved.y) != (before.x + 130, before.y + 70)
        || (moved.width, moved.height) != (before.width, before.height)
    {
        return Err(format!("the mouse moved the window from {before:?} to {moved:?}"));
    }

    let corner = ((moved.x + moved.width) as i32 - 1, (moved.y + moved.height) as i32 - 1);
    desktop.drag(corner, (corner.0 - 160, corner.1 - 64))?;
    let smaller = desktop.wait_for_frame("Terminal", |frame| frame.width != moved.width)?;
    if (smaller.width, smaller.height) != (moved.width - 160, moved.height - 64) {
        return Err(format!("the mouse changed the size from {moved:?} to {smaller:?}"));
    }
    desktop.enter("echo kept | wc -c")?;
    desktop.wait_for("5")?;

    desktop.enter("yes | head -n 60; echo at the end")?;
    desktop.wait_for("at the end")?;
    desktop.move_to(corner.0 - 300, corner.1 - 200)?;
    desktop.turn_wheel(-30)?;
    desktop.wait_for("5")?;
    desktop.turn_wheel(30)?;
    desktop.wait_for("at the end")?;

    desktop.press(&["alt", "tab"])?;
    let before = desktop.wait_for_window("Files")?;
    desktop.press(&["alt", "f7"])?;
    for _ in 0..3 {
        desktop.press(&["right"])?;
    }
    desktop.press(&["down"])?;
    desktop.press(&["ret"])?;
    desktop.wait_for_frame("Files", |frame| {
        (frame.x, frame.y) == (before.x + 3 * 16, before.y + 16)
    })?;
    desktop.press(&["alt", "f4"])?;
    desktop.wait_for_window("Terminal")?;

    desktop.click_text("Log Out")?;
    desktop.wait_for("1 window is open")?;
    desktop.capture("dialog")?;
    desktop.press(&["ret"])?;
    desktop.wait_for("Password")?;
    desktop.wait_until_gone("Terminal")?;
    check_password_is_nowhere(desktop)
}

fn keyboard_only(desktop: &mut Desktop) -> Result<(), String> {
    create_first_user(desktop)?;
    desktop.press(&["ctrl", "esc"])?;
    desktop.press(&["ret"])?;
    desktop.wait_for_window("Terminal")?;
    desktop.wait_for("/home/ada$")?;
    let before = desktop.wait_for_window("Terminal")?;
    desktop.press(&["alt", "f8"])?;
    desktop.press(&["right"])?;
    desktop.press(&["ret"])?;
    desktop.wait_for_frame("Terminal", |frame| frame.width == before.width + 16)?;
    desktop.enter("mkdir box; echo bone > box/note")?;
    desktop.press(&["ctrl", "esc"])?;
    desktop.press(&["right"])?;
    desktop.press(&["ret"])?;
    desktop.wait_for_window("Files")?;
    desktop.wait_for("box/")?;
    desktop.press(&["ret"])?;
    desktop.wait_for("note")?;
    desktop.capture("files")?;
    desktop.press(&["ctrl", "esc"])?;
    desktop.press(&["left"])?;
    desktop.press(&["ret"])?;
    desktop.wait_for("2 windows are open")?;
    desktop.press(&["ret"])?;
    desktop.wait_for("Password")?;
    log_in(desktop, NAME, PASSWORD)?;
    desktop.wait_for("Log Out").map(drop)
}

/// A mouse that is pulled out lets go of the window that it drags. The next one goes on from there.
fn replug_mouse(desktop: &mut Desktop) -> Result<(), String> {
    create_first_user(desktop)?;
    open(desktop, "Terminal")?;
    desktop.wait_for("/home/ada$")?;
    let before = desktop.wait_for_window("Terminal")?;
    let (x, y) = (before.x as i32 + 200, before.y as i32 + 14);
    for round in 1..=3 {
        let (x, y) = (x + (round - 1) * 50, y + (round - 1) * 20);
        desktop.move_to(x, y)?;
        desktop.button(MouseButton::Left, true)?;
        desktop.move_to(x + 50, y + 20)?;
        let steps = round as usize;
        let place = (before.x + steps * 50, before.y + steps * 20);
        desktop.wait_for_frame("Terminal", |frame| (frame.x, frame.y) == place)?;
        desktop.guest.qmp()?.unplug(MOUSE_ID)?;
        thread::sleep(Duration::from_millis(500));
        // QEMU remembers its button, which the new mouse must not press.
        desktop.button(MouseButton::Left, false)?;
        desktop.guest.qmp()?.plug(&[("driver", "usb-mouse"), ("id", MOUSE_ID)])?;
        desktop.guest.wait_for_lines_with("[info] USB mouse ", steps + 1)?;
        desktop.move_to(x + 150, y + 220)?;
        desktop.move_to(x + 50, y + 20)?;
        thread::sleep(Duration::from_millis(500));
        desktop.wait_for_frame("Terminal", |frame| (frame.x, frame.y) == place)?;
    }
    Ok(())
}

/// On a machine without a screen the login at the serial port does everything.
fn serial_only(desktop: &mut Desktop) -> Result<(), String> {
    let guest = &mut *desktop.guest;
    let mut session = Session::start_at_init(guest)?;
    for (question, answer) in [
        ("Create Account\nName: ", NAME),
        ("New Password: ", PASSWORD),
        ("Repeat Password: ", PASSWORD),
        ("/home/ada$ ", "echo kept > note; cat note; exit"),
        ("Name: ", NAME),
        ("Password: ", "a wrong password"),
        ("login: wrong name or password\n\nName: ", NAME),
        ("Password: ", PASSWORD),
        ("/home/ada$ ", "wc -c note"),
    ] {
        session.expect_end(guest, question)?;
        session.type_line(answer)?;
    }
    session.expect_end(guest, "\n5 note\n/home/ada$ ")?;
    check_password_is_nowhere_on_serial(desktop)
}

fn use_size(
    desktop: &mut Desktop,
    width: usize,
    height: usize,
    scale: usize,
) -> Result<(), String> {
    create_first_user(desktop)?;
    let image = desktop.capture("desktop")?;
    if (image.width, image.height) != (width, height) {
        return Err(format!("the screen has {}x{} pixels", image.width, image.height));
    }
    let button = desktop.wait_for("Log Out")?;
    if button.height != 16 * scale {
        return Err(format!("text is {} pixels high", button.height));
    }
    open(desktop, "Terminal")?;
    desktop.wait_for("/home/ada$")?;
    desktop.press(&["alt", "f10"])?;
    desktop.wait_for_frame("Terminal", |frame| {
        (frame.x, frame.y, frame.width, frame.height) == (0, 0, width, height - 36 * scale)
    })?;
    // Far from the text and from the border.
    let places = [(width / 4, height / 4), (width - 40, height - 80)];
    desktop.watch("a terminal that fills its window", |image| {
        let [inside, corner] = places.map(|(x, y)| image.pixels[y * image.width + x]);
        (inside == corner).then_some(())
    })
}

/// Mirrored in `kernel/src/guest_tests/runner.rs`.
const UNUSED_PIXELS: usize = 88;

/// The guest leaves the end of each row of the framebuffer alone.
fn narrow(desktop: &mut Desktop) -> Result<(), String> {
    create_first_user(desktop)?;
    open(desktop, "Terminal")?;
    desktop.wait_for("/home/ada$")?;
    desktop.press(&["alt", "f10"])?;
    desktop.wait_for_frame("Terminal", |frame| {
        (frame.x, frame.y, frame.width, frame.height) == (0, 0, 1280 - UNUSED_PIXELS, 800 - 36)
    })?;
    let image = desktop.capture("narrow")?;
    let mut unused = image.pixels.chunks(image.width).flat_map(|row| &row[1280 - UNUSED_PIXELS..]);
    match unused.all(|pixel| *pixel == [0; 3]) {
        true => Ok(()),
        false => Err("something was drawn beside the screen".to_owned()),
    }
}

fn size_800(desktop: &mut Desktop) -> Result<(), String> {
    use_size(desktop, 800, 600, 1)
}

fn size_2560(desktop: &mut Desktop) -> Result<(), String> {
    use_size(desktop, 2560, 1440, 2)
}

/// Fills the only field of a dialog.
fn fill(desktop: &mut Desktop, heading: &str, text: &str) -> Result<(), String> {
    desktop.wait_for(heading)?;
    desktop.press(&["home"])?;
    for _ in 0..40 {
        desktop.press(&["delete"])?;
    }
    desktop.enter(text)
}

fn files(desktop: &mut Desktop) -> Result<(), String> {
    create_first_user(desktop)?;
    open(desktop, "Terminal")?;
    desktop.wait_for("/home/ada$")?;
    desktop.enter("mkdir box; echo Marrow and bone > box/note; echo x > spare; sync")?;
    open(desktop, "Files")?;
    desktop.wait_for("box/")?;
    desktop.wait_for("2 B")?;

    desktop.press(&["down"])?;
    desktop.press(&["f2"])?;
    fill(desktop, "Rename", "box")?;
    desktop.wait_for("Choose another name, this one is taken")?;
    desktop.capture("error")?;
    fill(desktop, "Rename", "other")?;
    desktop.wait_until_gone("spare")?;
    desktop.wait_for("other")?;
    desktop.press(&["f5"])?;
    fill(desktop, "Target Folder", "box")?;
    desktop.wait_until_gone("Target Folder")?;
    desktop.press(&["f6"])?;
    fill(desktop, "Target Folder", "/bin")?;
    desktop.wait_for("Move")?;
    desktop.press(&["esc"])?;
    desktop.wait_until_gone("Target Folder")?;
    desktop.press(&["delete"])?;
    desktop.wait_for("Delete?")?;
    desktop.press(&["tab"])?;
    desktop.press(&["ret"])?;
    desktop.wait_until_gone("other")?;

    desktop.press(&["ret"])?;
    desktop.wait_for("note")?;
    desktop.wait_for("other")?;
    desktop.double_click_text("note")?;
    desktop.wait_for("Marrow and bone")?;
    desktop.capture("viewer")?;
    desktop.press(&["alt", "tab"])?;
    desktop.wait_for_window("Terminal")?;
    desktop.enter("sync")?;
    thread::sleep(Duration::from_secs(1));
    desktop.restart()?;
    log_in(desktop, NAME, PASSWORD)?;
    open(desktop, "Files")?;
    desktop.wait_for("box/")?;
    desktop.expect_hidden("other")?;

    desktop.press(&["delete"])?;
    desktop.wait_for("Delete?")?;
    desktop.press(&["tab"])?;
    desktop.press(&["ret"])?;
    desktop.wait_for("Empty Folder")?;
    desktop.capture("empty")?;
    desktop.press(&["backspace"])?;
    desktop.wait_for("ada/")?;
    desktop.press(&["delete"])?;
    desktop.wait_for("Delete?")?;
    desktop.press(&["tab"])?;
    desktop.press(&["ret"])?;
    desktop.wait_for("ada: ")?;
    desktop.capture("row-error").map(drop)
}

/// Leaves the name empty, and returns how long the answer took.
fn fail_to_log_in(desktop: &mut Desktop, name: &str) -> Result<Duration, String> {
    log_in(desktop, name, "a wrong password")?;
    let asked = Instant::now();
    desktop.wait_for("Wrong name or password")?;
    let took = asked.elapsed();
    desktop.press(&["shift", "tab"])?;
    for _ in 0..name.len() {
        desktop.press(&["backspace"])?;
    }
    Ok(took)
}

fn logins(desktop: &mut Desktop) -> Result<(), String> {
    create_first_user(desktop)?;
    open(desktop, "Terminal")?;
    desktop.wait_for("/home/ada$")?;
    desktop.enter("echo hidden-words > secret; sync")?;
    desktop.enter(&format!("user add {OTHER_NAME}"))?;
    for (question, answer) in [
        ("Your Password", PASSWORD),
        ("New Password", OTHER_PASSWORD),
        ("Repeat Password", OTHER_PASSWORD),
    ] {
        desktop.wait_for(question)?;
        desktop.enter(answer)?;
    }
    desktop.enter("user list")?;
    desktop.wait_for("1001  bela")?;
    check_password_is_nowhere(desktop)?;
    desktop.click_text("Log Out")?;
    desktop.wait_for("1 window is open")?;
    desktop.press(&["ret"])?;
    for name in ["nobody", OTHER_NAME, OTHER_NAME] {
        fail_to_log_in(desktop, name)?;
    }
    // The count is on the disk, so a restart gives nobody a new start.
    desktop.restart()?;
    for least_seconds in [1, 2, 4] {
        let took = fail_to_log_in(desktop, OTHER_NAME)?;
        if took < Duration::from_secs(least_seconds) {
            return Err(format!("the answer to a repeated failure came after {took:?}"));
        }
    }
    desktop.capture("wrong")?;
    log_in(desktop, OTHER_NAME, OTHER_PASSWORD)?;
    desktop.wait_for("Log Out")?;
    open(desktop, "Terminal")?;
    desktop.wait_for("/home/bela$")?;
    desktop.enter("cat /home/ada/secret; echo x > /home/ada/secret; echo done")?;
    desktop.wait_for("done")?;
    desktop.expect_hidden("hidden-words")?;
    desktop.capture("denied").map(drop)
}

/// Looks at the processor while nothing happens, and how many of them may find it at work.
const LOOKS: usize = 200;
const MOST_AT_WORK: usize = 10;

fn rest(desktop: &mut Desktop) -> Result<(), String> {
    create_first_user(desktop)?;
    open(desktop, "Files")?;
    open(desktop, "Terminal")?;
    desktop.wait_for("/home/ada$")?;
    thread::sleep(Duration::from_secs(3));
    let mut at_work = 0;
    for _ in 0..LOOKS {
        at_work += usize::from(!desktop.guest.qmp()?.is_halted()?);
        thread::sleep(Duration::from_millis(37));
    }
    if at_work > MOST_AT_WORK {
        return Err(format!("the processor was at work in {at_work} of {LOOKS} looks"));
    }
    Ok(())
}
