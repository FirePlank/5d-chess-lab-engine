//! The engine process: Kairos (or a 5DUCI engine the user picked) on stdin/stdout, driven by one
//! thread. Pages ask for searches through the relay; one runs at a time, and a newer request
//! stops the one before it (whichever page sent it), as lichess's external engines do.

use crate::relay::RelayCmd;
use crate::state::{SearchView, Shared};
use serde_json::json;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::collections::HashMap;
use std::time::{Duration, Instant};

/// How long a page that sends heartbeats may go quiet before its search stops (a hidden tab's
/// timers may run once a minute).
const LEASE: Duration = Duration::from_secs(90);

/// A search a page asked for.
#[derive(Clone, Debug)]
pub struct Job {
    pub sid: String,
    pub id: u64,
    pub position: String,
    pub depth: Option<u32>,
    pub movetime: u64,
    pub nodes: Option<u64>,
    pub multipv: u32,
    pub threads: u32,
    pub hash: u32,
    pub new_game: bool,
    /// A game against the engine: its clock (the engine manages its own time), else `movetime`.
    pub clock: Option<Clock>,
    /// 1 to 8 (8 is full strength).
    pub skill: u32,
    /// Play known opening theory without searching.
    pub book: bool,
    /// A rule variant's search (Atomic, Duck, Hex 5D: the site's `vsearch` request, as compact
    /// JSON), sent to the engine as `vsearch <json>` instead of `position` and `go` (proto 3).
    pub variant: Option<String>,
}

/// The engine's side of the clock in a game, in milliseconds.
#[derive(Clone, Debug)]
pub struct Clock {
    pub time_left: u64,
    pub increment: u64,
    pub delay: u64,
    pub tl_delay: u64,
}

impl Job {
    /// A `go` message from a page, checked: nothing in it may break the engine's line protocol.
    pub fn from_json(v: &serde_json::Value) -> Option<Job> {
        let s = |k: &str| v.get(k).and_then(|x| x.as_str());
        let n = |k: &str| v.get(k).and_then(|x| x.as_u64());
        let sid = s("sid")?;
        // A variant search carries its position in `variant` (one line of JSON: serde escapes
        // every control character).
        let variant = match v.get("variant") {
            Some(x) if x.is_object() => Some(serde_json::to_string(x).ok()?.chars().take(2_000_001).collect::<String>()),
            Some(_) => return None,
            None => None,
        };
        if variant.as_ref().is_some_and(|j| j.len() > 2_000_000) {
            return None;
        }
        let position = if variant.is_some() { s("position").unwrap_or("variant").trim() } else { s("position")?.trim() };
        if sid.is_empty() || sid.len() > 64 || !sid.chars().all(|c| c.is_ascii_alphanumeric()) {
            return None;
        }
        if position.is_empty() || position.len() > 200_000 || position.chars().any(|c| c.is_control()) {
            return None;
        }
        Some(Job {
            sid: sid.to_string(),
            id: n("id")?,
            position: position.to_string(),
            depth: n("depth").map(|d| d.clamp(1, 128) as u32),
            movetime: n("movetime").unwrap_or(86_400_000).clamp(10, 86_400_000),
            nodes: n("nodes").filter(|&x| x > 0),
            multipv: n("multiPv").unwrap_or(1).clamp(1, 16) as u32,
            threads: n("threads").unwrap_or(1).clamp(1, 1024) as u32,
            hash: n("hash").unwrap_or(64).clamp(1, 1 << 20) as u32,
            new_game: v.get("newGame").and_then(|x| x.as_bool()).unwrap_or(false),
            clock: n("timeLeft").map(|t| Clock {
                time_left: t.clamp(1, 86_400_000),
                increment: n("increment").unwrap_or(0).min(3_600_000),
                delay: n("delay").unwrap_or(0).min(3_600_000),
                tl_delay: n("delayPerTimeline").unwrap_or(0).min(3_600_000),
            }),
            skill: n("skillLevel").unwrap_or(8).clamp(1, 8) as u32,
            book: v.get("book").and_then(|x| x.as_bool()).unwrap_or(false),
            variant,
        })
    }
}

/// The `go` command of a standard search.
fn go_command(j: &Job) -> String {
    let mut go = String::from("go");
    if let Some(d) = j.depth {
        go += &format!(" depth {d}");
    }
    match &j.clock {
        // The engine's own time management; both sides get the engine's clock, as it
        // reads only the side to move's.
        Some(c) => {
            go += &format!(
                " wtime {t} btime {t} winc {i} binc {i} wdelay {d} bdelay {d} wtldelay {l} btldelay {l}",
                t = c.time_left,
                i = c.increment,
                d = c.delay,
                l = c.tl_delay
            )
        }
        None => go += &format!(" movetime {}", j.movetime),
    }
    if let Some(n) = j.nodes {
        go += &format!(" nodes {n}");
    }
    go
}

