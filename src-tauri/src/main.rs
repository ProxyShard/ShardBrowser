// Prevents additional console window on Windows in release, DO NOT REMOVE!!
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    // `--reap <ppid> <nonce> <dir>`: the guard of a team profile, not the app.
    if let Some(code) = shardbrowser_launcher_lib::reap_if_asked() {
        std::process::exit(code);
    }
    #[cfg(target_os = "linux")]
    shardbrowser_launcher_lib::init_x11_threads();
    shardbrowser_launcher_lib::run()
}
