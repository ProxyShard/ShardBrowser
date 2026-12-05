//! A live check of tabs in automation against a real engine, by hand:
//!
//! ```text
//! SHARDX_ENGINE=/path/to/ShardX.app cargo test --lib live_tabs -- --ignored --nocapture
//! ```
//!
//! A project run follows a target=_blank click, waits for a window.open popup,
//! goes back to the first tab with its state intact, opens and closes tabs; then
//! the studio's session moves its screencast and request events with the tab.
//! Everything lives in a temporary root; the profile's browser is started and
//! stopped by the launcher's own code. `SHARDX_LIVE_FINGERPRINT` picks the
//! fingerprint, otherwise `profiles/examples/mac-m2-air13.json` above the engine.

use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const FP_ID: &str = "live-tabs";

/// One check and what was seen.
struct Checks(Vec<(String, bool, String)>);

impl Checks {
    fn check(&mut self, name: &str, ok: bool, seen: impl Into<String>) {
        let seen = seen.into();
        println!("[{}] {name}: {seen}", if ok { "ok" } else { "FAIL" });
        self.0.push((name.into(), ok, seen));
    }
}

/// The pages the run moves between.
fn page(path: &str) -> &'static str {
    match path {
        "/a" => concat!(
            "<!doctype html><title>Page A</title>",
            "<a id=blank href=/b target=_blank style='display:block;padding:20px'>open B</a>",
            "<button id=inc style='padding:20px' onclick='c.textContent=+c.textContent+1'>more</button> <span id=c>0</span>",
            "<button id=pop style='padding:20px' onclick=\"window.open('/popup','pop','width=520,height=420')\">popup</button>",
            "<input id=field style='padding:10px'>",
        ),
        "/b" => concat!(
            "<!doctype html><title>Page B</title><p id=who>bee</p><div class=spin></div>",
            "<style>.spin{width:40px;height:40px;background:red;animation:s 1s linear infinite}",
            "@keyframes s{to{transform:rotate(360deg)}}</style>",
        ),
        "/popup" => concat!(
            "<!doctype html><title>Popup</title><p id=who>popup</p>",
            "<button id=done style='padding:20px' onclick='window.close()'>done</button>",
        ),
        _ => "<!doctype html><title>Other</title><p id=who>other</p>",
    }
}

async fn site() -> u16 {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("a port for the site");
    let port = l.local_addr().expect("its address").port();
    tokio::spawn(async move {
        while let Ok((mut s, _)) = l.accept().await {
            tokio::spawn(async move {
                let mut buf = vec![0u8; 8192];
                let n = s.read(&mut buf).await.unwrap_or(0);
                let head = String::from_utf8_lossy(&buf[..n]).to_string();
                let path = head.split_whitespace().nth(1).unwrap_or("/").to_string();
                let body = page(&path);
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = s.write_all(resp.as_bytes()).await;
            });
        }
    });
    port
}

async fn setup(engine: &Path) -> String {
    let mut st = crate::settings_get().expect("settings");
    let bin = match engine.extension().is_some_and(|e| e == "app") {
        true => engine.join("Contents/MacOS/ShardX"),
        false => engine.to_path_buf(),
    };
    st.browser_path = Some(bin.display().to_string());
    crate::settings_save(st).expect("settings saved");
    let fp = std::env::var_os("SHARDX_LIVE_FINGERPRINT").map(PathBuf::from).unwrap_or_else(|| {
        engine
            .ancestors()
            .map(|a| a.join("profiles/examples/mac-m2-air13.json"))
            .find(|p| p.is_file())
            .expect("a fingerprint above the engine")
    });
    let text = std::fs::read_to_string(&fp).expect("the fingerprint");
    crate::fingerprints::import(&text, Some(FP_ID.into())).expect("imported");
    let mut m = crate::library_profile(FP_ID, None).expect("a profile");
    m.insert("name".into(), json!("Tabs"));
    let t = crate::ticket(Some(crate::team::space_epoch())).expect("a ticket");
    crate::save_profile_core(None, Value::Object(m), true, crate::space::Door("profile_save"), &t)
        .await
        .expect("saved")
        .id
}

fn step(kind: &str, params: Value) -> Value {
    json!({ "id": uuid::Uuid::new_v4().to_string(), "kind": kind, "params": params, "on_fail": "stop" })
}

