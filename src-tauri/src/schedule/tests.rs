use super::*;
use chrono::{FixedOffset, NaiveDate, Weekday};

/// Central European time with the EU rule: +1, and +2 from the last Sunday of
/// March to the last Sunday of October, switching at 01:00 UTC.
#[derive(Clone, Copy, Debug)]
struct Berlin;

fn last_sunday(year: i32, month: u32) -> NaiveDate {
    (22..=31).rev().filter_map(|d| NaiveDate::from_ymd_opt(year, month, d)).find(|d| d.weekday() == Weekday::Sun).unwrap()
}

impl TimeZone for Berlin {
    type Offset = FixedOffset;
    fn from_offset(_: &FixedOffset) -> Self {
        Berlin
    }
    fn offset_from_local_date(&self, local: &NaiveDate) -> LocalResult<FixedOffset> {
        self.offset_from_local_datetime(&local.and_hms_opt(12, 0, 0).unwrap())
    }
    fn offset_from_local_datetime(&self, local: &NaiveDateTime) -> LocalResult<FixedOffset> {
        let fits: Vec<FixedOffset> = [2, 1]
            .into_iter()
            .map(|h| FixedOffset::east_opt(h * 3600).unwrap())
            .filter(|o| self.offset_from_utc_datetime(&(*local - Duration::seconds(i64::from(o.local_minus_utc())))) == *o)
            .collect();
        match fits.as_slice() {
            [one] => LocalResult::Single(*one),
            [a, b] => LocalResult::Ambiguous(*a, *b),
            _ => LocalResult::None,
        }
    }
    fn offset_from_utc_date(&self, utc: &NaiveDate) -> FixedOffset {
        self.offset_from_utc_datetime(&utc.and_hms_opt(0, 0, 0).unwrap())
    }
    fn offset_from_utc_datetime(&self, utc: &NaiveDateTime) -> FixedOffset {
        let y = utc.year();
        let on = last_sunday(y, 3).and_hms_opt(1, 0, 0).unwrap();
        let off = last_sunday(y, 10).and_hms_opt(1, 0, 0).unwrap();
        FixedOffset::east_opt(if *utc >= on && *utc < off { 7200 } else { 3600 }).unwrap()
    }
}

fn utc(s: &str) -> DateTime<Utc> {
    NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M").unwrap().and_utc()
}

fn daily(times: &[&str]) -> Schedule {
    Schedule { enabled: true, kind: ScheduleKind::Daily, times: times.iter().map(|t| t.to_string()).collect(), ..Default::default() }
}

fn weekly(days: &[u8], times: &[&str]) -> Schedule {
    Schedule { kind: ScheduleKind::Weekly, days: days.to_vec(), ..daily(times) }
}

fn every(minutes: u32, since: DateTime<Utc>) -> Schedule {
    Schedule { enabled: true, kind: ScheduleKind::Interval, every_minutes: minutes, since: since.timestamp() as u64, ..Default::default() }
}

fn once(at: &str) -> Schedule {
    Schedule { enabled: true, kind: ScheduleKind::Once, at: at.into(), ..Default::default() }
}

fn next(s: &Schedule, after: &str) -> Option<DateTime<Utc>> {
    next_after(s, utc(after), &Berlin)
}

#[test]
fn the_test_zone_switches_where_the_eu_does() {
    assert_eq!(last_sunday(2026, 3), NaiveDate::from_ymd_opt(2026, 3, 29).unwrap());
    assert_eq!(last_sunday(2026, 10), NaiveDate::from_ymd_opt(2026, 10, 25).unwrap());
    let gap = NaiveDate::from_ymd_opt(2026, 3, 29).unwrap().and_hms_opt(2, 30, 0).unwrap();
    assert_eq!(Berlin.from_local_datetime(&gap), LocalResult::None);
    let fold = NaiveDate::from_ymd_opt(2026, 10, 25).unwrap().and_hms_opt(2, 30, 0).unwrap();
    assert!(matches!(Berlin.from_local_datetime(&fold), LocalResult::Ambiguous(..)));
}

#[test]
fn daily_runs_at_the_local_time_and_only_after_the_moment_asked() {
    let s = daily(&["09:00"]);
    // 08:00 local in winter is 07:00 UTC; 09:00 local is 08:00 UTC.
    assert_eq!(next(&s, "2026-12-05 07:00"), Some(utc("2026-12-05 08:00")));
    assert_eq!(next(&s, "2026-12-05 08:00"), Some(utc("2026-12-06 08:00")), "strictly after");
    let two = daily(&["18:00", "09:00"]);
    assert_eq!(next(&two, "2026-12-05 08:30"), Some(utc("2026-12-05 17:00")));
    assert_eq!(next(&two, "2026-12-05 17:00"), Some(utc("2026-12-06 08:00")));
}

