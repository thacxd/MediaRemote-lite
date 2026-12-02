#[cfg(not(target_os = "linux"))]
compile_error!("MediaRemote Lite requires Linux");

use std::{
    collections::BTreeSet,
    env, io::{self, BufReader, Read, Write},
    net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream, UdpSocket},
    process::{Command, Stdio},
    sync::{Arc, Mutex, atomic::{AtomicUsize, Ordering}},
    thread, time::{Duration, Instant},
};

const PORT: u16 = 8765;
const PAGE: &str = include_str!("remote.html");
const CSP: &str = include_str!("csp.txt");
const WP: &str = "@DEFAULT_AUDIO_SINK@";
const PA: &str = "@DEFAULT_SINK@";
const USAGE: &str = "Usage: mediaremote-lite --allow IPV4 [IPV4 ...]";

fn run(program: &str, args: &[&str]) -> io::Result<String> {
    let output = Command::new("timeout")
        .args(["--kill-after=1s", "2s", program]).args(args)
        .env("LC_ALL", "C").stdin(Stdio::null()).output()?;
    if !output.status.success() {
        return Err(io::Error::other(format!("{program}: {} {}", output.status,
            String::from_utf8_lossy(&output.stderr).trim())));
    }
    String::from_utf8(output.stdout).map_err(io::Error::other)
}

fn pulse_targets(output: &str, step: i32) -> io::Result<Vec<String>> {
    // pactl prints raw volume / percent / dB for each channel.
    let tokens: Vec<_> = output.split_whitespace().collect();
    let delta = if step > 0 { 1311i64 } else { -1311i64 }; // 2% of PA_VOLUME_NORM (65536)
    let targets: Vec<_> = tokens.windows(3).filter_map(|w| {
        if w[1] != "/" || !w[2].ends_with('%') { return None; }
        let level = w[0].parse::<u32>().ok()?;
        Some((i64::from(level) + delta).clamp(0, 65536).to_string())
    }).collect();
    if targets.is_empty() { return Err(io::Error::other("Cannot read PulseAudio volume")); }
    Ok(targets)
}

fn volume(step: i32) -> io::Result<()> {
    // Fall back only if the read probe fails; never repeat a failed write.
    if run("wpctl", &["get-volume", WP]).is_ok() {
        let amount = if step > 0 { "2%+" } else { "2%-" };
        run("wpctl", &["set-volume", "--limit", "1.0", WP, amount])?;
    } else {
        let levels = pulse_targets(&run("pactl", &["get-sink-volume", PA])?, step)?;
        let mut args = vec!["set-sink-volume", PA];
        args.extend(levels.iter().map(String::as_str));
        run("pactl", &args)?;
    }
    Ok(())
}

