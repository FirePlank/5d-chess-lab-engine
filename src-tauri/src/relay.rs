//! The link to 5D Chess Lab: a Supabase Realtime channel `xeng-<id>` (Phoenix channels over a
//! websocket), which the site's pages join too. The app tracks its presence there (so pages see
//! that it runs), answers `hello` with its `status`, takes `go` and `stop`, and sends the
//! engine's output back. Reconnects on its own, with a growing pause.

use crate::engine::{EngineMsg, Job};
use crate::state::Shared;
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc::UnboundedReceiver;
use tokio_tungstenite::tungstenite::Message;

const PROJECT: &str = "iazwinlpwqcdamnybzll";
/// The site's publishable key (it is in the site's own pages too).
const KEY: &str = "sb_publishable_PTo_ji_9zGfGaIK1xKpLUw_fBA_7Jjk";

pub enum RelayCmd {
    /// A message for the pages (broadcast event `m`).
    Send(Value),
    /// The id or the advertised limits changed: join again.
    Reconnect,
}

/// The app's status message, also its presence.
pub fn status_message(shared: &Shared) -> Value {
    let c = shared.config();
    let s = shared.status.lock().unwrap();
    json!({
        "t": "status",
        "role": "provider",
        "name": c.name,
        "engine": s.engine_name,
        "app": env!("CARGO_PKG_VERSION"),
        // What this app's searches take beyond analysis: 2 adds games (a clock, Skill Level, OwnBook),
        // 3 the site's rule variants (`variant`: a vsearch request) for the engine's `variants`.
        "proto": 3,
        "variants": s.variants,
        "maxThreads": c.max_threads,
        "maxHash": c.max_hash,
        "busy": s.engine == "searching",
    })
}

enum End {
    Reconnect,
    Closed(String),
}

pub async fn run(shared: Arc<Shared>, mut rx: UnboundedReceiver<RelayCmd>) {
    let mut pause = 1u64;
    loop {
        shared.update(true, |s| {
            s.relay = "connecting";
            s.pages = 0;
        });
        let end = session(&shared, &mut rx).await;
        match end {
            End::Reconnect => {
                pause = 1;
                continue;
            }
            End::Closed(e) => {
                shared.update(true, |s| {
                    s.relay = "offline";
                    s.relay_error = Some(e);
                    s.pages = 0;
                });
            }
        }
        // Wait before trying again, unless asked to reconnect now.
        let wait = tokio::time::sleep(Duration::from_secs(pause));
        tokio::pin!(wait);
        loop {
            tokio::select! {
                _ = &mut wait => break,
                cmd = rx.recv() => match cmd {
                    None => return,
                    Some(RelayCmd::Reconnect) => break,
                    Some(RelayCmd::Send(_)) => {}
                }
            }
        }
        pause = (pause * 2).min(30);
    }
}