#[test]
fn weekdays_are_the_local_ones() {
    // Mon, Wed, Fri at 10:00; 2026-12-04 is a Friday.
    let s = weekly(&[1, 3, 5], &["10:00"]);
    assert_eq!(next(&s, "2026-12-04 08:00"), Some(utc("2026-12-04 09:00")));
    assert_eq!(next(&s, "2026-12-04 10:00"), Some(utc("2026-12-07 09:00")), "Friday done: Monday");
    // Monday 00:30 local is still Sunday in UTC.
    let monday = weekly(&[1], &["00:30"]);
    assert_eq!(next(&monday, "2026-12-06 12:00"), Some(utc("2026-12-06 23:30")));
    // Sunday only, asked on a Monday: six days on.
    let sunday = weekly(&[7], &["12:00"]);
    assert_eq!(next(&sunday, "2026-12-07 12:00"), Some(utc("2026-12-13 11:00")));
}

#[test]
fn a_time_the_clock_skips_runs_once_when_it_jumps() {
    let s = daily(&["02:30"]);
    assert_eq!(next(&s, "2026-03-28 00:00"), Some(utc("2026-03-28 01:30")), "02:30 CET");
    // 02:30 does not exist on 29 March: 03:00 CEST, the moment of the jump.
    assert_eq!(next(&s, "2026-03-28 01:30"), Some(utc("2026-03-29 01:00")));
    assert_eq!(next(&s, "2026-03-29 01:00"), Some(utc("2026-03-30 00:30")), "02:30 CEST");
    // Two times inside the gap are one run, not two at the same instant.
    let two = daily(&["02:15", "02:45"]);
    assert_eq!(next(&two, "2026-03-28 23:00"), Some(utc("2026-03-29 01:00")));
    assert_eq!(next(&two, "2026-03-29 01:00"), Some(utc("2026-03-30 00:15")));
    assert_eq!(next(&once("2026-03-29T02:30"), "2026-03-01 00:00"), Some(utc("2026-03-29 01:00")));
}

#[test]
fn a_time_the_clock_repeats_runs_once_at_its_first_pass() {
    let s = daily(&["02:30"]);
    assert_eq!(next(&s, "2026-10-24 23:00"), Some(utc("2026-10-25 00:30")), "02:30 CEST");
    // The second 02:30 (CET, 01:30 UTC) is not another run.
    assert_eq!(next(&s, "2026-10-25 00:30"), Some(utc("2026-10-26 01:30")));
}

#[test]
fn the_wall_clock_holds_across_a_change_and_an_interval_does_not_bend() {
    let s = daily(&["09:00"]);
    assert_eq!(next(&s, "2026-03-28 09:00"), Some(utc("2026-03-29 07:00")), "09:00 CEST");
    assert_eq!(next(&s, "2026-10-24 09:00"), Some(utc("2026-10-25 08:00")), "09:00 CET");
    // Every 90 minutes is 5400 s apart through the 01:00 UTC switch.
    let since = utc("2026-03-28 23:00");
    let i = every(90, since);
    assert_eq!(next_after(&i, since, &Berlin), Some(utc("2026-03-29 00:30")));
    assert_eq!(next_after(&i, utc("2026-03-29 00:30"), &Berlin), Some(utc("2026-03-29 02:00")));
    assert_eq!(next_after(&i, utc("2026-03-29 01:59"), &Berlin), Some(utc("2026-03-29 02:00")));
    // Asked before it starts counting: one step after `since`.
    assert_eq!(next_after(&i, utc("2026-03-01 00:00"), &Berlin), Some(utc("2026-03-29 00:30")));
}

#[test]
fn once_is_due_until_it_has_passed() {
    let s = once("2026-12-24T09:30");
    assert_eq!(next(&s, "2026-12-05 12:00"), Some(utc("2026-12-24 08:30")));
    assert_eq!(next(&s, "2026-12-24 08:30"), None);
    assert_eq!(next(&s, "2026-12-25 00:00"), None);
    assert_eq!(next(&once("not a date"), "2026-12-05 12:00"), None);
}

