//! The program `authenticate`, which answers the login screen of the desktop.
#![cfg_attr(target_os = "none", no_std, no_main)]

#[cfg(target_os = "none")]
mod program {
    use abi::Error;
    use account_programs::attempts;
    use account_programs::password::Hidden;
    use account_programs::request::{Answer, Failure, Kind, REQUEST_BYTES, Request};
    use user::arguments::Arguments;
    use user::output::{Output, OutputFailed};
    use user::print;
    use user::streams::{Stream, standard};

    user::program!(main);

    fn main(arguments: &Arguments, output: &mut Output) -> Result<u8, OutputFailed> {
        let is_done = match arguments.rest[..] {
            ["state"] => match attempts::is_new_system() {
                Ok(is_new) => {
                    print!(output, "{}\n", if is_new { "new" } else { "ready" })?;
                    true
                }
                Err(failure) => {
                    user::error_line!("authenticate: {failure}");
                    false
                }
            },
            [] => {
                let result = answer();
                if let Err(failure @ (Failure::System(_) | Failure::Damaged | Failure::HomeInUse)) =
                    result
                {
                    user::error_line!("authenticate: {failure}");
                }
                print!(output, "{}\n", Answer(result))?;
                result.is_ok()
            }
            _ => false,
        };
        Ok(u8::from(!is_done))
    }

    fn answer() -> Result<u32, Failure> {
        let input = standard(Stream::Input).ok_or(Error::BadDescriptor)?;
        let bytes = Hidden::<REQUEST_BYTES>::fill_with(|bytes| input.read_all(bytes))?;
        let request = Request::parse(bytes.as_bytes()).ok_or(Error::InvalidArgument)?;
        match request.kind {
            Kind::Verify => {
                attempts::verify(request.name, request.password).map(|account| account.user)
            }
            Kind::Create => attempts::create_first(request.name, request.password),
        }
    }
}

user::host_main!();