/// A run of the graph the issue asked for, read back from its log.
async fn run(c: &mut Checks, profile: &str, port: u16) {
    let at = |p: &str| format!("http://127.0.0.1:{port}{p}");
    let mut blocks = vec![
        step("profile.use", json!({ "id": profile })),
        step("goto", json!({ "url": at("/a") })),
        step("click", json!({ "selector": "#inc" })),
        step("click", json!({ "selector": "#inc" })),
        step("click", json!({ "selector": "#inc" })),
        step("type", json!({ "selector": "#field", "text": "kept text" })),
        step("click", json!({ "selector": "#blank", "newTab": "follow" })),
        step("readText", json!({ "selector": "#who", "into": "who_b" })),
        step("log", json!({ "text": "CHECK followed={{who_b}}" })),
        step("tab.switch", json!({ "index": 1 })),
        step("readText", json!({ "selector": "#c", "into": "count" })),
        step("script.run", json!({ "source": "document.querySelector('#field').value", "into": "typed" })),
        step("log", json!({ "text": "CHECK back count={{count}} typed={{typed}}" })),
        step("click", json!({ "selector": "#pop" })),
        step("tab.wait", json!({ "url": "/popup", "timeout": 10 })),
        step("readText", json!({ "selector": "#who", "into": "who_p" })),
        step("log", json!({ "text": "CHECK popup={{who_p}}" })),
        step("click", json!({ "selector": "#done" })),
        step("wait", json!({ "seconds": 1.5 })),
        step("readText", json!({ "selector": "#c", "into": "count2" })),
        step("log", json!({ "text": "CHECK after_popup count={{count2}}" })),
        step("tab.open", json!({ "url": at("/intercepted") })),
        step("readText", json!({ "selector": "#x", "into": "fake" })),
        step("log", json!({ "text": "CHECK rule_in_new_tab={{fake}}" })),
        step("tab.close", json!({})),
        step("readText", json!({ "selector": "#c", "into": "count3" })),
        step("log", json!({ "text": "CHECK after_close count={{count3}}" })),
        step("tab.switch", json!({ "title": "page b" })),
        step("tab.close", json!({ "url": "/a" })),
        step("readText", json!({ "selector": "#who", "into": "who_last" })),
        step("log", json!({ "text": "CHECK last={{who_last}}" })),
    ];
    // Closing the only tab left is refused, and the run carries on past it.
    let mut last = step("tab.close", json!({}));
    last["on_fail"] = json!("next");
    blocks.push(last);
    blocks.push(step("log", json!({ "text": "CHECK end" })));
    for (i, b) in blocks.iter_mut().enumerate() {
        b["y"] = json!(i as f64 * 60.0);
    }

    let epoch = Some(crate::team::space_epoch());
    let mut project = crate::automation_create("Tabs".into(), epoch).await.expect("a project");
    project.blocks = serde_json::from_value(Value::Array(blocks)).expect("blocks");
    project.rules = vec![json!({
        "match": { "url": "*/intercepted*" },
        "action": {
            "type": "fulfill", "status": 200,
            "responseHeaders": [{ "name": "Content-Type", "value": "text/html" }],
            "responseBody": "<title>Fake</title><p id=x>faked</p>",
        },
    })];
    let project = crate::automation_save(project, epoch).await.expect("saved");
    crate::runner::start(&project.id).await.expect("the run starts");

    let t0 = Instant::now();
    let state = loop {
        tokio::time::sleep(Duration::from_millis(500)).await;
        let s = crate::runner::status(&project.id).expect("a status");
        if !s.running || t0.elapsed() > Duration::from_secs(240) {
            break s;
        }
    };
    let log = state.log.join("\n");
    println!("---- run log ----\n{log}\n-----------------");
    let has = |needle: &str| state.log.iter().any(|l| l.contains(needle));
    let worker = state.workers.first().map(|w| w.status.clone()).unwrap_or_default();
    c.check("run finished", worker == "done", format!("worker {worker}"));
    c.check("target=_blank click followed into the new tab", has("CHECK followed=bee"), "followed=bee");
    c.check("first tab kept its state", has("CHECK back count=3 typed=\"kept text\""), "count=3, typed text kept");
    c.check("window.open popup waited for", has("CHECK popup=popup"), "popup=popup");
    c.check(
        "a popup that closed itself hands back to its opener",
        has("CHECK after_popup count=3"),
        "count=3 after the popup closed",
    );
    c.check("project rules apply in a new tab", has("CHECK rule_in_new_tab=faked"), "faked");
    c.check("closing the current tab goes back to the one before", has("CHECK after_close count=3"), "count=3");
    c.check("switch by title, close a background tab by address", has("CHECK last=bee"), "last=bee");
    c.check(
        "the only tab is not closed",
        has("closing it would close the browser") && has("CHECK end"),
        "refused, run went on",
    );
}

