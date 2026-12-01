//! The socket: the user API without HTTP, for app servers on the same machine (or network).
//!
//! One TCP connection is one signed-in user or agent key. Each request is one line of JSON,
//! `{"method": "<method>", "body": {...}}`, with the same methods and bodies as `POST /v1/<method>`; each answer is
//! one line of JSON, the same JSON the HTTP API answers with, in the order the requests came. The first request
//! signs in: `login` with `{username, password}` (or `{key}` for an agent key). Every request after that runs as
//! that user, checked exactly as over HTTP (the session or key is looked up again each time, so a revoked key or
//! an ended session stops working at once). The web admin's `admin...` methods are never served here, and admin
//! commands stay on the admin socket. Off unless `socket_port` is set.
//!
//! Each connection has its own thread, as each PostgreSQL connection has its own process: it reads a request, runs
//! it there and writes the answer, with no hand-off to another thread on the way. A slow request holds up only its
//! own connection. The async runtime only accepts connections, and at a stop ends their reading, so the request in
//! hand still gets its answer before the connection closes.

use super::http::{caller_for, collection_of, dispatch, log_line, stopped, Server};
use crate::engine::{query, users};
use crate::error::{ApiError, ApiResult};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::net::{Shutdown, SocketAddr, TcpStream};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tokio::net::TcpListener;

pub async fn serve(srv: Arc<Server>, listener: TcpListener, mut stop: tokio::sync::watch::Receiver<bool>) {
    // the open connections, so a stop can end their reading
    let open: Arc<Mutex<HashMap<u64, TcpStream>>> = Arc::new(Mutex::new(HashMap::new()));
    let next_id = AtomicU64::new(0);
    let rt = tokio::runtime::Handle::current();
    loop {
        let (stream, peer) = tokio::select! {
            r = listener.accept() => match r {
                Ok(x) => x,
                Err(e) => { super::log(format!("{}  socket accept failed: {e}", super::clock())); continue; }
            },
            _ = stopped(&mut stop) => break,
        };
        let Ok(stream) = stream.into_std() else { continue };
        if stream.set_nonblocking(false).is_err() {
            continue;
        }
        let _ = stream.set_nodelay(true);
        let id = next_id.fetch_add(1, Ordering::Relaxed);
        if let Ok(c) = stream.try_clone() {
            open.lock().unwrap().insert(id, c);
        }
        // counted with the HTTP connections, so a stop waits for the request in hand here too
        srv.db.stats.connections.fetch_add(1, Ordering::Relaxed);
        let (srv2, open2, rt2) = (srv.clone(), open.clone(), rt.clone());
        let spawned = std::thread::Builder::new().name("ddbd-socket".into()).spawn(move || {
            connection(&srv2, stream, peer, &rt2);
            open2.lock().unwrap().remove(&id);
            srv2.db.stats.connections.fetch_sub(1, Ordering::Relaxed);
        });
        if spawned.is_err() {
            super::log(format!("{}  socket: could not start a thread for a connection", super::clock()));
            open.lock().unwrap().remove(&id);
            srv.db.stats.connections.fetch_sub(1, Ordering::Relaxed);
        }
    }
    // stopping: no new connections, and no new requests on the open ones (their reading ends; a request in hand
    // still writes its answer)
    for s in open.lock().unwrap().values() {
        let _ = s.shutdown(Shutdown::Read);
    }
}

/// What a connection is signed in as: the session token from `login`, or the agent key.
struct Session {
    token: String,
    who: String,
}

fn connection(srv: &Arc<Server>, stream: TcpStream, peer: SocketAddr, rt: &tokio::runtime::Handle) {
    let ip = peer.ip().to_string();
    let Ok(read_half) = stream.try_clone() else { return };
    let mut reader = BufReader::new(read_half);
    let mut writer = stream;
    let mut session: Option<Session> = None;
    let mut line = Vec::new();
    loop {
        line.clear();
        match reader.read_until(b'\n', &mut line) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        let Ok(text) = std::str::from_utf8(&line) else {
            if write_answer(&mut writer, Err(ApiError::invalid("The line is not valid UTF-8."))).is_err() {
                break;
            }
            continue;
        };
        if text.trim().is_empty() {
            continue;
        }
        let res = request(srv, text, &mut session, &ip, rt);
        if write_answer(&mut writer, res).is_err() {
            break;
        }
    }
    let _ = writer.shutdown(Shutdown::Both);
}

fn write_answer(w: &mut TcpStream, res: ApiResult<Vec<u8>>) -> std::io::Result<()> {
    let mut out = match res {
        Ok(bytes) => bytes,
        Err(e) => serde_json::to_vec(&json!({"error": {"code": e.code, "message": e.message}})).unwrap(),
    };
    out.push(b'\n');
    w.write_all(&out)
}

