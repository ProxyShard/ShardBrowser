//! Scheduled runs (#220): when a project's schedule comes due, and the one
//! timer that starts it on the computer the schedule names.

// Without the runner only the checks, the views and the preview are used.
#![cfg_attr(not(feature = "automation"), allow(dead_code))]

use crate::space::automation::{Project, Schedule, ScheduleKind};
use anyhow::{bail, Result};
use chrono::{DateTime, Datelike, Duration, LocalResult, NaiveDateTime, NaiveTime, TimeZone, Utc};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// The longest interval: a month.
pub const MAX_EVERY_MINUTES: u32 = 31 * 24 * 60;
/// The most times one day may name.
pub const MAX_TIMES: usize = 48;
/// A run found later than this past its time (asleep, closed) is skipped, not caught up.
pub const LATE_S: i64 = 5 * 60;

/// "HH:MM" on the 24-hour clock.
pub fn parse_time(s: &str) -> Option<NaiveTime> {
    let (h, m) = s.trim().split_once(':')?;
    if h.is_empty() || m.len() != 2 {
        return None;
    }
    NaiveTime::from_hms_opt(h.parse().ok()?, m.parse().ok()?, 0)
}

/// "YYYY-MM-DDTHH:MM", local.
pub fn parse_at(s: &str) -> Option<NaiveDateTime> {
    NaiveDateTime::parse_from_str(s.trim(), "%Y-%m-%dT%H:%M").ok()
}

/// Times as "HH:MM", sorted, once each; days sorted, once each.
fn normalize(s: &mut Schedule) {
    // A time that does not read is left for `check` to name.
    if s.times.iter().all(|t| parse_time(t).is_some()) {
        let mut times: Vec<String> = s.times.iter().filter_map(|t| parse_time(t)).map(|t| t.format("%H:%M").to_string()).collect();
        times.sort();
        times.dedup();
        s.times = times;
    }
    s.days.sort_unstable();
    s.days.dedup();
    s.at = s.at.trim().to_string();
}

/// Why an enabled schedule cannot run; an off one is kept as it is, half filled in or not.
pub fn check(s: &Schedule) -> Result<()> {
    if !s.enabled {
        return Ok(());
    }
    match s.kind {
        ScheduleKind::Once => {
            if parse_at(&s.at).is_none() {
                bail!("a one-time schedule needs a date and time (YYYY-MM-DDTHH:MM)");
            }
        }
        ScheduleKind::Interval => {
            if s.every_minutes == 0 || s.every_minutes > MAX_EVERY_MINUTES {
                bail!("a schedule's interval is 1 minute to 31 days");
            }
        }
        ScheduleKind::Daily | ScheduleKind::Weekly => {
            if s.times.is_empty() || s.times.len() > MAX_TIMES {
                bail!("a daily or weekly schedule needs 1 to {MAX_TIMES} times of day");
            }
            if let Some(bad) = s.times.iter().find(|t| parse_time(t).is_none()) {
                bail!("{bad:?} is not a time of day (HH:MM)");
            }
            if s.kind == ScheduleKind::Weekly && (s.days.is_empty() || s.days.iter().any(|d| !(1..=7).contains(d))) {
                bail!("a weekly schedule needs its days, 1 (Monday) to 7 (Sunday)");
            }
        }
    }
    Ok(())
}

/// A saved schedule, checked and bound: a changed rule moves to this computer and
/// counts from now; an unchanged one stays where it fires, unless it names no computer.
pub fn settle(old: Option<&Schedule>, new: &mut Option<Schedule>, here: (&str, &str), now: u64) -> Result<()> {
    let Some(s) = new.as_mut() else { return Ok(()) };
    normalize(s);
    check(s)?;
    match old {
        Some(o) if o.same_rule(s) && !s.device_id.is_empty() && !o.device_id.is_empty() => {
            s.device_id = o.device_id.clone();
            s.device_name = o.device_name.clone();
            s.since = o.since;
        }
        Some(o) if o.same_rule(s) => {
            (s.device_id, s.device_name) = (here.0.to_string(), here.1.to_string());
            s.since = if o.since == 0 { now } else { o.since };
        }
        _ => {
            (s.device_id, s.device_name) = (here.0.to_string(), here.1.to_string());
            s.since = now;
        }
    }
    Ok(())
}

/// A local wall-clock time as an instant: a time the clock skips runs when it
/// jumps, a time it repeats runs at its first pass.
fn resolve<Tz: TimeZone>(tz: &Tz, local: NaiveDateTime) -> Option<DateTime<Utc>> {
    match tz.from_local_datetime(&local) {
        LocalResult::Single(t) => Some(t.with_timezone(&Utc)),
        LocalResult::Ambiguous(a, b) => Some(a.with_timezone(&Utc).min(b.with_timezone(&Utc))),
        LocalResult::None => (1..=180)
            .find_map(|m| tz.from_local_datetime(&(local + Duration::minutes(m))).earliest())
            .map(|t| t.with_timezone(&Utc)),
    }
}

