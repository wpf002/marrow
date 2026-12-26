//! What two users can do to each other and to the system. Each step runs as a program of one of them.

use crate::program::{NONE, SUCCESS, command, expect_end, failed_with, start};
use abi::{Error, ExitStatus, Mode, OpenFlags, RawNetworkConfiguration, SYSTEM_USER};
use alloc::vec;
use user::files::{Directory, File, make_directory, remove, rename, set_access, status};
use user::network::configure;
use user::process::{Command, Session, terminate, wait};
use user::system::user_id;
use usertests::processes::FILE;

const OWNER: u32 = 1000;
const STRANGER: u32 = 1001;
const TOP: &str = "/users";
/// Belongs to the owner, and everybody can enter it.
const HOME: &str = "/users/home";
const PRIVATE: &str = "/users/home/private";
const PUBLIC: &str = "/users/home/public";
const CLOSED: &str = "/users/home/closed";
const INSIDE: &str = "/users/home/closed/file";
const SHARED: &str = "/users/shared";
const SYSTEM_TEXT: &str = "/users/shared/system";
/// Runs as the system, whoever starts it.
const RAISED: &str = "/users/raised";
/// A program of the owner that runs as the owner.
const LENT: &str = "/users/home/lent";
const TEXT: &[u8] = b"text";
const REFUSED: Error = Error::NotPermitted;

pub fn run() {
    prepare();
    as_user(OWNER, "users-own");
    as_user(STRANGER, "users-attack");
    nothing_has_changed();
    programs_run_as_their_owner();
    as_user(OWNER, "users-write-lent");
    writes_take_the_right_away();
    clean_up();
}

pub fn play(role: &str) -> Result<(), Error> {
    match role {
        "users-own" => own(),
        "users-attack" => attack(),
        "users-who" => {
            // Both users fit into the exit code of a program.
            let (user, starter) = user_id();
            user::system::exit((user * WHO + starter) as i32)
        }
        "users-write-lent" => {
            // As in any other file, but the program behind it is then somebody else's work.
            File::open(LENT, OpenFlags::WRITE)?.write_all(b"\x7f")?;
        }
        role => panic!("unknown role {role}"),
    }
    Ok(())
}

const WHO: u32 = 10_000;

fn as_user(user: u32, role: &str) {
    let child = command(&[role], [NONE; 3]).user(user).session(Session::New).start();
    expect_end(child.expect("the system can choose the user"), SUCCESS);
}

fn without_streams(path: &str) -> Command<'_> {
    Command::new(path, "actor").streams([NONE; 3])
}

fn write(path: &str) -> Result<(), Error> {
    File::create(path)?.write_all(TEXT)
}

fn copy_program(path: &str) {
    let (from, to) = (File::open_to_read(FILE), File::create(path));
    let (from, to) = (from.expect("it is there"), to.expect("the system can"));
    let mut part = vec![0; 60_000];
    loop {
        match from.read(&mut part).expect("it can be read") {
            0 => return,
            count => to.write_all(&part[..count]).expect("there is room"),
        }
    }
}

fn prepare() {
    make_directory(TOP).expect("the name is free");
    make_directory(HOME).expect("the name is free");
    set_access(HOME, Some(OWNER), None).expect("the system can");
    make_directory(SHARED).expect("the name is free");
    let everybody = Mode::NEW_DIRECTORY.with(Mode::OTHERS_WRITE);
    set_access(SHARED, None, Some(everybody)).expect("the system can");
    write(SYSTEM_TEXT).expect("the system can");
    let as_owner = Mode::PROGRAM.with(Mode::RUNS_AS_OWNER);
    for (path, owner) in [(RAISED, SYSTEM_USER), (LENT, OWNER)] {
        copy_program(path);
        set_access(path, Some(owner), Some(as_owner)).expect("the system can");
    }
}