pub enum EngineMsg {
    Go(Job),
    Stop { sid: String, id: u64 },
    /// A page left the channel (closed, crashed, lost its connection): its search stops, since
    /// pages ask for a day and stop searches themselves.
    PageLeft { sid: String },
    /// A page's heartbeat (every few seconds while it is open): the search it wants running, if
    /// any. Any other search of that page stops, so a lost `stop` costs seconds, not a day; and
    /// a page that sent one and then goes quiet for LEASE has its search stopped.
    Want { sid: String, id: Option<u64> },
    /// The engine to run changed: start it afresh.
    Restart,
    Line(u64, String),
    Exited(u64),
    Quit,
}

/// Which engine executable to run (none when Kairos is not downloaded yet): path, name, build.
pub fn engine_choice(shared: &Shared) -> Option<(PathBuf, String, String)> {
    if let Some(p) = shared.config().engine_path {
        let path = PathBuf::from(&p);
        let name = path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or(p);
        return Some((path, name, "custom".into()));
    }
    let i = shared.installed.lock().unwrap().clone()?;
    Some((i.path(&shared.data_dir), format!("Kairos {}", i.version), i.build().into()))
}

struct Proc {
    child: Child,
    stdin: ChildStdin,
}

impl Proc {
    fn send(&mut self, line: &str) -> bool {
        writeln!(self.stdin, "{line}").and_then(|_| self.stdin.flush()).is_ok()
    }
}

