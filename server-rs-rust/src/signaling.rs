use crate::{
    ApiResult, App, err,
    store::{self, Store},
};
use axum::{
    extract::{
        Path, Query, State,
        ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade},
    },
    http::StatusCode,
    response::Response,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::mpsc;

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct Credentials {
    role: String,
    key: String,
}

type Peer = mpsc::Sender<Message>;
#[derive(Default)]
struct Room {
    sender: Option<Peer>,
    receiver: Option<Peer>,
}
impl Room {
    fn sides(&mut self, role: &str) -> (&mut Option<Peer>, &mut Option<Peer>) {
        if role == "sender" {
            (&mut self.sender, &mut self.receiver)
        } else {
            (&mut self.receiver, &mut self.sender)
        }
    }
}
#[derive(Clone, Default)]
pub struct Rooms(Arc<Mutex<HashMap<String, Room>>>);

fn text(v: Value) -> Message {
    Message::Text(v.to_string().into())
}
fn close_frame(code: u16) -> Message {
    Message::Close(Some(CloseFrame {
        code,
        reason: Default::default(),
    }))
}

impl Rooms {
    pub fn close(&self, id: &str) {
        if let Some(room) = self.0.lock().unwrap().remove(id) {
            for tx in [room.sender, room.receiver].into_iter().flatten() {
                let _ = tx.try_send(close_frame(4404));
            }
        }
    }
    fn enter(&self, id: &str, role: &str, tx: &Peer) {
        let mut rooms = self.0.lock().unwrap();
        let (slot, peer) = rooms.entry(id.to_owned()).or_default().sides(role);
        if let Some(previous) = slot.replace(tx.clone()) {
            let _ = previous.try_send(text(json!({"type":"replaced"})));
            let _ = previous.try_send(close_frame(4409));
        }
        if let Some(peer) = peer {
            let present = text(json!({"type":"peer-present"}));
            let _ = peer.try_send(present.clone());
            let _ = tx.try_send(present);
        }
    }
    // A replaced connection must never forward messages or evict its successor.
    fn peer(&self, id: &str, role: &str, tx: &Peer) -> Option<Option<Peer>> {
        let mut rooms = self.0.lock().unwrap();
        let (slot, peer) = rooms.get_mut(id)?.sides(role);
        slot.as_ref()?.same_channel(tx).then(|| peer.clone())
    }
    fn leave(&self, id: &str, role: &str, tx: &Peer) {
        let mut rooms = self.0.lock().unwrap();
        if let Some(room) = rooms.get_mut(id) {
            let (slot, peer) = room.sides(role);
            if slot.as_ref().is_some_and(|s| s.same_channel(tx)) {
                *slot = None;
                if let Some(peer) = peer {
                    let _ = peer.try_send(text(json!({"type":"peer-left","role":role})));
                } else {
                    rooms.remove(id);
                }
            }
        }
    }
}

pub async fn connect(
    State(app): State<App>,
    Path(token): Path<String>,
    Query(q): Query<Credentials>,
    ws: WebSocketUpgrade,
) -> ApiResult<Response> {
    let role = q.role;
    let check = role.clone();
    let t = app
        .with_transfer(token, move |_, _, t| {
            match check.as_str() {
                "sender" => t.sender(&q.key)?,
                "receiver" => t.receiver(&q.key)?,
                _ => return Err(err(StatusCode::BAD_REQUEST, "角色无效")),
            }
            Ok(t)
        })
        .await?;
    Ok(ws
        .max_message_size(256 * 1024)
        .on_upgrade(move |socket| session(app, t.id, t.expires, role, socket)))
}

async fn session(app: App, id: String, expires: f64, role: String, mut socket: WebSocket) {
    let (tx, mut rx) = mpsc::channel(32);
    app.rooms.enter(&id, &role, &tx);
    let expiry = tokio::time::sleep(Duration::from_secs_f64((expires - store::now()).max(0.)));
    tokio::pin!(expiry);
    loop {
        let outgoing = tokio::select! {
            _ = &mut expiry => close_frame(4404),
            Some(msg) = rx.recv() => msg,
            incoming = socket.recv() => {
                let Some(Ok(msg)) = incoming else { break };
                let raw = match msg {
                    Message::Close(_) => break,
                    Message::Text(raw) => raw,
                    _ => continue,
                };
                let Ok(mut v) = serde_json::from_str::<Value>(&raw) else { continue };
                match v["type"].as_str() {
                    Some("ping") => text(json!({"type":"pong"})),
                    Some("signal" | "progress" | "p2p-ready" | "p2p-failed") => {
                        let Some(peer) = app.rooms.peer(&id, &role, &tx) else { break };
                        if let Some(peer) = peer {
                            if v["type"] == "p2p-failed" {
                                let id = id.clone();
                                if app.run(move |s, _| Store::relay(&s.db, &id)).await.is_err() {
                                    break;
                                }
                            }
                            v["from"] = json!(role);
                            if peer.try_send(text(v)).is_ok() {
                                continue;
                            }
                        }
                        text(json!({"type":"peer-absent"}))
                    }
                    _ => continue,
                }
            }
        };
        let closing = matches!(outgoing, Message::Close(_));
        if !matches!(
            tokio::time::timeout(Duration::from_secs(10), socket.send(outgoing)).await,
            Ok(Ok(()))
        ) || closing
        {
            break;
        }
    }
    app.rooms.leave(&id, &role, &tx);
}
