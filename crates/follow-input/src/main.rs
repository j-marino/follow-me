//! follow-me-input: reads keyboards and mice, and owns follow-me's virtual
//! device, for the one follow-me that started it through pkexec. It talks only
//! over its stdin and stdout, which follow-me makes a private socket, and exits
//! when that closes, letting go of whatever it holds.

#[cfg(target_os = "linux")]
mod helper;

#[cfg(target_os = "linux")]
fn main() -> std::process::ExitCode {
    helper::run()
}

#[cfg(not(target_os = "linux"))]
fn main() -> std::process::ExitCode {
    eprintln!("follow-me-input is only for Linux");
    std::process::ExitCode::from(2)
}