/// The studio's session: its screencast and the request events move with the tab.
async fn studio(c: &mut Checks, profile: &str, port: u16) {
    let at = |p: &str| format!("http://127.0.0.1:{port}{p}");
    let b = crate::bus().await.expect("the bus");
    let out = crate::launch::launch_profile_synced(profile, true, false, None, b.port, &b.token)
        .await
        .expect("started");
    let ws = out.cdp.expect("a debugging port").web_socket_debugger_url;
    let frames = Arc::new(AtomicU64::new(0));
    let observed = Arc::new(AtomicU64::new(0));
    let tab_events = Arc::new(Mutex::new(Vec::<String>::new()));
    let created = Arc::new(Mutex::new(Vec::<Value>::new()));
    let (f, o, e, cr) = (frames.clone(), observed.clone(), tab_events.clone(), created.clone());
    crate::cdp::attach_with(
        profile.to_string(),
        ws,
        move |_| {
            f.fetch_add(1, Ordering::Relaxed);
        },
        |_, _| {},
        move |method, params| {
            if method == "Traffic.requestObserved" {
                o.fetch_add(1, Ordering::Relaxed);
            } else if method.starts_with("Target.") || method.starts_with("Shardx.") {
                if method == "Target.targetCreated" {
                    cr.lock().unwrap().push(params["targetInfo"].clone());
                }
                e.lock().unwrap().push(method);
            }
        },
    )
    .await
    .expect("attached");

    crate::cdp::page_call(profile, "Page.navigate", json!({ "url": at("/a") })).await.expect("navigated");
    tokio::time::sleep(Duration::from_secs(2)).await;
    crate::cdp::start_screencast(profile, 800, 600).await.expect("screencast");
    crate::cdp::page_call(profile, "Traffic.observe", json!({ "enabled": true })).await.expect("observe");
    let first = crate::cdp::tabs(profile).into_iter().find(|t| t.active).map(|t| t.id).unwrap_or_default();

    let b_tab = crate::cdp::open_tab(profile, &at("/b")).await.expect("a tab");
    tokio::time::sleep(Duration::from_secs(1)).await;
    let (f0, o0) = (frames.load(Ordering::Relaxed), observed.load(Ordering::Relaxed));
    tokio::time::sleep(Duration::from_secs(2)).await;
    let moving = frames.load(Ordering::Relaxed) - f0;
    c.check("the screencast follows the new tab", moving > 5, format!("{moving} frames of the animated page in 2 s"));
    crate::cdp::page_call(profile, "Page.reload", json!({})).await.expect("reload");
    tokio::time::sleep(Duration::from_secs(2)).await;
    let seen = observed.load(Ordering::Relaxed) - o0;
    c.check("requests in the new tab are observed", seen > 0, format!("{seen} requests"));

    crate::cdp::close_tab(profile, &b_tab).await.expect("closed");
    let now = crate::cdp::tabs(profile).into_iter().find(|t| t.active).map(|t| t.id).unwrap_or_default();
    c.check("closing the current tab goes back to the first", now == first, format!("now on {now}"));
    let o1 = observed.load(Ordering::Relaxed);
    crate::cdp::page_call(profile, "Page.navigate", json!({ "url": at("/b") })).await.expect("navigated");
    tokio::time::sleep(Duration::from_secs(1)).await;
    let f1 = frames.load(Ordering::Relaxed);
    tokio::time::sleep(Duration::from_secs(2)).await;
    let after = observed.load(Ordering::Relaxed) - o1;
    c.check("requests are still observed after the tab closed", after > 0, format!("{after} requests"));
    let who = crate::cdp::page_call(profile, "Runtime.evaluate", json!({ "expression": "document.title", "returnByValue": true }))
        .await
        .ok()
        .and_then(|v| v.pointer("/result/value").and_then(|x| x.as_str()).map(String::from))
        .unwrap_or_default();
    c.check("the live session drives the first tab again", who == "Page B", format!("title {who:?}"));
    let moving = frames.load(Ordering::Relaxed) - f1;
    c.check("the screencast went back with it", moving > 5, format!("{moving} frames in 2 s"));

    // What the browser says about who opened a tab, for the view's own follow.
    crate::cdp::page_call(profile, "Page.navigate", json!({ "url": at("/a") })).await.expect("navigated");
    tokio::time::sleep(Duration::from_secs(1)).await;
    for sel in ["#blank", "#pop"] {
        let before = crate::cdp::tab_seq(profile);
        tap(profile, sel).await;
        tokio::time::sleep(Duration::from_secs(2)).await;
        let opened = crate::cdp::opened_after(&crate::cdp::tabs(profile), before);
        let info = created.lock().unwrap().last().cloned().unwrap_or(Value::Null);
        c.check(
            &format!("a click on {sel} opens a tab the view can tell"),
            opened.is_some(),
            format!("opener {:?}, url {:?}", info["openerId"], info["url"]),
        );
        if let Some(t) = opened {
            let _ = crate::cdp::close_tab(profile, &t.id).await;
        }
    }
    let ev = tab_events.lock().unwrap().clone();
    let saw = |m: &str| ev.iter().any(|x| x == m);
    c.check(
        "tab changes reach the studio",
        saw("Target.targetCreated") && saw("Target.targetDestroyed") && saw("Shardx.tabActivated"),
        format!("{} events", ev.len()),
    );
    let fresh = crate::cdp::fresh_tabs(profile).await;
    println!("tabs at the end: {fresh:?}");
    let title = fresh.iter().find(|t| t.active).map(|t| t.title.clone()).unwrap_or_default();
    c.check("a tab's title is the page's own", title == "Page A", format!("{title:?}"));

    crate::cdp::detach(profile);
    let _ = crate::process::Tracker::shared().kill(profile).await;
}

