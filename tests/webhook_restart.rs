//! Duplicate and conflict detection across a real `serve` restart.

mod common;

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use common::{ADMIN_TOKEN, WEBHOOK_SECRET, bin};
use hmac::{Hmac, KeyInit, Mac};
use serde_json::{Value, json};
use sha2::Sha256;
use tempfile::TempDir;

const START_TIMEOUT: Duration = Duration::from_secs(10);
const IO_TIMEOUT: Duration = Duration::from_secs(10);
const BODY: &str = r#"{"eventId":"evt_restart","type":"booking.created","city":"Hoboken","occurredAt":"2026-03-08T23:59:30Z"}"#;
const CHANGED: &str = r#"{"eventId":"evt_restart","type":"booking.created","city":"Santa Monica","occurredAt":"2026-03-08T23:59:30Z"}"#;

/// Kills the server when dropped, so a failed assertion never leaks it.
struct Server(Child);

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn sign(body: &[u8]) -> String {
    let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(WEBHOOK_SECRET.as_bytes()).unwrap();
    mac.update(body);
    format!("sha256={}", hex::encode(mac.finalize().into_bytes()))
}

fn free_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind a free port");
    listener.local_addr().unwrap().port()
}

/// Starts `serve` on `port` over `db_path` and waits until it accepts
/// connections.
fn start_serve(port: u16, db_path: &Path) -> Server {
    let child = Command::new(bin())
        .arg("serve")
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("PORT", port.to_string())
        .env("RALLY_DB_PATH", db_path)
        .env("RALLY_ADMIN_TOKEN", ADMIN_TOKEN)
        .env("RALLY_WEBHOOK_SECRET", WEBHOOK_SECRET)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn serve");
    let mut server = Server(child);
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let started = Instant::now();
    loop {
        if TcpStream::connect_timeout(&addr, Duration::from_millis(200)).is_ok() {
            return server;
        }
        if let Some(status) = server.0.try_wait().expect("poll serve") {
            panic!("serve exited early with {status}");
        }
        assert!(started.elapsed() < START_TIMEOUT, "serve did not start within 10 s");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Posts `body` signed with the test secret, using a minimal HTTP/1.1 client
/// with `Connection: close`. Returns the status and the parsed JSON body.
fn post(port: u16, body: &str) -> (u16, Value) {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect");
    stream.set_read_timeout(Some(IO_TIMEOUT)).unwrap();
    stream.set_write_timeout(Some(IO_TIMEOUT)).unwrap();
    let request = format!(
        "POST /webhooks/bookings HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nX-Rally-Signature: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        sign(body.as_bytes()),
        body.len()
    );
    stream.write_all(request.as_bytes()).expect("write request");
    let mut response = Vec::new();
    stream.read_to_end(&mut response).expect("read response");
    let response = String::from_utf8(response).expect("UTF-8 response");
    let (head, payload) = response.split_once("\r\n\r\n").expect("response head");
    let status: u16 = head
        .split(' ')
        .nth(1)
        .and_then(|code| code.parse().ok())
        .expect("status code");
    (status, serde_json::from_str(payload).expect("JSON response body"))
}

#[test]
fn duplicates_and_conflicts_survive_a_restart() {
    let dir = TempDir::new().unwrap();
    let db_path = dir.path().join("rally.db");

    let port = free_port();
    let first = start_serve(port, &db_path);
    assert_eq!(post(port, BODY), (202, json!({"status": "accepted"})));
    drop(first);

    let port = free_port();
    let _second = start_serve(port, &db_path);
    assert_eq!(post(port, BODY), (200, json!({"status": "duplicate"})));
    assert_eq!(post(port, CHANGED), (409, json!({"error": "event_conflict"})));

    let conn = rusqlite::Connection::open(&db_path).unwrap();
    let (rows, body): (i64, Vec<u8>) = conn
        .query_row(
            "SELECT count(*), body FROM events WHERE event_id = 'evt_restart'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(rows, 1);
    assert_eq!(body, BODY.as_bytes());
}
