//! Screen strategies — three modes matching the launcher's
//! `clamp_screen_to_real_display`:
//!
//! * `Profile` — keep whatever the fingerprint claims.
//! * `CapToHost` — macOS default. Scale screen/window down if the host is
//!   smaller than the FP claim; no-op otherwise.
//! * `UseHost` — Win/Linux default. Overwrite screen/window with the host
//!   display, subtract a taskbar inset for avail_height.
//!
//! In every mode a window bigger than its screen is fitted ([`fit_window_to_screen`]).

use serde_json::{json, Value};

use crate::host::host_screen_size;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScreenStrategy {
    Profile,
    CapToHost,
    UseHost,
}

/// Default screen mode for a `navigator.platform`, matching the launcher. A phone
/// keeps its own screen whatever its platform says: [`apply_screen_strategy`] leaves it.
pub fn default_screen_mode_for(platform: &str) -> ScreenStrategy {
    match platform {
        "macOS" => ScreenStrategy::CapToHost,
        "Windows" | "Linux" => ScreenStrategy::UseHost,
        _ => ScreenStrategy::Profile,
    }
}

fn as_int(v: Option<&Value>) -> i64 {
    v.and_then(|v| v.as_i64().or_else(|| v.as_f64().map(|f| f as i64)))
        .unwrap_or(0)
}

/// Apply `mode` to `cfg` in place. No-op for `Profile` or when the host size
/// can't be probed, and for a phone in every mode, as in the launcher (#131).
pub fn apply_screen_strategy(cfg: &mut Value, mode: ScreenStrategy) {
    if crate::profile::config_claims_mobile(cfg) {
        return;
    }
    let host = if mode == ScreenStrategy::Profile { None } else { host_screen_size() };
    if let Some((hw, hh)) = host {
        match mode {
            ScreenStrategy::CapToHost => cap_to_host(cfg, hw as i64, hh as i64),
            ScreenStrategy::UseHost => use_host(cfg, hw as i64, hh as i64),
            ScreenStrategy::Profile => {}
        }
    }
    fit_window_to_screen(cfg);
}

/// A window bigger than its screen's work area shrinks to fit (#215), as the launcher's
/// `fit_window_to_screen`: outer within avail, inner within outer, the browser's chrome kept.
pub fn fit_window_to_screen(cfg: &mut Value) -> bool {
    if crate::profile::config_claims_mobile(cfg) {
        return false;
    }
    let (Some(scr), Some(win)) = (cfg.get("screen"), cfg.get("window")) else { return false };
    let (w, h) = (as_int(scr.get("width")), as_int(scr.get("height")));
    let (ow, oh) = (as_int(win.get("outer_width")), as_int(win.get("outer_height")));
    if w <= 0 || h <= 0 || ow <= 0 || oh <= 0 {
        return false;
    }
    let avail = |k: &str, full: i64| Some(as_int(scr.get(k))).filter(|v| *v > 0).unwrap_or(full).min(full);
    let (aw, ah) = (avail("avail_width", w), avail("avail_height", h));
    let (iw, ih) = (as_int(win.get("inner_width")), as_int(win.get("inner_height")));
    // A side that does not fit takes the size the launcher derives for it.
    let fit_ow = ow.min(aw);
    let fit_oh = if oh > ah { (ah - 1).max(1) } else { oh };
    let inner = |i: i64, outer: i64, fitted: i64| {
        if i <= 0 {
            return i;
        }
        let shrunk = if fitted < outer { fitted - (outer - i).max(0) } else { i };
        shrunk.clamp(1, fitted)
    };
    let (fit_iw, fit_ih) = (inner(iw, ow, fit_ow), inner(ih, oh, fit_oh));
    if (fit_ow, fit_oh, fit_iw, fit_ih) == (ow, oh, iw, ih) {
        return false;
    }
    let Some(win) = cfg.get_mut("window").and_then(|v| v.as_object_mut()) else { return false };
    win.insert("outer_width".into(), json!(fit_ow));
    win.insert("outer_height".into(), json!(fit_oh));
    if iw > 0 {
        win.insert("inner_width".into(), json!(fit_iw));
    }
    if ih > 0 {
        win.insert("inner_height".into(), json!(fit_ih));
    }
    true
}