fn request(srv: &Arc<Server>, line: &str, session: &mut Option<Session>, ip: &str, rt: &tokio::runtime::Handle) -> ApiResult<Vec<u8>> {
    let db = &srv.db;
    db.stats.requests.fetch_add(1, Ordering::Relaxed);
    let started = std::time::Instant::now();
    let mut req: Value = serde_json::from_str(line).map_err(|e| {
        ApiError::invalid(format!("The line is not valid JSON ({e}). Send one request per line: {{\"method\": \"<method>\", \"body\": {{...}}}}."))
    })?;
    let o = req.as_object_mut().ok_or_else(|| ApiError::invalid("A request is a JSON object: {\"method\": \"<method>\", \"body\": {...}}."))?;
    if let Some(k) = o.keys().find(|k| *k != "method" && *k != "body") {
        return Err(ApiError::invalid(format!("Unknown key \"{k}\". A request is {{\"method\": \"<method>\", \"body\": {{...}}}}.")));
    }
    let method = o
        .get("method")
        .and_then(Value::as_str)
        .ok_or_else(|| ApiError::invalid("\"method\" is required: {\"method\": \"<method>\", \"body\": {...}}."))?
        .to_string();
    // moved out of the request, not copied
    let body = match o.remove("body") {
        None | Some(Value::Null) => json!({}),
        Some(b @ Value::Object(_)) => b,
        Some(_) => return Err(ApiError::invalid("\"body\" must be a JSON object.")),
    };

    if method.starts_with("admin") {
        return Err(ApiError::denied("The socket serves the user API only. Admin commands go through the admin socket (ddbd admin)."));
    }
    if method == "listen" {
        return Err(ApiError::invalid("listen is not served on the socket. Use GET /v1/listen over HTTP."));
    }

    if method == "login" {
        // an agent key: checked like a token, then the connection uses it
        if let Some(key) = body.get("key").and_then(Value::as_str).map(String::from) {
            let r = caller_for(db, &key).and_then(|c| Ok((c.who(), users::whoami(db, &c)?)));
            log_line(r.as_ref().map(|(w, _)| w.as_str()).unwrap_or("-"), "login", "", started.elapsed().as_millis(), r.as_ref().err().map(|e| e.code));
            let (who, v) = r?;
            *session = Some(Session { token: key, who });
            return Ok(serde_json::to_vec(&v).unwrap());
        }
        // a username and password, through the same slowdown and password-check pool as HTTP
        let user = body["username"].as_str().unwrap_or("").to_string();
        let pw = body["password"].as_str().unwrap_or("").to_string();
        if let Err(e) = users::login_gate(db, &user, ip) {
            log_line(&user, "login", "", started.elapsed().as_millis(), Some(e.code));
            return Err(e);
        }
        let _slot = rt.block_on(srv.login_slots.acquire());
        let r = users::login(db, &user, &pw, ip);
        log_line(&user, "login", "", started.elapsed().as_millis(), r.as_ref().err().map(|e| e.code));
        let v = r?;
        let token = v["token"].as_str().unwrap_or_default().to_string();
        *session = Some(Session { token, who: user });
        return Ok(serde_json::to_vec(&v).unwrap());
    }

    // a query for public records on a connection that has not signed in needs no session: nothing is looked up or
    // checked. Once signed in, it is checked as that caller like any query.
    if method == "getRecords" && session.is_none() && query::is_public_query(&body) {
        let coll = collection_of(&body);
        let res = query::get_records_public_bytes(db, &body);
        log_line("-", &method, &coll, started.elapsed().as_millis(), res.as_ref().err().map(|e| e.code));
        return res;
    }

    let Some(s) = session.as_ref() else {
        return Err(ApiError::unauthorized("Sign in first on this connection: {\"method\": \"login\", \"body\": {\"username\": ..., \"password\": ...}} or {\"method\": \"login\", \"body\": {\"key\": \"<agent key>\"}}."));
    };
    let coll = collection_of(&body);
    // run here, on this connection's thread
    let (who, res) = match caller_for(db, &s.token) {
        Err(e) => (s.who.clone(), Err(e)),
        Ok(c) => {
            let out = if method == "getRecords" {
                query::get_records_bytes(db, &c, &body)
            } else {
                dispatch(db, &c, &method, &body, ip, &s.token).map(|v| serde_json::to_vec(&v).unwrap())
            };
            (c.who(), out)
        }
    };
    log_line(&who, &method, &coll, started.elapsed().as_millis(), res.as_ref().err().map(|e| e.code));
    if method == "logout" && res.is_ok() {
        *session = None;
    }
    res
}