/// The first time the schedule is due strictly after `after`, in zone `tz`.
pub fn next_after<Tz: TimeZone>(s: &Schedule, after: DateTime<Utc>, tz: &Tz) -> Option<DateTime<Utc>> {
    match s.kind {
        ScheduleKind::Once => parse_at(&s.at).and_then(|at| resolve(tz, at)).filter(|t| *t > after),
        ScheduleKind::Interval => {
            let step = i64::from(s.every_minutes.clamp(1, MAX_EVERY_MINUTES)) * 60;
            let since = i64::try_from(s.since).ok()?;
            let k = if after.timestamp() < since { 1 } else { (after.timestamp() - since) / step + 1 };
            DateTime::from_timestamp(since + k * step, 0)
        }
        ScheduleKind::Daily | ScheduleKind::Weekly => {
            let mut times: Vec<NaiveTime> = s.times.iter().filter_map(|t| parse_time(t)).collect();
            times.sort();
            let on = |d: u32| s.kind == ScheduleKind::Daily || s.days.iter().any(|x| u32::from(*x) == d);
            let first = after.with_timezone(tz).date_naive();
            // Nine days: a whole week ahead from either side of a DST shift.
            (0..9).filter_map(|i| first.checked_add_signed(Duration::days(i))).filter(|d| on(d.weekday().number_from_monday())).find_map(|day| {
                times.iter().filter_map(|t| resolve(tz, day.and_time(*t))).find(|at| *at > after)
            })
        }
    }
}

/// The last time due at or before `now`, starting from one already due at `from`.
fn latest_due<Tz: TimeZone>(s: &Schedule, from: DateTime<Utc>, now: DateTime<Utc>, tz: &Tz) -> DateTime<Utc> {
    if s.kind == ScheduleKind::Interval {
        let step = i64::from(s.every_minutes.clamp(1, MAX_EVERY_MINUTES)) * 60;
        let behind = (now.timestamp() - from.timestamp()).max(0) / step;
        return DateTime::from_timestamp(from.timestamp() + behind * step, 0).unwrap_or(from);
    }
    let mut at = from;
    for _ in 0..10_000 {
        match next_after(s, at, tz) {
            Some(n) if n <= now => at = n,
            _ => break,
        }
    }
    at
}

/// What the timer does with a run that came due.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Start,
    /// Found too late: the computer slept or the launcher was busy.
    Missed,
    /// The project's previous run is still going.
    Busy,
}

pub fn verdict(due: i64, now: i64, busy: bool) -> Verdict {
    if now - due > LATE_S {
        Verdict::Missed
    } else if busy {
        Verdict::Busy
    } else {
        Verdict::Start
    }
}

/// A schedule the timer is waiting on, and the time it waits for.
#[derive(Debug, Clone)]
pub struct Armed {
    rule: Schedule,
    due: Option<DateTime<Utc>>,
}

/// One look at the clock. A schedule first seen, or changed, is armed from now and
/// never fires for a time already past; one that came due gets its verdict once.
pub fn look<Tz: TimeZone>(
    armed: &mut HashMap<String, Armed>,
    live: &[(String, Schedule)],
    now: DateTime<Utc>,
    tz: &Tz,
    busy: impl Fn(&str) -> bool,
) -> Vec<(String, DateTime<Utc>, Verdict)> {
    armed.retain(|id, _| live.iter().any(|(l, _)| l == id));
    let mut out = Vec::new();
    for (id, s) in live {
        if let Some(a) = armed.get(id).filter(|a| a.rule.same_rule(s) && a.rule.since == s.since) {
            match a.due {
                Some(due) if due <= now => {
                    let due = latest_due(s, due, now, tz);
                    out.push((id.clone(), due, verdict(due.timestamp(), now.timestamp(), busy(id))));
                }
                _ => continue,
            }
        }
        armed.insert(id.clone(), Armed { rule: s.clone(), due: next_after(s, now, tz) });
    }
    out
}

/// The earliest time any armed schedule waits for.
pub fn soonest(armed: &HashMap<String, Armed>) -> Option<DateTime<Utc>> {
    armed.values().filter_map(|a| a.due).min()
}

/// The projects whose schedule fires on this computer.
pub fn live_here(projects: &[Project], device: &str) -> Vec<(String, Schedule)> {
    projects
        .iter()
        .filter_map(|p| p.schedule.as_ref().map(|s| (p, s)))
        .filter(|(_, s)| s.enabled && !device.is_empty() && s.device_id == device && check(s).is_ok())
        .map(|(p, s)| (p.id.clone(), s.clone()))
        .collect()
}

