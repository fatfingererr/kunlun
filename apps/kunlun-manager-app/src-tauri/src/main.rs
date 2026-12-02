// Release builds on Windows have no console window; the log file is the place to look when the
// window does not open.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() -> std::process::ExitCode {
    kunlun_manager_app_lib::run()
}
