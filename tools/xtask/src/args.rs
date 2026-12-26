use std::ffi::{OsStr, OsString};
use std::path::PathBuf;
use std::time::Duration;

use crate::harness::TestOptions;
use crate::supervisor;

pub const USAGE: &str = "\
Usage: cargo xtask <command>

  image --loader <path> --kernel <path> --program <path>... --out <path>
      Write a bootable raw GPT disk image. Each --program becomes a file in /bin
  run --image <path> --disk <path> [--forward <host port>:<guest port>]...
      Boot the disk in QEMU with serial on stdio, where keys like Ctrl+C go to the guest. Close the
      window to stop it. The disk is made from the image if it is missing. Each --forward leads a
      TCP port of 127.0.0.1 to the guest.
      Otherwise it gets the loader, the kernel and the programs of the image, and keeps the rest
  test --image <path> --guest-test-image <path> [--artifacts <directory>] [--time-limit <seconds>]
       [--only <case>]
      Boot the released image and the one with the guest tests headless, and check the serial log
      and the screen
  check-programs --released-kernel <path> --guest-test-kernel <path> --programs <directory>
      Check that only the kernel with the guest tests holds the test programs

MARROW_FIRMWARE overrides the path of the UEFI firmware given to QEMU.";

const DEFAULT_ARTIFACTS: &str = "build/test";

#[derive(Debug, PartialEq, Eq)]
pub enum Command {
    Help,
    Image {
        loader: PathBuf,
        kernel: PathBuf,
        programs: Vec<PathBuf>,
        out: PathBuf,
    },
    Run {
        image: PathBuf,
        disk: PathBuf,
        forwards: Vec<Forward>,
    },
    Test(TestOptions),
    CheckPrograms {
        released_kernel: PathBuf,
        guest_test_kernel: PathBuf,
        programs: PathBuf,
    },
    /// Used by `xtask` to start itself, so it isn't in the usage text.
    Supervise {
        program: OsString,
        arguments: Vec<OsString>,
    },
}

pub fn parse(mut arguments: impl Iterator<Item = OsString>) -> Result<Command, String> {
    let Some(command) = arguments.next() else {
        return Err(format!("no command given\n\n{USAGE}"));
    };
    match command.to_str() {
        Some("help" | "--help" | "-h") => Ok(Command::Help),
        Some("image") => {
            let mut options = Options::parse_with_repeated(
                arguments,
                &["--loader", "--kernel", "--out"],
                &["--program"],
            )?;
            Ok(Command::Image {
                loader: options.required("--loader")?.into(),
                kernel: options.required("--kernel")?.into(),
                programs: options.at_least_one("--program")?,
                out: options.required("--out")?.into(),
            })
        }
        Some("run") => {
            let mut options =
                Options::parse_with_repeated(arguments, &["--image", "--disk"], &["--forward"])?;
            Ok(Command::Run {
                image: options.required("--image")?.into(),
                disk: options.required("--disk")?.into(),
                forwards: options.all("--forward").map(parse_forward).collect::<Result<_, _>>()?,
            })
        }
        Some("test") => {
            let mut options = Options::parse(
                arguments,
                &["--image", "--guest-test-image", "--artifacts", "--time-limit", "--only"],
            )?;
            Ok(Command::Test(TestOptions {
                image: options.required("--image")?.into(),
                guest_test_image: options.required("--guest-test-image")?.into(),
                artifacts: options
                    .take("--artifacts")
                    .unwrap_or_else(|| DEFAULT_ARTIFACTS.into())
                    .into(),
                time_limit: options
                    .take("--time-limit")
                    .map(|value| parse_seconds(&value))
                    .transpose()?,
                only: options.take("--only").map(parse_case_name).transpose()?,
            }))
        }
        Some("check-programs") => {
            let mut options = Options::parse(
                arguments,
                &["--released-kernel", "--guest-test-kernel", "--programs"],
            )?;
            Ok(Command::CheckPrograms {
                released_kernel: options.required("--released-kernel")?.into(),
                guest_test_kernel: options.required("--guest-test-kernel")?.into(),
                programs: options.required("--programs")?.into(),
            })
        }
        Some(supervisor::SUBCOMMAND) => {
            let program = arguments.next().ok_or("no program to supervise")?;
            Ok(Command::Supervise { program, arguments: arguments.collect() })
        }
        _ => Err(format!("unknown command {command:?}\n\n{USAGE}")),
    }
}

fn parse_seconds(value: &OsStr) -> Result<Duration, String> {
    value
        .to_str()
        .and_then(|text| text.parse::<u32>().ok())
        .filter(|&seconds| seconds > 0)
        .map(|seconds| Duration::from_secs(seconds.into()))
        .ok_or_else(|| format!("--time-limit needs a whole number of seconds, got {value:?}"))
}

fn parse_forward(value: OsString) -> Result<Forward, String> {
    let port = |text: &str| text.parse::<u16>().ok().filter(|&port| port != 0);
    value
        .to_str()
        .and_then(|text| text.split_once(':'))
        .and_then(|(host, guest)| Some(Forward { host: port(host)?, guest: port(guest)? }))
        .ok_or_else(|| format!("--forward needs two ports like 8080:80, got {value:?}"))
}

fn parse_case_name(value: OsString) -> Result<String, String> {
    value.into_string().map_err(|value| format!("--only needs the name of a case, got {value:?}"))
}

/// A TCP port of the host that leads to one of the guest.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Forward {
    pub host: u16,
    pub guest: u16,
}