async fn session(shared: &Arc<Shared>, rx: &mut UnboundedReceiver<RelayCmd>) -> End {
    let url = format!("wss://{PROJECT}.supabase.co/realtime/v1/websocket?apikey={KEY}&vsn=1.0.0");
    let ws = match tokio::time::timeout(Duration::from_secs(20), tokio_tungstenite::connect_async(url)).await {
        Ok(Ok((ws, _))) => ws,
        Ok(Err(e)) => return End::Closed(format!("Could not reach 5D Chess Lab: {e}")),
        Err(_) => return End::Closed("Could not reach 5D Chess Lab: timed out".into()),
    };
    let (mut write, mut read) = ws.split();
    let topic = format!("realtime:xeng-{}", shared.config().id);
    let mut next_ref = 1u64;
    let join_ref = next_ref.to_string();
    let join = json!({
        "topic": topic, "event": "phx_join", "ref": join_ref, "join_ref": join_ref,
        "payload": { "config": {
            "broadcast": { "self": false, "ack": false },
            "presence": { "key": "provider", "enabled": true },
            "postgres_changes": [],
            "private": false,
        }},
    });
    if write.send(Message::text(join.to_string())).await.is_err() {
        return End::Closed("The connection closed".into());
    }
    let mut joined = false;
    let mut pages: HashSet<String> = HashSet::new();
    let mut heartbeat = tokio::time::interval(Duration::from_secs(25));
    heartbeat.tick().await;
    // Presence is refreshed now and then too (the status's `busy` changes).
    let mut announce = tokio::time::interval(Duration::from_secs(60));
    announce.tick().await;

    macro_rules! push {
        ($event:expr, $payload:expr) => {{
            next_ref += 1;
            let m = json!({ "topic": topic, "event": $event, "payload": $payload, "ref": next_ref.to_string(), "join_ref": join_ref });
            if write.send(Message::text(m.to_string())).await.is_err() {
                return End::Closed("The connection closed".into());
            }
        }};
    }

    loop {
        tokio::select! {
            msg = read.next() => {
                let text = match msg {
                    Some(Ok(Message::Text(t))) => t.to_string(),
                    Some(Ok(Message::Close(_))) | None => return End::Closed("The connection closed".into()),
                    Some(Ok(_)) => continue,
                    Some(Err(e)) => return End::Closed(format!("The connection failed: {e}")),
                };
                let Ok(m) = serde_json::from_str::<Value>(&text) else { continue };
                let event = m["event"].as_str().unwrap_or("");
                if m["topic"].as_str() != Some(topic.as_str()) {
                    continue;
                }
                match event {
                    "phx_reply" if m["ref"].as_str() == Some(join_ref.as_str()) => {
                        if m["payload"]["status"].as_str() == Some("ok") {
                            joined = true;
                            shared.update(true, |s| { s.relay = "online"; s.relay_error = None; });
                            let st = status_message(shared);
                            push!("presence", json!({ "type": "presence", "event": "track", "payload": st }));
                            push!("broadcast", json!({ "type": "broadcast", "event": "m", "payload": st }));
                        } else {
                            let reason = m["payload"]["response"]["reason"].as_str().unwrap_or("refused").to_string();
                            return End::Closed(format!("5D Chess Lab refused the connection: {reason}"));
                        }
                    }
                    "phx_error" | "phx_close" => return End::Closed("The channel closed".into()),
                    "system" if m["payload"]["status"].as_str() == Some("error") => {
                        let reason = m["payload"]["message"].as_str().unwrap_or("error").to_string();
                        return End::Closed(format!("5D Chess Lab: {reason}"));
                    }
                    "presence_state" | "presence_diff" => {
                        let p = &m["payload"];
                        let (joins, leaves) = if event == "presence_state" {
                            pages.clear();
                            (p, &Value::Null)
                        } else {
                            (&p["joins"], &p["leaves"])
                        };
                        if let Some(o) = joins.as_object() {
                            for k in o.keys().filter(|k| k.starts_with("page-")) { pages.insert(k.clone()); }
                        }
                        if let Some(o) = leaves.as_object() {
                            for k in o.keys() {
                                pages.remove(k);
                                // A page gone: its search must not run on for the day it asked.
                                if let Some(sid) = k.strip_prefix("page-") {
                                    let _ = shared.engine.send(EngineMsg::PageLeft { sid: sid.to_string() });
                                }
                            }
                        }
                        let n = pages.len();
                        shared.update(true, |s| s.pages = n);
                    }
                    "broadcast" => {
                        let p = &m["payload"]["payload"];
                        match p["t"].as_str() {
                            Some("hello") => {
                                let st = status_message(shared);
                                push!("broadcast", json!({ "type": "broadcast", "event": "m", "payload": st }));
                            }
                            Some("go") => {
                                if let Some(job) = Job::from_json(p) {
                                    let _ = shared.engine.send(EngineMsg::Go(job));
                                } else if let (Some(sid), Some(id)) = (p["sid"].as_str(), p["id"].as_u64()) {
                                    let err = json!({ "t": "error", "sid": sid, "id": id, "message": "The desktop app could not read this request" });
                                    push!("broadcast", json!({ "type": "broadcast", "event": "m", "payload": err }));
                                }
                            }
                            Some("want") => {
                                if let Some(sid) = p["sid"].as_str() {
                                    let _ = shared.engine.send(EngineMsg::Want { sid: sid.to_string(), id: p["id"].as_u64() });
                                }
                            }
                            Some("stop") => {
                                if let (Some(sid), Some(id)) = (p["sid"].as_str(), p["id"].as_u64()) {
                                    let _ = shared.engine.send(EngineMsg::Stop { sid: sid.to_string(), id });
                                }
                            }
                            _ => {}
                        }
                    }
                    _ => {}
                }
            }
            cmd = rx.recv() => match cmd {
                None => return End::Closed("The app is closing".into()),
                Some(RelayCmd::Reconnect) => {
                    let _ = write.send(Message::Close(None)).await;
                    return End::Reconnect;
                }
                Some(RelayCmd::Send(v)) => {
                    if joined {
                        push!("broadcast", json!({ "type": "broadcast", "event": "m", "payload": v }));
                    }
                }
            },
            _ = heartbeat.tick() => {
                next_ref += 1;
                let m = json!({ "topic": "phoenix", "event": "heartbeat", "payload": {}, "ref": next_ref.to_string() });
                if write.send(Message::text(m.to_string())).await.is_err() {
                    return End::Closed("The connection closed".into());
                }
            }
            _ = announce.tick() => {
                if joined {
                    let st = status_message(shared);
                    push!("presence", json!({ "type": "presence", "event": "track", "payload": st }));
                }
            }
        }
    }
}