impl Drop for Proc {
    fn drop(&mut self) {
        let _ = writeln!(self.stdin, "quit");
        let _ = self.stdin.flush();
        // Give it a moment to leave on its own (a search stops at once), then make sure.
        for _ in 0..20 {
            if matches!(self.child.try_wait(), Ok(Some(_))) {
                return;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn spawn(path: &PathBuf, generation: u64, tx: Sender<EngineMsg>) -> Result<Proc, String> {
    let mut cmd = Command::new(path);
    cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
    if let Some(dir) = path.parent() {
        cmd.current_dir(dir);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let mut child = cmd.spawn().map_err(|e| format!("Could not start {}: {e}", path.display()))?;
    let stdout = child.stdout.take().ok_or("no engine output")?;
    let stdin = child.stdin.take().ok_or("no engine input")?;
    std::thread::Builder::new()
        .name("engine-output".into())
        .spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                if tx.send(EngineMsg::Line(generation, line)).is_err() {
                    return;
                }
            }
            let _ = tx.send(EngineMsg::Exited(generation));
        })
        .map_err(|e| e.to_string())?;
    Ok(Proc { child, stdin })
}

#[derive(PartialEq)]
enum Phase {
    Down,
    /// Sent `5duci`, waiting for `5duciok`.
    Starting(Instant),
    Ready,
    Searching,
}

/// Lines worth sending: those with a line of play (the page reads nothing else).
fn useful(line: &str) -> bool {
    line.contains(" pv ") || line.starts_with("pv ")
}

/// Of the lines buffered since the last send, the last complete MultiPV set and whatever came
/// after it: from the second-to-last `multipv 1` line on.
fn compact(lines: &mut Vec<String>) {
    let firsts: Vec<usize> = lines
        .iter()
        .enumerate()
        .filter(|(_, l)| {
            let mut t = l.split_whitespace();
            loop {
                match t.next() {
                    Some("multipv") => return t.next() == Some("1"),
                    Some(_) => continue,
                    None => return true, // no multipv: a one-line search
                }
            }
        })
        .map(|(i, _)| i)
        .collect();
    if firsts.len() >= 2 {
        let from = firsts[firsts.len() - 2];
        lines.drain(..from);
    }
}

fn parse_view(line: &str, view: &mut SearchView) {
    let t: Vec<&str> = line.split_whitespace().collect();
    let mut i = 0;
    let mut multipv = 1;
    while i < t.len() {
        match t[i] {
            "multipv" => multipv = t.get(i + 1).and_then(|x| x.parse().ok()).unwrap_or(1),
            "pv" => break,
            _ => {}
        }
        i += 1;
    }
    if multipv != 1 {
        return;
    }
    let mut i = 0;
    while i < t.len() {
        let v = t.get(i + 1).copied().unwrap_or("");
        match t[i] {
            "depth" => view.depth = v.parse().unwrap_or(view.depth),
            "nps" => view.nps = v.parse().unwrap_or(view.nps),
            "nodes" => view.nodes = v.parse().unwrap_or(view.nodes),
            "score" => {
                let n = t.get(i + 2).and_then(|x| x.parse().ok());
                if v == "cp" {
                    view.cp = n;
                    view.mate = None;
                } else if v == "mate" {
                    view.mate = n;
                    view.cp = None;
                }
                i += 1;
            }
            "pv" => {
                view.pv = t[i + 1..].iter().take(24).copied().collect::<Vec<_>>().join(" ");
                break;
            }
            _ => {}
        }
        i += 1;
    }
}

pub fn run(shared: Arc<Shared>, tx: Sender<EngineMsg>, rx: Receiver<EngineMsg>) {
    let mut proc: Option<Proc> = None;
    let mut phase = Phase::Down;
    let mut generation = 0u64;
    let mut job: Option<Job> = None;
    let mut stopping = false;
    let mut pending: Option<Job> = None;
    let mut job_error: Option<String> = None;
    let mut buffered: Vec<String> = Vec::new();
    let mut last_flush = Instant::now();
    // Options as the engine has them now.
    let mut applied: (u32, u32, u32, u32, Option<bool>) = (0, 0, 0, 0, None);
    let mut crashes: Vec<Instant> = Vec::new();
    let mut restart_at: Option<Instant> = Some(Instant::now());
    // Pages that send heartbeats: when each was last heard.
    let mut heard: HashMap<String, Instant> = HashMap::new();

    let relay = |v: serde_json::Value| {
        let _ = shared.relay.send(RelayCmd::Send(v));
    };

    loop {
        // (Re)start the engine when it is due.
        if restart_at.is_some_and(|t| Instant::now() >= t) {
            restart_at = None;
            proc = None;
            generation += 1;
            applied = (0, 0, 0, 0, None);
            let Some((path, name, build)) = engine_choice(&shared) else {
                // Not downloaded yet: kairos::check installs it and restarts us.
                phase = Phase::Down;
                shared.update(true, |s| {
                    s.engine = "missing";
                    s.engine_name = "Kairos".into();
                    s.engine_build = String::new();
                });
                continue;
            };
            match spawn(&path, generation, tx.clone()) {
                Ok(mut p) => {
                    p.send("5duci");
                    proc = Some(p);
                    phase = Phase::Starting(Instant::now());
                    shared.update(true, |s| {
                        s.engine = "starting";
                        s.engine_error = None;
                        s.engine_name = name;
                        s.engine_build = build;
                    });
                }
                Err(e) => {
                    phase = Phase::Down;
                    shared.update(true, |s| {
                        s.engine = "failed";
                        s.engine_error = Some(e);
                        s.engine_name = name;
                        s.engine_build = build;
                    });
                }
            }
        }
        if let Phase::Starting(t) = phase
            && t.elapsed() > Duration::from_secs(15)
        {
            proc = None;
            phase = Phase::Down;
            shared.update(true, |s| {
                s.engine = "failed";
                s.engine_error = Some("The engine did not answer 5duci: is it a 5DUCI engine?".into());
            });
        }

        // Send the search's progress a few times a second.
        if !buffered.is_empty() && last_flush.elapsed() >= Duration::from_millis(250) {
            if let Some(j) = &job {
                compact(&mut buffered);
                relay(json!({ "t": "info", "sid": j.sid, "id": j.id, "lines": std::mem::take(&mut buffered) }));
            }
            buffered.clear();
            last_flush = Instant::now();
        }

        // A page that sends heartbeats and went quiet: its search stops.
        heard.retain(|_, t| t.elapsed() < LEASE * 4);
        let quiet = |sid: &str| heard.get(sid).is_some_and(|t| t.elapsed() > LEASE);
        if pending.as_ref().is_some_and(|p| quiet(&p.sid)) {
            pending = None;
        }
        if phase == Phase::Searching
            && !stopping
            && job.as_ref().is_some_and(|j| quiet(&j.sid))
            && let Some(p) = proc.as_mut()
        {
            p.send("stop");
            stopping = true;
        }

        let msg = match rx.recv_timeout(Duration::from_millis(50)) {
            Ok(m) => m,
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => return,
        };
        match msg {
            EngineMsg::Quit => return,
            EngineMsg::Restart => {
                if let Some(j) = job.take() {
                    relay(json!({ "t": "error", "sid": j.sid, "id": j.id, "message": "The desktop app switched engines" }));
                }
                pending = None;
                stopping = false;
                buffered.clear();
                restart_at = Some(Instant::now());
            }
            EngineMsg::Go(j) => {
                if let Some(t) = heard.get_mut(&j.sid) {
                    *t = Instant::now();
                }
                if phase == Phase::Searching {
                    if !stopping
                        && let Some(p) = proc.as_mut()
                    {
                        p.send("stop");
                        stopping = true;
                    }
                    pending = Some(j);
                } else if phase == Phase::Ready {
                    pending = Some(j);
                } else {
                    // Starting, or down: it runs once the engine is ready, or fails now.
                    if phase == Phase::Down && restart_at.is_none() {
                        let st = shared.status.lock().unwrap().clone();
                        let msg = if st.engine == "missing" {
                            "The desktop app is still downloading Kairos".to_string()
                        } else {
                            st.engine_error.unwrap_or_else(|| "The engine is not running".into())
                        };
                        relay(json!({ "t": "error", "sid": j.sid, "id": j.id, "message": msg }));
                    } else {
                        pending = Some(j);
                    }
                }
            }
            EngineMsg::Stop { sid, id } => {
                if pending.as_ref().is_some_and(|p| p.sid == sid && p.id == id) {
                    pending = None;
                }
                if phase == Phase::Searching
                    && !stopping
                    && job.as_ref().is_some_and(|j| j.sid == sid && j.id == id)
                    && let Some(p) = proc.as_mut()
                {
                    p.send("stop");
                    stopping = true;
                }
            }
            EngineMsg::Want { sid, id } => {
                heard.insert(sid.clone(), Instant::now());
                let unwanted = |j: &Job| j.sid == sid && Some(j.id) != id;
                if pending.as_ref().is_some_and(unwanted) {
                    pending = None;
                }
                if phase == Phase::Searching
                    && !stopping
                    && job.as_ref().is_some_and(unwanted)
                    && let Some(p) = proc.as_mut()
                {
                    p.send("stop");
                    stopping = true;
                }
            }
            EngineMsg::PageLeft { sid } => {
                heard.remove(&sid);
                if pending.as_ref().is_some_and(|p| p.sid == sid) {
                    pending = None;
                }
                if phase == Phase::Searching
                    && !stopping
                    && job.as_ref().is_some_and(|j| j.sid == sid)
                    && let Some(p) = proc.as_mut()
                {
                    p.send("stop");
                    stopping = true;
                }
            }
            EngineMsg::Exited(g) => {
                if g != generation {
                    continue;
                }
                proc = None;
                if let Some(j) = job.take() {
                    relay(json!({ "t": "error", "sid": j.sid, "id": j.id, "message": "The engine stopped unexpectedly" }));
                }
                stopping = false;
                buffered.clear();
                crashes.retain(|t| t.elapsed() < Duration::from_secs(60));
                crashes.push(Instant::now());
                let starting = matches!(phase, Phase::Starting(_));
                phase = Phase::Down;
                if crashes.len() <= 3 && !starting {
                    restart_at = Some(Instant::now() + Duration::from_millis(500));
                    shared.update(true, |s| s.engine = "starting");
                } else {
                    if let Some(p) = pending.take() {
                        relay(json!({ "t": "error", "sid": p.sid, "id": p.id, "message": "The engine keeps stopping" }));
                    }
                    shared.update(true, |s| {
                        s.engine = "failed";
                        s.search = None;
                        if s.engine_error.is_none() {
                            s.engine_error = Some(if starting {
                                "The engine closed at once: is it a 5DUCI engine?".into()
                            } else {
                                "The engine keeps stopping".into()
                            });
                        }
                    });
                }
            }
            EngineMsg::Line(g, line) => {
                if g != generation {
                    continue;
                }
                let line = line.trim();
                if let Phase::Starting(_) = phase {
                    if let Some(rest) = line.strip_prefix("option name RuleVariants ") {
                        // The site's rule variants the engine searches (`vsearch`).
                        let list = rest.split(" default ").nth(1).unwrap_or("");
                        let list: Vec<String> = list.split(',').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect();
                        shared.update(true, |s| s.variants = list);
                    } else if line == "5duciok" {
                        phase = Phase::Ready;
                        shared.update(true, |s| s.engine = "ready");
                    } else if let Some(name) = line.strip_prefix("id name ")
                        && shared.config().engine_path.is_some()
                    {
                        let name = name.trim().to_string();
                        shared.update(true, |s| s.engine_name = name);
                    }
                } else if phase == Phase::Searching {
                    if let Some(v) = line.strip_prefix("info string vinfo ") {
                        // A variant search's progress: only the latest matters.
                        if !stopping {
                            buffered.clear();
                            buffered.push(format!("vinfo {v}"));
                        }
                    } else if let Some(r) = line.strip_prefix("vresult ") {
                        if let Some(j) = job.take() {
                            if !buffered.is_empty() {
                                relay(json!({ "t": "info", "sid": j.sid, "id": j.id, "lines": std::mem::take(&mut buffered) }));
                            }
                            let result: serde_json::Value = serde_json::from_str(r.trim()).unwrap_or(serde_json::Value::Null);
                            match result.get("error").and_then(|e| e.as_str()) {
                                Some(e) => relay(json!({ "t": "error", "sid": j.sid, "id": j.id, "message": format!("The engine refused the position: {e}") })),
                                None => relay(json!({ "t": "done", "sid": j.sid, "id": j.id, "bestmove": null, "vresult": result })),
                            }
                        }
                        buffered.clear();
                        stopping = false;
                        phase = Phase::Ready;
                        shared.update(true, |s| s.engine = "ready");
                    } else if let Some(rest) = line.strip_prefix("info ") {
                        if rest.starts_with("position error") || rest.starts_with("illegal") || rest.starts_with("bad ") {
                            job_error = Some(rest.to_string());
                        } else if !stopping && useful(rest) {
                            buffered.push(rest.to_string());
                            shared.update(false, |s| {
                                if let Some(v) = s.search.as_mut() {
                                    parse_view(rest, v);
                                }
                            });
                        }
                    } else if line.starts_with("bestmove") || line == "nobestmove" {
                        let best = line.strip_prefix("bestmove").map(|b| b.trim().to_string()).filter(|b| !b.is_empty());
                        if let Some(j) = job.take() {
                            if !buffered.is_empty() {
                                compact(&mut buffered);
                                relay(json!({ "t": "info", "sid": j.sid, "id": j.id, "lines": std::mem::take(&mut buffered) }));
                            }
                            match job_error.take() {
                                Some(e) if best.is_none() => relay(json!({ "t": "error", "sid": j.sid, "id": j.id, "message": format!("The engine refused the position: {e}") })),
                                _ => relay(json!({ "t": "done", "sid": j.sid, "id": j.id, "bestmove": best })),
                            }
                        }
                        buffered.clear();
                        stopping = false;
                        phase = Phase::Ready;
                        shared.update(true, |s| s.engine = "ready");
                    }
                }
            }
        }

        // Start the waiting search once the engine is free.
        if phase == Phase::Ready
            && let Some(j) = pending.take()
            && let Some(p) = proc.as_mut()
        {
            let cfg = shared.config();
            let threads = j.threads.clamp(1, cfg.max_threads.max(1));
            let hash = j.hash.clamp(16, cfg.max_hash.max(16));
            let mut ok = true;
            if applied.0 != threads {
                ok &= p.send(&format!("setoption name Threads value {threads}"));
            }
            if applied.1 != hash {
                ok &= p.send(&format!("setoption name Hash value {hash}"));
            }
            if applied.2 != j.multipv {
                ok &= p.send(&format!("setoption name MultiPV value {}", j.multipv));
            }
            if applied.3 != j.skill {
                ok &= p.send(&format!("setoption name Skill Level value {}", j.skill));
            }
            if applied.4 != Some(j.book) {
                ok &= p.send(&format!("setoption name OwnBook value {}", j.book));
            }
            applied = (threads, hash, j.multipv, j.skill, Some(j.book));
            if let Some(req) = &j.variant {
                ok &= p.send(&format!("vsearch {req}"));
            } else {
                if j.new_game {
                    ok &= p.send("5ducinewgame");
                }
                ok &= p.send(&format!("position {}", j.position));
                ok &= p.send(&go_command(&j));
            }
            if ok {
                phase = Phase::Searching;
                stopping = false;
                job_error = None;
                buffered.clear();
                last_flush = Instant::now();
                shared.update(true, |s| {
                    s.engine = "searching";
                    s.searches += 1;
                    s.search = Some(SearchView { multipv: j.multipv, threads, hash, game: j.clock.is_some() || j.skill < 8 || j.book, ..Default::default() });
                });
                job = Some(j);
            } else {
                relay(json!({ "t": "error", "sid": j.sid, "id": j.id, "message": "The engine is not running" }));
            }
        }
    }
}