fn cap_to_host(cfg: &mut Value, hw: i64, hh: i64) {
    let Some(scr) = cfg.get("screen").and_then(|s| s.as_object()).cloned() else {
        return;
    };
    let fp_w = as_int(scr.get("width"));
    let fp_h = as_int(scr.get("height"));
    if fp_w <= 0 || fp_h <= 0 {
        return;
    }
    if hw >= fp_w && hh >= fp_h {
        return;
    }
    let ratio = (hw as f64 / fp_w as f64).min(hh as f64 / fp_h as f64);
    let scale = |v: i64| ((v as f64 * ratio).round() as i64).max(1);

    let fp_aw = {
        let v = as_int(scr.get("avail_width"));
        if v > 0 { v } else { fp_w }
    };
    let fp_ah = {
        let v = as_int(scr.get("avail_height"));
        if v > 0 { v } else { fp_h }
    };

    let scr_mut = cfg["screen"].as_object_mut().unwrap();
    scr_mut.insert("width".into(), json!(scale(fp_w)));
    scr_mut.insert("height".into(), json!(scale(fp_h)));
    scr_mut.insert("avail_width".into(), json!(scale(fp_aw)));
    scr_mut.insert("avail_height".into(), json!(scale(fp_ah)));

    if let Some(win) = cfg.get_mut("window").and_then(|w| w.as_object_mut()) {
        for k in ["outer_width", "inner_width", "outer_height", "inner_height"] {
            let v = as_int(win.get(k));
            if v > 0 {
                win.insert(k.into(), json!(scale(v)));
            }
        }
    }
}

fn use_host(cfg: &mut Value, hw: i64, hh: i64) {
    let taskbar = if cfg!(target_os = "windows") { 40 } else { 0 };
    let avail_w = hw;
    let avail_h = (hh - taskbar).max(1);

    if !cfg.get("screen").map(|s| s.is_object()).unwrap_or(false) {
        cfg["screen"] = json!({});
    }
    let scr = cfg["screen"].as_object_mut().unwrap();
    scr.insert("width".into(), json!(hw));
    scr.insert("height".into(), json!(hh));
    scr.insert("avail_width".into(), json!(avail_w));
    scr.insert("avail_height".into(), json!(avail_h));

    if !cfg.get("window").map(|w| w.is_object()).unwrap_or(false) {
        cfg["window"] = json!({});
    }
    let win = cfg["window"].as_object_mut().unwrap();
    win.insert("outer_width".into(), json!(avail_w));
    win.insert("outer_height".into(), json!((avail_h - 1).max(1)));
    win.insert("inner_width".into(), json!(avail_w));
    win.insert("inner_height".into(), json!((avail_h - 88).max(1)));
}

#[cfg(test)]
mod fit_tests {
    use super::*;

    fn screen() -> Value {
        json!({ "width": 1920, "height": 1080, "avail_width": 1920, "avail_height": 1032 })
    }

    /// #215: the window the issue saw on a 1920x1080 screen.
    #[test]
    fn a_window_bigger_than_its_screen_is_fitted_in_the_profile_mode_too() {
        let mut cfg = json!({ "screen": screen(), "window": {
            "outer_width": 2560, "outer_height": 1391, "inner_width": 2560, "inner_height": 1304, "keep_focus": true } });
        apply_screen_strategy(&mut cfg, ScreenStrategy::Profile);
        assert_eq!(cfg["window"], json!({
            "outer_width": 1920, "outer_height": 1031, "inner_width": 1920, "inner_height": 944, "keep_focus": true }));
        assert!(!fit_window_to_screen(&mut cfg), "a fitted window stays");
    }

    #[test]
    fn a_window_that_fits_and_a_phone_are_left_alone() {
        let mut fits = json!({ "screen": screen(), "window": {
            "outer_width": 1280, "outer_height": 800, "inner_width": 1280, "inner_height": 713 } });
        let before = fits.clone();
        assert!(!fit_window_to_screen(&mut fits));
        assert_eq!(fits, before);
        let mut phone = json!({ "client_hints": { "mobile": true }, "screen": { "width": 412, "height": 892 },
                                "window": { "outer_width": 980, "outer_height": 1800 } });
        assert!(!fit_window_to_screen(&mut phone));
        assert_eq!(phone["window"]["outer_width"], 980);
    }
}
