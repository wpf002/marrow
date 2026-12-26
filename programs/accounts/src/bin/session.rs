//! The first process of a login on the desktop. The kernel ends the whole session after it, so it
//! lives exactly as long as the channel to the desktop.
#![cfg_attr(target_os = "none", no_std, no_main)]

#[cfg(target_os = "none")]
mod program {
    use abi::{Error, Readiness};
    use user::arguments::Arguments;
    use user::channel::Channel;
    use user::error_line;
    use user::message::describe;
    use user::output::{Output, OutputFailed};
    use user::poll::{entry, poll};
    use user::process::WaitLimit;

    user::program!(main);

    const FAILED: u8 = 1;

    fn main(_arguments: &Arguments, _output: &mut Output) -> Result<u8, OutputFailed> {
        let desktop = Channel::from_descriptor(0);
        loop {
            // The desktop has nothing to say, so a message means nothing.
            match desktop.receive() {
                Ok(_) => {}
                Err(Error::WouldBlock) => {
                    if let Err(error) = poll(
                        &mut [entry(desktop.descriptor(), Readiness::READABLE)],
                        WaitLimit::Forever,
                    ) {
                        error_line!("session: {}", describe(error));
                        return Ok(FAILED);
                    }
                }
                Err(Error::BrokenPipe) => return Ok(0),
                Err(error) => {
                    error_line!("session: {}", describe(error));
                    return Ok(FAILED);
                }
            }
        }
    }
}

user::host_main!();
