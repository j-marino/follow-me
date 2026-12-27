//! follow-me-input: reads keyboards and mice and owns the virtual device, for
//! the one follow-me that started it through pkexec, over a private socket on
//! its stdin and stdout.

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