#[test]
fn an_enabled_schedule_must_be_complete_and_an_off_one_need_not_be() {
    assert!(check(&Schedule { enabled: false, kind: ScheduleKind::Weekly, ..Default::default() }).is_ok());
    assert!(check(&once("2026-12-24 09:30")).is_err(), "needs the T");
    assert!(check(&once("2026-12-24T09:30")).is_ok());
    assert!(check(&every(0, utc("2026-01-01 00:00"))).is_err());
    assert!(check(&every(MAX_EVERY_MINUTES + 1, utc("2026-01-01 00:00"))).is_err());
    assert!(check(&every(MAX_EVERY_MINUTES, utc("2026-01-01 00:00"))).is_ok());
    assert!(check(&daily(&[])).is_err());
    assert!(check(&daily(&["25:00"])).is_err());
    assert!(check(&daily(&["9:5"])).is_err());
    assert!(check(&daily(&["9:05", "23:59"])).is_ok());
    assert!(check(&weekly(&[], &["09:00"])).is_err());
    assert!(check(&weekly(&[0], &["09:00"])).is_err());
    assert!(check(&weekly(&[8], &["09:00"])).is_err());
    assert!(check(&weekly(&[1, 7], &["09:00"])).is_ok());
}

const HERE: (&str, &str) = ("dev-here", "This Mac");

fn held_by(s: Schedule, device: &str, since: u64) -> Schedule {
    Schedule { device_id: device.into(), device_name: format!("{device} name"), since, ..s }
}

#[test]
fn a_changed_rule_moves_to_this_computer_and_an_unchanged_one_stays() {
    let old = held_by(daily(&["09:00"]), "dev-a", 100);

    // A save that leaves the rule alone (the editor's round trip) keeps the computer.
    let mut same = Some(old.clone());
    settle(Some(&old), &mut same, HERE, 500).unwrap();
    assert_eq!(same.as_ref().unwrap().device_id, "dev-a");
    assert_eq!(same.as_ref().unwrap().since, 100);

    // A client cannot point it at a third computer.
    let mut other = Some(Schedule { device_id: "dev-z".into(), ..old.clone() });
    settle(Some(&old), &mut other, HERE, 500).unwrap();
    assert_eq!(other.unwrap().device_id, "dev-a");

    // No computer named: this one, still counting from where it did.
    let mut move_here = Some(Schedule { device_id: String::new(), ..old.clone() });
    settle(Some(&old), &mut move_here, HERE, 500).unwrap();
    let moved = move_here.unwrap();
    assert_eq!((moved.device_id.as_str(), moved.device_name.as_str(), moved.since), ("dev-here", "This Mac", 100));

    // A new time is a new rule: here, from now.
    let mut changed = Some(Schedule { times: vec!["10:00".into()], ..old.clone() });
    settle(Some(&old), &mut changed, HERE, 500).unwrap();
    let changed = changed.unwrap();
    assert_eq!((changed.device_id.as_str(), changed.since), ("dev-here", 500));

    // Turning it off is a change too, and an off one is kept half filled in.
    let mut off = Some(Schedule { enabled: false, times: Vec::new(), ..old.clone() });
    settle(Some(&old), &mut off, HERE, 500).unwrap();
    assert_eq!(off.unwrap().device_id, "dev-here");

    // A first schedule, and none at all.
    let mut first = Some(daily(&["18:00", "9:00", "09:00"]));
    settle(None, &mut first, HERE, 700).unwrap();
    let first = first.unwrap();
    assert_eq!(first.times, vec!["09:00", "18:00"], "sorted, once each");
    assert_eq!((first.device_id.as_str(), first.since), ("dev-here", 700));
    let mut none = None;
    settle(Some(&old), &mut none, HERE, 700).unwrap();
    assert!(none.is_none());

    // An enabled schedule that cannot run is refused.
    let mut broken = Some(daily(&["noon"]));
    assert!(settle(None, &mut broken, HERE, 700).is_err());
}

#[test]
fn a_parked_schedule_keeps_its_rule_but_is_off_and_nowhere() {
    let p = held_by(weekly(&[1], &["09:00"]), "dev-a", 100).parked();
    assert!(!p.enabled);
    assert!(p.device_id.is_empty() && p.device_name.is_empty());
    assert_eq!((p.kind, p.days.clone(), p.times.clone()), (ScheduleKind::Weekly, vec![1], vec!["09:00".to_string()]));
}