/// The owner of the home makes things in it and decides who may use them.
fn own() {
    for (path, mode) in [(PRIVATE, Mode::PRIVATE_FILE), (PUBLIC, Mode::NEW_FILE)] {
        write(path).expect("it is the user's directory");
        let new = status(path).expect("it is there");
        assert_eq!((new.owner, new.mode), (OWNER, Mode::NEW_FILE));
        set_access(path, None, Some(mode)).expect("the owner can");
    }
    make_directory(CLOSED).expect("it is the user's directory");
    let new = status(CLOSED).expect("it is there");
    assert_eq!((new.owner, new.mode), (OWNER, Mode::NEW_DIRECTORY));
    write(INSIDE).expect("it is the user's directory");
    set_access(CLOSED, None, Some(Mode::PRIVATE_DIRECTORY)).expect("the owner can");

    // Nobody gives files away or makes programs that run as somebody.
    assert_eq!(set_access(PUBLIC, Some(STRANGER), None), Err(REFUSED));
    assert_eq!(set_access(PUBLIC, Some(SYSTEM_USER), None), Err(REFUSED));
    let raised = Mode::PROGRAM.with(Mode::RUNS_AS_OWNER);
    assert_eq!(set_access(PUBLIC, None, Some(raised)), Err(REFUSED));

    // The owner's own rights count for the owner, and can be taken back.
    let others_only = Mode::OTHERS_READ.with(Mode::OTHERS_WRITE);
    set_access(PUBLIC, None, Some(others_only)).expect("the owner can");
    assert_eq!(File::open_to_read(PUBLIC).err(), Some(REFUSED));
    set_access(PUBLIC, None, Some(Mode::NEW_FILE)).expect("the owner can");

    // Rights count when a file is opened.
    let file = File::open_to_read(PRIVATE).expect("it is the user's");
    let nothing = Mode::PRIVATE_FILE.without(Mode::PRIVATE_FILE);
    set_access(PRIVATE, None, Some(nothing)).expect("the owner can");
    assert_eq!(file.read(&mut [0; 9]), Ok(TEXT.len()));
    assert_eq!(File::open_to_read(PRIVATE).err(), Some(REFUSED));
    set_access(PRIVATE, None, Some(Mode::PRIVATE_FILE)).expect("the owner can");

    // Everybody can write to the shared directory, which is what removing needs.
    assert_eq!(File::open(SYSTEM_TEXT, OpenFlags::WRITE).err(), Some(REFUSED));
    remove(SYSTEM_TEXT).expect("the directory can be written to");
    write(SYSTEM_TEXT).expect("the directory can be written to");
}

fn attack() {
    let mut text = [0; 9];
    let public = File::open_to_read(PUBLIC).expect("everybody can read it");
    assert_eq!(public.read(&mut text), Ok(TEXT.len()));
    assert!(Directory::open(HOME).is_ok(), "everybody can list it");
    for flags in [OpenFlags::READ, OpenFlags::WRITE, OpenFlags::READ | OpenFlags::WRITE] {
        assert_eq!(File::open(PRIVATE, flags).err(), Some(REFUSED));
        assert_eq!(File::open(INSIDE, flags).err(), Some(REFUSED));
    }
    let empties = OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::TRUNCATE;
    for path in [PUBLIC, PRIVATE, FILE, RAISED, "/users/home/new", "/bin/new", "/new"] {
        assert_eq!(File::open(path, empties).err(), Some(REFUSED), "{path}");
    }
    for path in [PUBLIC, PRIVATE, CLOSED, INSIDE, FILE, RAISED, HOME, "/bin"] {
        assert_eq!(remove(path), Err(REFUSED), "{path}");
        assert_eq!(rename(path, "/users/shared/taken"), Err(REFUSED), "{path}");
        assert_eq!(set_access(path, None, Some(Mode::NEW_FILE)), Err(REFUSED), "{path}");
        assert_eq!(set_access(path, Some(STRANGER), None), Err(REFUSED), "{path}");
    }
    assert_eq!(status(INSIDE).err(), Some(REFUSED));
    assert_eq!(status("/users/home/closed/missing").err(), Some(REFUSED), "nor whether it exists");
    assert_eq!(status(CLOSED).map(|closed| closed.owner), Ok(OWNER));
    assert_eq!(Directory::open(CLOSED).err(), Some(REFUSED));

    // Something of one's own can't take the place of something of theirs.
    write("/users/shared/own").expect("everybody can");
    for target in [PUBLIC, FILE, "/users/home/new", "/bin/new"] {
        assert_eq!(rename("/users/shared/own", target), Err(REFUSED), "{target}");
    }
    assert_eq!(make_directory("/users/home/new"), Err(REFUSED));
    assert_eq!(make_directory("/bin/new"), Err(REFUSED));
    remove("/users/shared/own").expect("it is the user's");

    assert_eq!(without_streams(PUBLIC).start(), Err(REFUSED), "it isn't a program");
    assert_eq!(without_streams(INSIDE).start(), Err(REFUSED));
    assert_eq!(configure(&RawNetworkConfiguration::default()), Err(REFUSED));
}