fn read_headers(stream: &TcpStream) -> io::Result<String> {
    // Bounded HTTP/1.x request headers; no request body or keep-alive needed.
    let mut reader = BufReader::new(stream);
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut bytes = Vec::new();
    let mut byte = [0];
    while bytes.len() < 8192 {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() { break; }
        stream.set_read_timeout(Some(left))?;
        reader.read_exact(&mut byte)?;
        bytes.push(byte[0]);
        if bytes.ends_with(b"\r\n\r\n") {
            return String::from_utf8(bytes).map_err(io::Error::other);
        }
    }
    Err(io::Error::other("Request headers too large or slow"))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Route { Page, Play, Up, Down }

fn route(request: &str, host: &str) -> Result<Route, u16> {
    let mut lines = request.strip_suffix("\r\n\r\n").ok_or(400u16)?.split("\r\n");
    let mut first = lines.next().ok_or(400u16)?.split(' ');
    let method = first.next().ok_or(400u16)?;
    let path = first.next().ok_or(400u16)?;
    if !matches!(first.next(), Some("HTTP/1.1" | "HTTP/1.0")) || first.next().is_some() {
        return Err(400);
    }
    let mut seen_host = None;
    let mut origin = None;
    let mut marker = None;
    let mut length = None;
    for (i, line) in lines.enumerate() {
        if i >= 48 { return Err(400); }
        let (key, value) = line.split_once(':').ok_or(400u16)?;
        if key.is_empty() || !key.bytes().all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
            || value.bytes().any(|b| b < 32 && b != b'\t' || b == 127) { return Err(400); }
        let value = value.trim_matches(|c| c == ' ' || c == '\t');
        let slot = if key.eq_ignore_ascii_case("host") { &mut seen_host }
            else if key.eq_ignore_ascii_case("origin") { &mut origin }
            else if key.eq_ignore_ascii_case("x-media-remote") { &mut marker }
            else if key.eq_ignore_ascii_case("content-length") { &mut length }
            else if key.eq_ignore_ascii_case("transfer-encoding") { return Err(400); }
            else { continue; };
        if slot.replace(value).is_some() { return Err(400); }
    }
    if seen_host != Some(host) { return Err(403); }
    if length.is_some_and(|n| n != "0") { return Err(400); }
    if method == "GET" { return if path == "/" { Ok(Route::Page) } else { Err(404) }; }
    if method != "POST" { return Err(405); }
    if origin != Some(format!("http://{host}").as_str()) || marker != Some("1") { return Err(403); }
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
    let host = stream.local_addr()?.to_string();
    let request = match read_headers(&stream) { Ok(r) => r, Err(_) => return reply(&mut stream, 400, "Invalid request.") };
    let action = match route(&request, &host) {
        Ok(Route::Page) => return reply(&mut stream, 200, PAGE),
        Ok(action) => action,
        Err(status) => return reply(&mut stream, status, "Request rejected."),
    };
    // Browser serializes taps; reject overlapping commands from another client.
    let guard = match lock.try_lock() { Ok(guard) => guard,
        Err(_) => return reply(&mut stream, 409, "Another command is in progress."), };
    let result = match action {
        Route::Play => run("playerctl", &["play-pause"]).map(|_| ()),
        Route::Up => volume(2), Route::Down => volume(-2), Route::Page => unreachable!(),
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
    if args.first().map(String::as_str) != Some("--allow") || args.len() < 2 {
        return Err(io::Error::other(USAGE));
    }
    let allowed: BTreeSet<Ipv4Addr> = args[1..].iter().map(|ip| ip.parse())
        .collect::<Result<_, _>>().map_err(|_| io::Error::other("Invalid whitelist IPv4 address"))?;
    let listener = TcpListener::bind((Ipv4Addr::UNSPECIFIED, PORT))?;
    let mut urls = BTreeSet::new();
    for peer in &allowed {
        if let Ok(socket) = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)) {
            if socket.connect((*peer, PORT)).is_ok() {
                if let Ok(addr) = socket.local_addr() { urls.insert(addr.ip()); }
            }
        }
    }
    println!("Allowed IPv4 addresses: {allowed:?}");
    for ip in urls { println!("Open http://{ip}:{PORT}/"); }
    println!("Run as your logged-in desktop user. Ctrl+C to stop. Trusted LAN only.");
    let lock = Arc::new(Mutex::new(()));
    let active = Arc::new(AtomicUsize::new(0));
    for connection in listener.incoming() {
        let stream = match connection { Ok(s) => s, Err(e) => { eprintln!("Accept: {e}"); continue; } };
        if !matches!(stream.peer_addr(), Ok(SocketAddr::V4(peer)) if allowed.contains(peer.ip())) { continue; }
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
        assert_eq!(route("GET / HTTP/1.1\r\nHost: 127.0.0.1:8765\r\n\r\n", host), Ok(Route::Page));
        for (path, expected) in [("play", Route::Play), ("up", Route::Up), ("down", Route::Down)] {
            let request = format!("POST /{path} HTTP/1.1\r\nHost: {host}\r\nOrigin: http://{host}\r\nX-Media-Remote: 1\r\nContent-Length: 0\r\n\r\n");
            assert_eq!(route(&request, host), Ok(expected));
            assert_eq!(route(&request.replace("Origin: http://127.0.0.1:8765", "Origin: http://evil.example"), host), Err(403));
            assert_eq!(route(&request.replace("Content-Length: 0", "Content-Length: 1"), host), Err(400));
            assert_eq!(route(&request.replace("Content-Length: 0", "Transfer-Encoding: chunked"), host), Err(400));
            assert_eq!(route(&request.replace("Content-Length: 0", "Host: 127.0.0.1:8765"), host), Err(400));
        }
    }
    #[test] fn pulse_levels() {
        let data = "Volume: front-left: 65536 / 100% / 0.00 dB, front-right: 0 / 0% / -inf dB";
        assert_eq!(pulse_targets(data, 2).unwrap(), vec!["65536", "1311"]);
        assert_eq!(pulse_targets(data, -2).unwrap(), vec!["64225", "0"]);
        assert!(pulse_targets("invalid", 2).is_err());
    }
}
