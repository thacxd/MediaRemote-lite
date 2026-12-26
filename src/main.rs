#[cfg(not(target_os = "linux"))]
compile_error!("MediaRemote Lite requires Linux");

use std::{
    env, io::{self, Read, Write},
    net::{Ipv4Addr, TcpListener, TcpStream},
    process::{Command, Stdio},
    sync::{Arc, Mutex, atomic::{AtomicUsize, Ordering}},
    thread, time::{Duration, Instant},
};

const PORT: u16 = 8765;
const PAGE: &str = include_str!("remote.html");
const CSP: &str = include_str!("csp.txt");
const WP: &str = "@DEFAULT_AUDIO_SINK@";
const USAGE: &str = "Usage: mediaremote-lite";

fn run(program: &str, args: &[&str]) -> io::Result<()> {
    let status = Command::new("timeout")
        .args(["--kill-after=1s", "2s", program]).args(args)
        .stdin(Stdio::null()).stdout(Stdio::null()).status()?;
    if !status.success() {
        return Err(io::Error::other(format!("{program}: {status}")));
    }
    Ok(())
}

fn volume(amount: &str) -> io::Result<()> {
    run("wpctl", &["set-volume", "--limit", "1.0", WP, amount])
}

fn read_headers(mut stream: &TcpStream) -> io::Result<String> {
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut buffer = [0; 8192];
    let mut used: usize = 0;
    while used < buffer.len() {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() { break; }
        stream.set_read_timeout(Some(left))?;
        let count = stream.read(&mut buffer[used..])?;
        if count == 0 { break; }
        // A header terminator can start in the last three bytes of the previous read.
        let start = used.saturating_sub(3);
        used += count;
        if let Some(pos) = buffer[start..used].windows(4).position(|w| w == b"\r\n\r\n") {
            return String::from_utf8(buffer[..start + pos + 4].to_vec()).map_err(io::Error::other);
        }
    }
    Err(io::Error::other("Incomplete request headers"))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Route { Page, Play, Up, Down }

fn route(request: &str) -> Result<Route, u16> {
    let mut lines = request.strip_suffix("\r\n\r\n").ok_or(400u16)?.split("\r\n");
    let mut first = lines.next().ok_or(400u16)?.split(' ');
    let method = first.next().ok_or(400u16)?;
    let path = first.next().ok_or(400u16)?;
    if !matches!(first.next(), Some("HTTP/1.1" | "HTTP/1.0")) || first.next().is_some() {
        return Err(400);
    }
    let mut host = None;
    let mut origin = None;
    let mut marker = None;
    let mut length = None;
    for (i, line) in lines.enumerate() {
        if i >= 48 { return Err(400); }
        let (key, value) = line.split_once(':').ok_or(400u16)?;
        if key.is_empty() || !key.bytes().all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
            || value.bytes().any(|b| b < 32 && b != b'\t' || b == 127) { return Err(400); }
        let value = value.trim_matches(|c| c == ' ' || c == '\t');
        let slot = if key.eq_ignore_ascii_case("host") { &mut host }
            else if key.eq_ignore_ascii_case("origin") { &mut origin }
            else if key.eq_ignore_ascii_case("x-media-remote") { &mut marker }
            else if key.eq_ignore_ascii_case("content-length") { &mut length }
            else if key.eq_ignore_ascii_case("transfer-encoding") { return Err(400); }
            else { continue; };
        if slot.replace(value).is_some() { return Err(400); }
    }
    let host = host.filter(|host| !host.is_empty()).ok_or(400u16)?;
    if length.is_some_and(|n| n != "0") { return Err(400); }
    if method == "GET" { return if path == "/" { Ok(Route::Page) } else { Err(404) }; }
    if method != "POST" { return Err(405); }
    let origin_matches = matches!(
        origin.and_then(|value| value.split_once("://")),
        Some(("http" | "https", authority)) if authority.eq_ignore_ascii_case(host)
    );
    if !origin_matches || marker != Some("1") { return Err(403); }
    match path { "/play" => Ok(Route::Play), "/up" => Ok(Route::Up), "/down" => Ok(Route::Down), _ => Err(404) }
}

fn reply(stream: &mut TcpStream, status: u16, body: &str) -> io::Result<()> {
    let reason = match status { 200 => "OK", 204 => "No Content", 400 => "Bad Request",
        403 => "Forbidden", 404 => "Not Found", 405 => "Method Not Allowed",
        409 => "Conflict", _ => "Service Unavailable" };
    let mut header = format!("HTTP/1.1 {status} {reason}\r\nConnection: close\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nX-Frame-Options: DENY\r\nReferrer-Policy: no-referrer\r\n");
    if status == 200 { header.push_str(&format!("Content-Security-Policy: {CSP}\r\n")); }
    if status == 405 { header.push_str("Allow: GET, POST\r\n"); }
    if status != 204 {
        let mime = if status == 200 { "text/html; charset=utf-8" } else { "text/plain; charset=utf-8" };
        header.push_str(&format!("Content-Type: {mime}\r\nContent-Length: {}\r\n", body.len()));
    }
    header.push_str("\r\n");
    stream.write_all(header.as_bytes())?;
    stream.write_all(body.as_bytes())
}

fn handle(mut stream: TcpStream, lock: &Mutex<()>) -> io::Result<()> {
    stream.set_write_timeout(Some(Duration::from_secs(3)))?;
    let request = match read_headers(&stream) { Ok(r) => r, Err(_) => return reply(&mut stream, 400, "Invalid request.") };
    let action = match route(&request) {
        Ok(Route::Page) => return reply(&mut stream, 200, PAGE),
        Ok(action) => action,
        Err(status) => return reply(&mut stream, status, "Request rejected."),
    };
    // Browser serializes taps; reject overlapping commands from another client.
    let guard = match lock.try_lock() { Ok(guard) => guard,
        Err(_) => return reply(&mut stream, 409, "Another command is in progress."), };
    let result = match action {
        Route::Play => run("playerctl", &["play-pause"]),
        Route::Up => volume("2%+"), Route::Down => volume("2%-"), Route::Page => unreachable!(),
    };
    drop(guard);
    match result { Ok(()) => reply(&mut stream, 204, ""), Err(err) => {
        eprintln!("{action:?}: {err}"); reply(&mut stream, 503, "Command failed. Check the PC terminal.")
    } }
}

struct Slot(Arc<AtomicUsize>);
impl Drop for Slot { fn drop(&mut self) { self.0.fetch_sub(1, Ordering::Relaxed); } }

fn main() -> io::Result<()> {
    let args: Vec<_> = env::args().skip(1).collect();
    if args == ["--help"] || args == ["-h"] { println!("{USAGE}"); return Ok(()); }
    if !args.is_empty() { return Err(io::Error::other(USAGE)); }
    let listener = TcpListener::bind((Ipv4Addr::UNSPECIFIED, PORT))?;
    println!("Listening on TCP port {PORT}. Open http://<hostname-or-IPv4>:{PORT}/ in your browser.");
    println!("Run as your logged-in desktop user. Ctrl+C to stop.");
    let lock = Arc::new(Mutex::new(()));
    let active = Arc::new(AtomicUsize::new(0));
    for connection in listener.incoming() {
        let stream = match connection { Ok(s) => s, Err(e) => { eprintln!("Accept: {e}"); continue; } };
        if active.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| (n < 16).then_some(n + 1)).is_err() { continue; }
        let slot = Slot(active.clone());
        let lock = lock.clone();
        if let Err(e) = thread::Builder::new().spawn(move || { let _slot = slot; let _ = handle(stream, &lock); }) {
            eprintln!("Connection thread: {e}");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn routes() {
        let host = "127.0.0.1:8765";
        assert_eq!(route("GET / HTTP/1.1\r\nHost: 127.0.0.1:8765\r\n\r\n"), Ok(Route::Page));
        for (path, expected) in [("play", Route::Play), ("up", Route::Up), ("down", Route::Down)] {
            let request = format!("POST /{path} HTTP/1.1\r\nHost: {host}\r\nOrigin: http://{host}\r\nX-Media-Remote: 1\r\nContent-Length: 0\r\n\r\n");
            assert_eq!(route(&request), Ok(expected));
            assert_eq!(route(&request.replace("Origin: http://127.0.0.1:8765", "Origin: http://evil.example")), Err(403));
            assert_eq!(route(&request.replace("Content-Length: 0", "Content-Length: 1")), Err(400));
            assert_eq!(route(&request.replace("Content-Length: 0", "Transfer-Encoding: chunked")), Err(400));
            assert_eq!(route(&request.replace("Content-Length: 0", "Host: 127.0.0.1:8765")), Err(400));
        }
    }
}
