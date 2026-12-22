//! The launcher's window brought back when the WebView2 under it dies. A browser process that
//! crashed while the machine was out of memory can stay in its own crash handler for good: it
//! never exits, so nothing is told, and the first call that needs its window (a focus) takes the
//! launcher's main thread with it. Here it is ended from a thread that needs neither,
//! and the launcher's own windows are remade; profiles run on.

use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::time::{Duration, Instant};

use tauri::Manager;
use windows_sys::Win32::Foundation::{CloseHandle, HWND, LPARAM};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcessId, OpenProcess, TerminateProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumChildWindows, GetClassNameW, GetWindowThreadProcessId, SendMessageTimeoutW, SMTO_ABORTIFHUNG, WM_NULL,
};

const EVERY: Duration = Duration::from_secs(10);
const ANSWER_WITHIN_MS: u32 = 5_000;
/// Checks in a row without an answer, about a minute: a busy machine is not a dead one.
const MISSES: u32 = 6;
const CLOSED_WITHIN: Duration = Duration::from_secs(30);

static REBUILDING: AtomicBool = AtomicBool::new(false);

/// No window is open because they are being remade: not a reason to exit.
pub fn rebuilding() -> bool {
    REBUILDING.load(SeqCst)
}

/// What a check found under the window.
#[derive(Clone, Copy)]
enum Seen {
    Answers,
    Silent,
    Gone,
}

#[derive(Default)]
struct Health {
    /// It answered once: until then a missing one is still starting.
    up: bool,
    missed: u32,
}

impl Health {
    /// True once it has been dead long enough.
    fn dead(&mut self, seen: Seen) -> bool {
        match seen {
            Seen::Answers => *self = Health { up: true, missed: 0 },
            Seen::Gone if !self.up => {}
            Seen::Silent | Seen::Gone => self.missed += 1,
        }
        self.missed >= MISSES
    }
}

/// Watch the main window. Called on the main thread, where its handle is read without waiting.
pub fn start(app: &tauri::AppHandle) {
    let app = app.clone();
    let mut hwnd = main_hwnd(&app);
    let watch = move || {
        let mut health = Health::default();
        loop {
            std::thread::sleep(EVERY);
            // None: the last rebuild failed, tried again.
            if let Some(main) = hwnd {
                if !health.dead(look(main)) {
                    continue;
                }
                eprintln!("[launcher] the window's WebView2 is dead: remaking the window");
                if let Some((_, pid)) = webview_under(main) {
                    kill(pid);
                }
            }
            health = Health::default();
            hwnd = rebuild(&app);
        }
    };
    if let Err(e) = std::thread::Builder::new().name("webview-watch".into()).spawn(watch) {
        eprintln!("[launcher] the window is not watched: {e}");
    }
}

fn main_hwnd(app: &tauri::AppHandle) -> Option<isize> {
    app.get_webview_window("main")?.hwnd().ok().map(|h| h.0 as isize)
}

fn look(main: isize) -> Seen {
    match webview_under(main) {
        Some((w, _)) if answers(w) => Seen::Answers,
        Some(_) => Seen::Silent,
        None => Seen::Gone,
    }
}

/// WebView2's own window inside ours, and its browser process.
fn webview_under(main: isize) -> Option<(isize, u32)> {
    unsafe extern "system" fn each(w: HWND, found: LPARAM) -> i32 {
        let mut pid = 0;
        let mut class = [0u16; 32];
        // SAFETY: plain reads of a window handle; `found` is the caller's Option, alive for the call.
        unsafe {
            GetWindowThreadProcessId(w, &mut pid);
            let n = GetClassNameW(w, class.as_mut_ptr(), class.len() as i32).max(0) as usize;
            if pid != 0 && pid != GetCurrentProcessId() && String::from_utf16_lossy(&class[..n]) == "Chrome_WidgetWin_1" {
                *(found as *mut Option<(isize, u32)>) = Some((w as isize, pid));
                return 0;
            }
        }
        1
    }
    let mut found: Option<(isize, u32)> = None;
    // SAFETY: the callback only runs during this call.
    unsafe { EnumChildWindows(main as HWND, Some(each), &mut found as *mut _ as LPARAM) };
    found
}

fn answers(w: isize) -> bool {
    let mut out = 0;
    // SAFETY: WM_NULL does nothing where it lands.
    unsafe { SendMessageTimeoutW(w as HWND, WM_NULL, 0, 0, SMTO_ABORTIFHUNG, ANSWER_WITHIN_MS, &mut out) != 0 }
}

/// Its window is gone with it, which also lets go of a main thread waiting on that window.
fn kill(pid: u32) {
    // SAFETY: the handle is closed here; the process is our own window's WebView2.
    unsafe {
        let p = OpenProcess(PROCESS_TERMINATE | PROCESS_SYNCHRONIZE, 0, pid);
        if !p.is_null() {
            TerminateProcess(p, 1);
            WaitForSingleObject(p, 5_000);
            CloseHandle(p);
        }
    }
}

/// Every window of ours showed the dead one: all are closed, the main one is made again.
fn rebuild(app: &tauri::AppHandle) -> Option<isize> {
    REBUILDING.store(true, SeqCst);
    let made = remake(app);
    REBUILDING.store(false, SeqCst);
    made.map_err(|e| eprintln!("[launcher] the window was not remade: {e}")).ok()
}

fn remake(app: &tauri::AppHandle) -> Result<isize, String> {
    for w in app.webview_windows().into_values() {
        w.destroy().map_err(|e| e.to_string())?;
    }
    let by = Instant::now() + CLOSED_WITHIN;
    while !app.webview_windows().is_empty() {
        if Instant::now() > by {
            return Err("the old window did not close".into());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let config = app.config().app.windows.first().ok_or("no window in the config")?;
    let w = tauri::WebviewWindowBuilder::from_config(app, config)
        .and_then(|b| b.build())
        .map_err(|e| e.to_string())?;
    let _ = w.set_decorations(false);
    w.hwnd().map(|h| h.0 as isize).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_long_silence_is_death() {
        let mut h = Health::default();
        assert!(!h.dead(Seen::Answers));
        for _ in 1..MISSES {
            assert!(!h.dead(Seen::Silent));
        }
        assert!(!h.dead(Seen::Answers), "one answer starts the count again");
        for _ in 1..MISSES {
            assert!(!h.dead(Seen::Gone));
        }
        assert!(h.dead(Seen::Silent));
    }

    #[test]
    fn a_webview_still_starting_is_not_gone() {
        let mut h = Health::default();
        assert!((0..MISSES * 2).all(|_| !h.dead(Seen::Gone)));
    }
}