// ---- what the timer did, kept on this computer ----

/// How the last scheduled run of a project went.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Last {
    /// Unix seconds it was due.
    pub due: u64,
    /// Unix seconds the timer acted, or the run ended.
    pub at: u64,
    /// running | finished | failed | stopped | skipped | missed | refused
    pub result: String,
    #[serde(default)]
    pub note: String,
}

/// A project's schedule as the window and the local API show it.
#[derive(Debug, Clone, Serialize)]
pub struct View {
    pub project_id: String,
    pub enabled: bool,
    /// It fires on this computer.
    pub here: bool,
    /// The computer it fires on; empty when it names none yet.
    pub device_name: String,
    /// Unix seconds; None when off, on another computer, or nothing is ahead.
    pub next_at: Option<u64>,
    pub last: Option<Last>,
}

pub fn views<Tz: TimeZone>(projects: &[Project], device: &str, lasts: &Lasts, now: DateTime<Utc>, tz: &Tz) -> Vec<View> {
    projects
        .iter()
        .filter_map(|p| p.schedule.as_ref().map(|s| (p, s)))
        .map(|(p, s)| {
            let here = !device.is_empty() && s.device_id == device;
            let next_at = (s.enabled && here && check(s).is_ok())
                .then(|| next_after(s, now, tz))
                .flatten()
                .and_then(|t| u64::try_from(t.timestamp()).ok());
            View {
                project_id: p.id.clone(),
                enabled: s.enabled,
                here,
                device_name: s.device_name.clone(),
                next_at,
                last: lasts.get(&p.id).cloned(),
            }
        })
        .collect()
}

/// The next run of a schedule not saved yet, as if saved now.
pub fn preview(mut s: Schedule) -> Option<u64> {
    normalize(&mut s);
    check(&Schedule { enabled: true, ..s.clone() }).ok()?;
    let now = Utc::now();
    s.since = u64::try_from(now.timestamp()).ok()?;
    next_after(&s, now, &chrono::Local).and_then(|t| u64::try_from(t.timestamp()).ok())
}

fn unix_now() -> u64 {
    u64::try_from(Utc::now().timestamp()).unwrap_or(0)
}

/// The schedule as saved now: checked, and bound to the computer it fires on.
pub fn settle_for_save(old: Option<&Schedule>, new: &mut Option<Schedule>) -> Result<()> {
    let (id, name) = (crate::team::device_id(), crate::team::device_name());
    settle(old, new, (&id, &name), unix_now())
}

type Lasts = HashMap<String, Last>;

fn lasts() -> &'static std::sync::Mutex<Option<Lasts>> {
    static L: std::sync::OnceLock<std::sync::Mutex<Option<Lasts>>> = std::sync::OnceLock::new();
    L.get_or_init(|| std::sync::Mutex::new(None))
}

fn lasts_path() -> Option<std::path::PathBuf> {
    crate::store::local_root().ok().map(|r| r.join("automation-schedule.json"))
}

/// The kept records under their lock, read from disk the first time.
fn with_lasts<R>(f: impl FnOnce(&mut Lasts) -> R) -> R {
    let mut g = lasts().lock().unwrap_or_else(|e| e.into_inner());
    let all = g.get_or_insert_with(|| {
        lasts_path()
            .and_then(|p| std::fs::read(p).ok())
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    });
    f(all)
}

/// Read again from disk next time: each test has its own root.
#[cfg(test)]
fn forget_kept() {
    *lasts().lock().unwrap_or_else(|e| e.into_inner()) = None;
}

/// Every project's last scheduled run, as kept on this computer.
pub fn last_runs() -> Lasts {
    with_lasts(|all| all.clone())
}

fn keep(id: &str, f: impl FnOnce(&mut Lasts)) {
    with_lasts(|all| {
        f(all);
        // The newest 500: a project deleted long ago does not stay for ever.
        if all.len() > 500 {
            let mut by_age: Vec<(String, u64)> = all.iter().map(|(k, v)| (k.clone(), v.at)).collect();
            by_age.sort_by_key(|(_, at)| std::cmp::Reverse(*at));
            let kept: std::collections::HashSet<String> = by_age.into_iter().take(500).map(|(k, _)| k).collect();
            all.retain(|k, _| kept.contains(k) || k == id);
        }
        if let Some(p) = lasts_path() {
            let tmp = p.with_extension("json.tmp");
            if serde_json::to_vec_pretty(&*all).ok().is_some_and(|b| std::fs::write(&tmp, b).is_ok()) {
                let _ = std::fs::rename(&tmp, &p);
            }
        }
    });
}

