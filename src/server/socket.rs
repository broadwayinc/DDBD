//! The socket: the user API without HTTP, for app servers on the same machine (or network).
//!
//! One TCP connection is one signed-in user or agent key. Each request is one line of JSON,
//! `{"method": "<method>", "body": {...}}`, with the same methods and bodies as `POST /v1/<method>`; each answer is
//! one line of JSON, the same JSON the HTTP API answers with, in the order the requests came. The first request
//! signs in: `login` with `{username, password}` (or `{key}` for an agent key). Every request after that runs as
//! that user, checked exactly as over HTTP (the session or key is looked up again each time, so a revoked key or
//! an ended session stops working at once). The web admin's `admin...` methods are never served here, and admin
//! commands stay on the admin socket. Off unless `socket_port` is set.

use super::http::{caller_for, collection_of, dispatch, log_line, stopped, Server};
use crate::engine::{query, users};
use crate::error::{ApiError, ApiResult};
use serde_json::{json, Value};
use std::net::SocketAddr;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};

pub async fn serve(srv: Arc<Server>, listener: TcpListener, mut stop: tokio::sync::watch::Receiver<bool>) {
    loop {
        let (stream, peer) = tokio::select! {
            r = listener.accept() => match r {
                Ok(x) => x,
                Err(e) => { super::log(format!("{}  socket accept failed: {e}", super::clock())); continue; }
            },
            _ = stopped(&mut stop) => break,
        };
        let _ = stream.set_nodelay(true);
        // counted with the HTTP connections, so a stop waits for the request in hand here too
        srv.db.stats.connections.fetch_add(1, Ordering::Relaxed);
        let srv = srv.clone();
        tokio::spawn(async move {
            connection(&srv, stream, peer).await;
            srv.db.stats.connections.fetch_sub(1, Ordering::Relaxed);
        });
    }
}

/// What a connection is signed in as: the session token from `login`, or the agent key.
struct Session {
    token: String,
    who: String,
}

async fn connection(srv: &Arc<Server>, stream: TcpStream, peer: SocketAddr) {
    let ip = peer.ip().to_string();
    let (r, mut w) = stream.into_split();
    let mut lines = BufReader::new(r).lines();
    let mut stop = srv.stop.clone();
    let mut session: Option<Session> = None;
    loop {
        let line = tokio::select! {
            l = lines.next_line() => match l {
                Ok(Some(l)) => l,
                _ => break,
            },
            // a stopping server lets the request in hand finish, then closes the connection
            _ = stopped(&mut stop) => break,
        };
        if line.trim().is_empty() {
            continue;
        }
        let mut out = match request(srv, &line, &mut session, &ip).await {
            Ok(bytes) => bytes,
            Err(e) => serde_json::to_vec(&json!({"error": {"code": e.code, "message": e.message}})).unwrap(),
        };
        out.push(b'\n');
        if w.write_all(&out).await.is_err() {
            break;
        }
    }
    let _ = w.shutdown().await;
}

async fn request(srv: &Arc<Server>, line: &str, session: &mut Option<Session>, ip: &str) -> ApiResult<Vec<u8>> {
    let db = srv.db.clone();
    db.stats.requests.fetch_add(1, Ordering::Relaxed);
    let started = std::time::Instant::now();
    let req: Value = serde_json::from_str(line).map_err(|e| {
        ApiError::invalid(format!("The line is not valid JSON ({e}). Send one request per line: {{\"method\": \"<method>\", \"body\": {{...}}}}."))
    })?;
    let o = req.as_object().ok_or_else(|| ApiError::invalid("A request is a JSON object: {\"method\": \"<method>\", \"body\": {...}}."))?;
    if let Some(k) = o.keys().find(|k| *k != "method" && *k != "body") {
        return Err(ApiError::invalid(format!("Unknown key \"{k}\". A request is {{\"method\": \"<method>\", \"body\": {{...}}}}.")));
    }
    let method = o
        .get("method")
        .and_then(Value::as_str)
        .ok_or_else(|| ApiError::invalid("\"method\" is required: {\"method\": \"<method>\", \"body\": {...}}."))?
        .to_string();
    let body = match o.get("body") {
        None | Some(Value::Null) => json!({}),
        Some(b @ Value::Object(_)) => b.clone(),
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
            let d2 = db.clone();
            let k2 = key.clone();
            let r = tokio::task::spawn_blocking(move || -> ApiResult<(String, Value)> {
                let c = caller_for(&d2, &k2)?;
                Ok((c.who(), users::whoami(&d2, &c)?))
            })
            .await
            .unwrap_or_else(|e| Err(ApiError::internal(e.to_string())));
            log_line(r.as_ref().map(|(w, _)| w.as_str()).unwrap_or("-"), "login", "", started.elapsed().as_millis(), r.as_ref().err().map(|e| e.code));
            let (who, v) = r?;
            *session = Some(Session { token: key, who });
            return Ok(serde_json::to_vec(&v).unwrap());
        }
        // a username and password, through the same slowdown and password-check pool as HTTP
        let user = body["username"].as_str().unwrap_or("").to_string();
        let pw = body["password"].as_str().unwrap_or("").to_string();
        if let Err(e) = users::login_gate(&db, &user, ip) {
            log_line(&user, "login", "", started.elapsed().as_millis(), Some(e.code));
            return Err(e);
        }
        let _slot = srv.login_slots.acquire().await;
        let d2 = db.clone();
        let (u2, ip2) = (user.clone(), ip.to_string());
        let r = tokio::task::spawn_blocking(move || users::login(&d2, &u2, &pw, &ip2))
            .await
            .unwrap_or_else(|e| Err(ApiError::internal(e.to_string())));
        log_line(&user, "login", "", started.elapsed().as_millis(), r.as_ref().err().map(|e| e.code));
        let v = r?;
        let token = v["token"].as_str().unwrap_or_default().to_string();
        *session = Some(Session { token, who: user });
        return Ok(serde_json::to_vec(&v).unwrap());
    }

    let Some(s) = session.as_ref() else {
        return Err(ApiError::unauthorized("Sign in first on this connection: {\"method\": \"login\", \"body\": {\"username\": ..., \"password\": ...}} or {\"method\": \"login\", \"body\": {\"key\": \"<agent key>\"}}."));
    };
    let (d2, m2, token, ip2) = (db.clone(), method.clone(), s.token.clone(), ip.to_string());
    let coll = collection_of(&body);
    let r = tokio::task::spawn_blocking(move || -> (String, ApiResult<Vec<u8>>) {
        let c = match caller_for(&d2, &token) {
            Ok(c) => c,
            Err(e) => return (String::new(), Err(e)),
        };
        let out = if m2 == "getRecords" {
            query::get_records_bytes(&d2, &c, &body)
        } else {
            dispatch(&d2, &c, &m2, &body, &ip2, &token).map(|v| serde_json::to_vec(&v).unwrap())
        };
        (c.who(), out)
    })
    .await
    .unwrap_or_else(|e| (String::new(), Err(ApiError::internal(format!("request failed: {e}")))));
    let (who, res) = r;
    let who = if who.is_empty() { s.who.clone() } else { who };
    log_line(&who, &method, &coll, started.elapsed().as_millis(), res.as_ref().err().map(|e| e.code));
    if method == "logout" && res.is_ok() {
        *session = None;
    }
    res
}