#[test]
fn verdicts() {
    assert_eq!(verdict(1000, 1000, false), Verdict::Start);
    assert_eq!(verdict(1000, 1000 + LATE_S, false), Verdict::Start);
    assert_eq!(verdict(1000, 1001 + LATE_S, false), Verdict::Missed, "late beats busy");
    assert_eq!(verdict(1000, 1001 + LATE_S, true), Verdict::Missed);
    assert_eq!(verdict(1000, 1010, true), Verdict::Busy);
}

fn look_at(armed: &mut HashMap<String, Armed>, live: &[(String, Schedule)], at: &str, busy: bool) -> Vec<(String, DateTime<Utc>, Verdict)> {
    look(armed, live, utc(at), &Berlin, |_| busy)
}

#[test]
fn the_timer_never_catches_up_and_fires_each_time_once() {
    let live = vec![("p".to_string(), daily(&["09:00"]))];
    let mut armed = HashMap::new();
    // The launcher opens at 08:01 UTC, a minute after 09:00 local: nothing runs for it.
    assert!(look_at(&mut armed, &live, "2026-12-05 08:01", false).is_empty());
    assert_eq!(soonest(&armed), Some(utc("2026-12-06 08:00")));
    // Nothing before its time, once at it, and not again a moment later.
    assert!(look_at(&mut armed, &live, "2026-12-06 07:59", false).is_empty());
    assert_eq!(look_at(&mut armed, &live, "2026-12-06 08:00", false), vec![("p".to_string(), utc("2026-12-06 08:00"), Verdict::Start)]);
    assert!(look_at(&mut armed, &live, "2026-12-06 08:01", false).is_empty());
    assert_eq!(soonest(&armed), Some(utc("2026-12-07 08:00")));
}

#[test]
fn the_timer_skips_a_busy_project_and_a_time_found_late() {
    let live = vec![("p".to_string(), daily(&["09:00"]))];
    let mut armed = HashMap::new();
    look_at(&mut armed, &live, "2026-12-05 12:00", false);
    assert_eq!(look_at(&mut armed, &live, "2026-12-06 08:02", true), vec![("p".to_string(), utc("2026-12-06 08:00"), Verdict::Busy)]);
    // Asleep through the next one: found at noon, it is skipped, and the day after is next.
    assert_eq!(look_at(&mut armed, &live, "2026-12-07 11:00", false), vec![("p".to_string(), utc("2026-12-07 08:00"), Verdict::Missed)]);
    assert_eq!(soonest(&armed), Some(utc("2026-12-08 08:00")));
}

#[test]
fn after_a_long_sleep_an_interval_runs_its_latest_time_once() {
    let since = utc("2026-12-05 08:00");
    let live = vec![("p".to_string(), every(1, since))];
    let mut armed = HashMap::new();
    look_at(&mut armed, &live, "2026-12-05 08:00", false);
    let acts = look(&mut armed, &live, utc("2026-12-05 10:00") + Duration::seconds(30), &Berlin, |_| false);
    assert_eq!(acts, vec![("p".to_string(), utc("2026-12-05 10:00"), Verdict::Start)]);
    assert_eq!(soonest(&armed), Some(utc("2026-12-05 10:01")));
}

#[test]
fn an_edited_or_removed_schedule_is_armed_again_from_now() {
    let mut armed = HashMap::new();
    look_at(&mut armed, &[("p".to_string(), daily(&["09:00"]))], "2026-12-05 07:00", false);
    // Changed at 08:30 UTC to 09:15 local, already past: tomorrow, no run for today's.
    let edited = vec![("p".to_string(), daily(&["09:15"]))];
    assert!(look_at(&mut armed, &edited, "2026-12-05 08:30", false).is_empty());
    assert_eq!(soonest(&armed), Some(utc("2026-12-06 08:15")));
    // Turned off and on again (a new `since`): armed again, not fired.
    let again = vec![("p".to_string(), Schedule { since: 42, ..daily(&["09:15"]) })];
    assert!(look_at(&mut armed, &again, "2026-12-06 08:20", false).is_empty());
    assert_eq!(soonest(&armed), Some(utc("2026-12-07 08:15")));
    // Gone from the list: forgotten.
    assert!(look_at(&mut armed, &[], "2026-12-07 08:15", false).is_empty());
    assert!(armed.is_empty());
    // A one-time schedule in the past arms to nothing and waits for nothing.
    look_at(&mut armed, &[("o".to_string(), once("2026-01-01T00:00"))], "2026-12-07 08:15", false);
    assert_eq!(soonest(&armed), None);
}

fn project(id: &str, schedule: Option<Schedule>) -> Project {
    let mut p: Project = serde_json::from_value(serde_json::json!({ "id": id, "name": id, "created_at": 0, "updated_at": 0 })).unwrap();
    p.schedule = schedule;
    p
}