/// What the timer did with the project's run due at `due`.
pub fn record(id: &str, due: DateTime<Utc>, result: &str, note: &str) {
    let last = Last { due: u64::try_from(due.timestamp()).unwrap_or(0), at: unix_now(), result: result.into(), note: note.into() };
    keep(id, |all| {
        all.insert(id.to_string(), last);
    });
}

/// A scheduled run ended: how, in place of "running".
pub fn ended(id: &str, outcome: &str, note: &str) {
    keep(id, |all| {
        if let Some(l) = all.get_mut(id).filter(|l| l.result == "running") {
            (l.result, l.note, l.at) = (outcome.to_string(), note.to_string(), unix_now());
        }
    });
    crate::notify_event("automation:schedule", serde_json::json!(id));
}

/// At start: a run kept as going was cut short when the launcher last closed.
pub fn close_left_running() {
    let left: Vec<String> = with_lasts(|all| all.iter().filter(|(_, l)| l.result == "running").map(|(k, _)| k.clone()).collect());
    for id in left {
        ended(&id, "stopped", "");
    }
}

/// The local time a run was due, for a log line.
pub fn local_text(due: DateTime<Utc>) -> String {
    due.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M").to_string()
}

// ---- the timer ----

fn wakes() -> &'static tokio::sync::Notify {
    static N: std::sync::OnceLock<tokio::sync::Notify> = std::sync::OnceLock::new();
    N.get_or_init(tokio::sync::Notify::new)
}

/// A schedule, a project or the space changed: the timer looks again now.
pub fn wake() {
    wakes().notify_one();
}

/// The longest the timer sleeps: a wall-clock check after the computer wakes or its clock moves.
#[cfg(feature = "automation")]
const TICK: std::time::Duration = std::time::Duration::from_secs(60);

/// Whether a run may start in the space in use: in a team, with its permission held and the team seen.
#[cfg(feature = "automation")]
fn may_run_here() -> std::result::Result<(), String> {
    let t = crate::space::Ticket::now();
    let Some(team) = t.team() else { return Ok(()) };
    if !crate::space::perm::usable(team) {
        return Err(crate::space::perm::no_permission().to_string());
    }
    if !crate::space::perm::allows(team, team_model::Action::See, &team_model::Target::team()) {
        return Err("not allowed in this team: runs need See on the team".into());
    }
    Ok(())
}

#[cfg(feature = "automation")]
async fn act(id: &str, name: &str, due: DateTime<Utc>, v: Verdict) {
    let when = local_text(due);
    match v {
        Verdict::Missed => {
            record(id, due, "missed", "");
            eprintln!("[launcher] schedule: \"{name}\" was due at {when}; found late, skipped");
        }
        Verdict::Busy => {
            crate::runner::note(id, format!("the scheduled run at {when} was skipped: this run is still going"));
            record(id, due, "skipped", "the previous run was still going");
        }
        Verdict::Start => {
            let started = match may_run_here() {
                Ok(()) => crate::runner::start_scheduled(id, &when).await.map_err(|e| e.to_string()),
                Err(why) => Err(why),
            };
            match started {
                Ok(()) => record(id, due, "running", ""),
                Err(why) => {
                    eprintln!("[launcher] schedule: \"{name}\" at {when} did not start: {why}");
                    record(id, due, "refused", &why);
                }
            }
        }
    }
    crate::notify_event("automation:schedule", serde_json::json!(id));
}

/// The one timer: sleeps until the soonest due time (a minute at most), or until woken.
#[cfg(feature = "automation")]
pub fn start() {
    // Made now if missing: making it later moves the space's edition under a save in flight.
    let _ = crate::team::device_id();
    tauri::async_runtime::spawn(async {
        close_left_running();
        crate::space::ready().await;
        let mut armed: HashMap<String, Armed> = HashMap::new();
        loop {
            let projects = crate::space::automation::list().unwrap_or_default();
            let live = live_here(&projects, &crate::team::device_id());
            let busy = |id: &str| crate::runner::status(id).is_some_and(|s| s.running);
            for (id, due, v) in look(&mut armed, &live, Utc::now(), &chrono::Local, busy) {
                let name = projects.iter().find(|p| p.id == id).map(|p| p.name.as_str()).unwrap_or("");
                act(&id, name, due, v).await;
            }
            let wait = soonest(&armed)
                .and_then(|d| (d - Utc::now()).to_std().ok())
                .map_or(TICK, |w| w.min(TICK))
                .max(std::time::Duration::from_millis(20));
            tokio::select! {
                _ = tokio::time::sleep(wait) => {}
                _ = wakes().notified() => {}
            }
        }
    });
}

#[cfg(test)]
mod tests;