/// A person's click on an element, through Motion, as the runner makes one.
async fn tap(profile: &str, selector: &str) {
    let doc = crate::cdp::page_call(profile, "DOM.getDocument", json!({ "depth": 0 })).await.expect("a document");
    let root = doc.pointer("/root/nodeId").cloned().unwrap_or(Value::Null);
    let node = crate::cdp::page_call(profile, "DOM.querySelector", json!({ "nodeId": root, "selector": selector }))
        .await
        .expect("found");
    let model = crate::cdp::page_call(profile, "DOM.getBoxModel", json!({ "nodeId": node["nodeId"] })).await.expect("a box");
    let q: Vec<f64> = model.pointer("/model/content").and_then(|c| c.as_array()).map(|a| a.iter().filter_map(|v| v.as_f64()).collect()).unwrap_or_default();
    let (x, y) = ((q[0] + q[2] + q[4] + q[6]) / 4.0, (q[1] + q[3] + q[5] + q[7]) / 4.0);
    for (m, p) in [("Motion.createPointer", json!({ "x": x, "y": y })), ("Motion.glideTo", json!({ "x": x, "y": y })), ("Motion.tap", json!({}))] {
        crate::cdp::page_call(profile, m, p).await.expect("a tap");
    }
}

#[test]
#[ignore = "needs SHARDX_ENGINE; run by hand"]
fn live_tabs() {
    let Some(engine) = std::env::var_os("SHARDX_ENGINE").map(PathBuf::from) else { return };
    let root = std::env::temp_dir().join(format!("shardx-live-tabs-{}", uuid::Uuid::new_v4().simple()));
    let config = root.join("config");
    std::fs::create_dir_all(&config).expect("a config dir");
    let on_start = {
        let config = config.clone();
        move || crate::store::set_test_config(Some(config.clone()))
    };
    on_start();
    crate::store::set_data_root(Some(root.join("data")));
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .worker_threads(4)
        .on_thread_start(on_start)
        .build()
        .expect("a runtime");
    let checks = rt.block_on(async move {
        let mut c = Checks(Vec::new());
        let port = site().await;
        let profile = setup(&engine).await;
        run(&mut c, &profile, port).await;
        // The run's browser is stopped as the run ends.
        let t0 = Instant::now();
        while crate::process::Tracker::shared().is_running(&profile) && t0.elapsed() < Duration::from_secs(30) {
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        studio(&mut c, &profile, port).await;
        c
    });
    println!("root: {}", root.display());
    let failed: Vec<_> = checks.0.iter().filter(|(_, ok, _)| !ok).map(|(n, _, s)| format!("{n} ({s})")).collect();
    assert!(failed.is_empty(), "failed: {failed:#?}");
}