struct Options(Vec<(&'static str, OsString)>);

impl Options {
    fn parse(
        arguments: impl Iterator<Item = OsString>,
        allowed: &[&'static str],
    ) -> Result<Self, String> {
        Self::parse_with_repeated(arguments, allowed, &[])
    }

    fn parse_with_repeated(
        mut arguments: impl Iterator<Item = OsString>,
        allowed_once: &[&'static str],
        allowed_repeatedly: &[&'static str],
    ) -> Result<Self, String> {
        let mut options: Vec<(&'static str, OsString)> = Vec::new();
        while let Some(argument) = arguments.next() {
            let mut allowed = allowed_once.iter().chain(allowed_repeatedly);
            let Some(&name) = allowed.find(|&&name| argument == name) else {
                return Err(format!("unexpected argument {argument:?}"));
            };
            if allowed_once.contains(&name) && options.iter().any(|&(earlier, _)| earlier == name) {
                return Err(format!("{name} is given twice"));
            }
            let value = arguments
                .next()
                .filter(|value| !value.is_empty())
                .ok_or_else(|| format!("{name} needs a value"))?;
            options.push((name, value));
        }
        Ok(Self(options))
    }

    fn take(&mut self, name: &str) -> Option<OsString> {
        let index = self.0.iter().position(|&(candidate, _)| candidate == name)?;
        Some(self.0.swap_remove(index).1)
    }

    /// Returns all values of a repeated option in the order in which they were given.
    fn all(&mut self, name: &str) -> impl Iterator<Item = OsString> {
        self.0.extract_if(.., move |option| option.0 == name).map(|(_, value)| value)
    }

    /// As [`Self::all`].
    fn at_least_one(&mut self, name: &str) -> Result<Vec<PathBuf>, String> {
        let values: Vec<PathBuf> = self.all(name).map(PathBuf::from).collect();
        if values.is_empty() { Err(format!("{name} is required")) } else { Ok(values) }
    }

    fn required(&mut self, name: &str) -> Result<OsString, String> {
        self.take(name).ok_or_else(|| format!("{name} is required"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_words(words: &[&str]) -> Result<Command, String> {
        parse(words.iter().map(OsString::from))
    }

    #[test]
    fn image_takes_its_options_in_any_order() {
        assert_eq!(
            parse_words(&[
                "image",
                "--program",
                "p",
                "--out",
                "a b.img",
                "--kernel",
                "k",
                "--program",
                "a",
                "--loader",
                "l"
            ]),
            Ok(Command::Image {
                loader: "l".into(),
                kernel: "k".into(),
                programs: vec!["p".into(), "a".into()],
                out: "a b.img".into()
            })
        );
    }

    #[test]
    fn test_options_have_defaults() {
        assert_eq!(
            parse_words(&["test", "--image", "i", "--guest-test-image", "g"]),
            Ok(Command::Test(TestOptions {
                image: "i".into(),
                guest_test_image: "g".into(),
                artifacts: "build/test".into(),
                time_limit: None,
                only: None,
            }))
        );
        assert_eq!(
            parse_words(&[
                "test",
                "--time-limit",
                "5",
                "--only",
                "nmi",
                "--artifacts",
                "a",
                "--guest-test-image",
                "g",
                "--image",
                "i"
            ]),
            Ok(Command::Test(TestOptions {
                image: "i".into(),
                guest_test_image: "g".into(),
                artifacts: "a".into(),
                time_limit: Some(Duration::from_secs(5)),
                only: Some("nmi".to_owned()),
            }))
        );
    }

    #[test]
    fn a_supervised_command_line_is_kept_as_it_is() {
        assert_eq!(
            parse_words(&["supervise", "qemu", "--image", "", "--image"]),
            Ok(Command::Supervise {
                program: "qemu".into(),
                arguments: vec!["--image".into(), "".into(), "--image".into()]
            })
        );
    }

    #[test]
    fn bad_command_lines_name_the_problem() {
        let error = |words: &[&str]| parse_words(words).unwrap_err();
        assert!(error(&[]).starts_with("no command given"));
        assert!(error(&["boot"]).starts_with("unknown command \"boot\""));
        let run = ["run", "--image", "i", "--disk", "d", "--forward", "8080:80", "--forward"];
        let forwards = vec![Forward { host: 8080, guest: 80 }, Forward { host: 1, guest: 2 }];
        assert_eq!(
            parse_words(&[&run[..], &["1:2"]].concat()),
            Ok(Command::Run { image: "i".into(), disk: "d".into(), forwards })
        );
        for wrong in ["80", "0:80", "1:65536", "a:1"] {
            assert!(error(&[&run[..], &[wrong]].concat()).starts_with("--forward needs"));
        }
        assert_eq!(error(&["run"]), "--image is required");
        assert_eq!(error(&["run", "--image", "i"]), "--disk is required");
        let image = ["image", "--loader", "l", "--kernel", "k", "--out", "o"];
        assert_eq!(error(&image), "--program is required");
        assert_eq!(error(&["run", "--image"]), "--image needs a value");
        assert_eq!(error(&["run", "--image", "a", "--image", "b"]), "--image is given twice");
        assert_eq!(error(&["run", "--loader", "l"]), "unexpected argument \"--loader\"");
        assert_eq!(error(&["test", "--image", "i"]), "--guest-test-image is required");
        let error =
            error(&["test", "--image", "i", "--guest-test-image", "g", "--time-limit", "0"]);
        assert_eq!(error, "--time-limit needs a whole number of seconds, got \"0\"");
    }
}