fn read(path: &str) -> [u8; 4] {
    let mut text = [0; 4];
    let file = File::open_to_read(path).expect("the system can read everything");
    assert_eq!(file.read_all(&mut text), Ok(TEXT.len()), "{path}");
    text
}

fn nothing_has_changed() {
    for (path, mode) in [
        (PRIVATE, Mode::PRIVATE_FILE),
        (PUBLIC, Mode::NEW_FILE),
        (INSIDE, Mode::NEW_FILE),
        (SYSTEM_TEXT, Mode::NEW_FILE),
    ] {
        assert_eq!(read(path), TEXT);
        let at = status(path).expect("it is there");
        assert_eq!((at.owner, at.mode), (OWNER, mode), "{path}");
    }
}

/// Who a program is that this user starts from a file.
fn who(user: u32, path: &str) -> ExitStatus {
    let child = without_streams(path).arguments(&["users-who"]).user(user);
    let child = child.session(Session::New).start().expect("everybody can run it");
    wait(child).expect("it is a child")
}

fn programs_run_as_their_owner() {
    let is = |user, starter| ExitStatus::Exited((user * WHO + starter) as i32);
    assert_eq!(who(STRANGER, FILE), is(STRANGER, SYSTEM_USER));
    assert_eq!(who(STRANGER, RAISED), is(SYSTEM_USER, STRANGER));
    assert_eq!(who(STRANGER, LENT), is(OWNER, STRANGER));

    // A stranger can't end what runs as the owner, and neither can end what is the system's.
    let sleeper = |user| {
        let child = command(&["sleep"], [NONE; 3]).user(user).session(Session::New).start();
        child.expect("the system can choose the user")
    };
    for (attacker, victim) in [(STRANGER, sleeper(OWNER)), (OWNER, start(&["sleep"], [NONE; 3]))] {
        let number = alloc::format!("{victim}");
        let role = ["terminate", &number];
        let child = command(&role, [NONE; 3]).user(attacker).session(Session::New).start();
        expect_end(child.expect("the system can choose the user"), failed_with(REFUSED));
        terminate(victim).expect("the system can");
        expect_end(victim, ExitStatus::Terminated);
    }
}

fn writes_take_the_right_away() {
    let mode = |path| status(path).expect("it is there").mode;
    assert_eq!(mode(LENT), Mode::PROGRAM);
    assert_eq!(mode(RAISED), Mode::PROGRAM.with(Mode::RUNS_AS_OWNER));
    set_access(RAISED, Some(OWNER), None).expect("the system can");
    assert_eq!(mode(RAISED), Mode::PROGRAM, "it would run as somebody else");
}

fn clean_up() {
    for path in [INSIDE, CLOSED, PRIVATE, PUBLIC, LENT, HOME, SYSTEM_TEXT, SHARED, RAISED, TOP] {
        remove(path).expect("the system can");
    }
}
