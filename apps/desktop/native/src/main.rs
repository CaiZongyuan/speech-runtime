#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(windows)]
mod shell;

#[cfg(windows)]
fn main() -> std::process::ExitCode {
    shell::run()
}

#[cfg(not(windows))]
fn main() {
    eprintln!("The NSH desktop host requires Windows with WebView2.");
    std::process::exit(1);
}