#[test]
fn only_an_enabled_schedule_held_here_fires_and_shows_a_next_run() {
    let projects = vec![
        project("mine", Some(held_by(daily(&["09:00"]), "dev-here", 1))),
        project("theirs", Some(held_by(daily(&["09:00"]), "dev-a", 1))),
        project("off", Some(Schedule { enabled: false, ..held_by(daily(&["09:00"]), "dev-here", 1) })),
        project("none", None),
    ];
    let live: Vec<String> = live_here(&projects, "dev-here").into_iter().map(|(id, _)| id).collect();
    assert_eq!(live, vec!["mine"]);
    assert!(live_here(&projects, "").is_empty(), "no device id: nothing fires");

    let mut lasts = HashMap::new();
    lasts.insert("theirs".to_string(), Last { due: 1, at: 2, result: "finished".into(), note: String::new() });
    let v = views(&projects, "dev-here", &lasts, utc("2026-12-05 07:00"), &Berlin);
    assert_eq!(v.len(), 3, "a project without a schedule has no view");
    let by = |id: &str| v.iter().find(|x| x.project_id == id).unwrap();
    assert_eq!(by("mine").next_at, Some(utc("2026-12-05 08:00").timestamp() as u64));
    assert!(by("mine").here);
    assert_eq!((by("theirs").here, by("theirs").next_at), (false, None));
    assert_eq!(by("theirs").device_name, "dev-a name");
    assert_eq!(by("theirs").last.as_ref().unwrap().result, "finished");
    assert_eq!((by("off").enabled, by("off").next_at), (false, None));
}

#[test]
fn a_scheduled_run_is_recorded_and_its_end_replaces_running() {
    let _root = crate::store::test_root("schedule-lasts");
    forget_kept();
    record("p", utc("2026-12-05 08:00"), "running", "");
    record("q", utc("2026-12-05 08:00"), "skipped", "the previous run was still going");
    ended("p", "failed", "");
    // An end with no scheduled run going leaves the record as it is.
    ended("q", "finished", "");
    record("r", utc("2026-12-05 08:00"), "running", "");
    // The launcher closed while "r" ran: at the next start it reads as stopped.
    close_left_running();
    forget_kept();
    let kept = last_runs();
    assert_eq!(kept["r"].result, "stopped");
    assert_eq!(kept["p"].result, "failed");
    assert_eq!(kept["p"].due, utc("2026-12-05 08:00").timestamp() as u64);
    assert_eq!(kept["q"].result, "skipped");
    forget_kept();
}

/// The timer's own path for a due run, end to end without a browser: started
/// as scheduled, marked so, and its end kept on this computer.
#[cfg(feature = "automation")]
#[tokio::test]
async fn a_due_run_starts_marked_as_scheduled_and_its_end_is_kept() {
    // Tests that raise the "profiles are being moved" flag take the same lock.
    let _serial = crate::migrate::serial();
    let _root = crate::store::test_root("schedule-act");
    forget_kept();
    let mut p = project("sched-act", Some(held_by(daily(&["09:00"]), "dev-here", 1)));
    p.blocks = serde_json::from_value(serde_json::json!([
        { "id": "s1", "kind": "var.set", "params": { "name": "x", "value": "1" } }
    ]))
    .unwrap();
    // The device id is made (and the space's edition moved) once, at start, before any write is asked.
    let _ = crate::team::device_id();
    let t = crate::space::Ticket::now();
    crate::space::automation::save(crate::space::Door("automation_save"), &t, p).await.unwrap();

    let due = Utc::now();
    act("sched-act", "Nightly", due, Verdict::Start).await;
    let mut state = None;
    for _ in 0..200 {
        state = crate::runner::status("sched-act").filter(|s| !s.running);
        if state.is_some() && last_runs().get("sched-act").is_some_and(|l| l.result != "running") {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let state = state.expect("the run ended");
    assert_eq!(state.trigger, "schedule");
    assert!(state.log.iter().any(|l| l.contains("on schedule (due")), "{:?}", state.log);
    let kept = last_runs()["sched-act"].clone();
    assert_eq!((kept.result.as_str(), kept.due), ("finished", due.timestamp() as u64));

    // A run found too late is kept as missed, and nothing starts.
    act("sched-act", "Nightly", due - Duration::hours(3), Verdict::Missed).await;
    assert_eq!(last_runs()["sched-act"].result, "missed");
    forget_kept();
}
