//! `/mpd` and `/np`: ask a Music Player Daemon (or, on Linux, whatever
//! MPRIS player is running) what it is playing.
//!
//! One short-lived conversation per request, on a spawned task; the
//! formatted answer comes back as an [`MpdMsg`], like an upload result.

use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::sync::mpsc;

const DEFAULT_PORT: u16 = 6600;
const TIMEOUT: Duration = Duration::from_secs(5);
/// The answer when no song is loaded.
pub const NOTHING: &str = "nothing playing";

pub struct MpdMsg {
    pub net: usize,
    pub buf: usize,
    /// Announce the song to the buffer (`/mpd say`) instead of only showing it.
    pub say: bool,
    pub result: Result<String, String>,
}

/// Where a now-playing request looks.
pub enum Source {
    /// The MPD server at this address (`/mpd`).
    Mpd(String),
    /// A running MPRIS player first, then the MPD server if one is set (`/np`).
    Any(Option<String>),
}

/// True where `/np` can find a player without an MPD server configured.
pub const HAS_MPRIS: bool = cfg!(target_os = "linux");

async fn ask(source: Source) -> Result<String, String> {
    match source {
        Source::Mpd(addr) => query(&addr).await,
        Source::Any(addr) => {
            #[cfg(target_os = "linux")]
            match crate::mpris::query().await {
                Ok(Some(song)) => return Ok(song),
                // With an MPD to fall back on, an MPRIS failure isn't the answer.
                Err(e) if addr.is_none() => return Err(e),
                _ => {}
            }
            match addr {
                Some(addr) => query(&addr).await,
                None => Ok(NOTHING.to_string()),
            }
        }
    }
}

/// Spawn a now-playing query.
pub fn spawn(tx: mpsc::Sender<MpdMsg>, net: usize, buf: usize, say: bool, source: Source) {
    tokio::spawn(async move {
        let result = match tokio::time::timeout(TIMEOUT, ask(source)).await {
            Ok(r) => r,
            Err(_) => Err("no answer (timed out)".to_string()),
        };
        let _ = tx.send(MpdMsg { net, buf, say, result }).await;
    });
}

/// Split `[password@]host[:port]` into its parts, the port defaulting to 6600.
/// Also accepts it written as a URI (`mpd://host:port/`).
pub fn parse_addr(addr: &str) -> Option<(Option<&str>, &str, u16)> {
    let addr = addr.trim();
    let addr = ["mpd://", "tcp://"].iter().find_map(|s| addr.strip_prefix(s)).unwrap_or(addr);
    let addr = addr.trim_end_matches('/');
    let (password, hostport) = match addr.rsplit_once('@') {
        Some((p, h)) => (Some(p).filter(|p| !p.is_empty()), h),
        None => (None, addr),
    };
    let (host, port) = match hostport.rsplit_once(':') {
        // A bare IPv6 address has colons but no port.
        Some((h, p)) if !h.contains(':') || h.ends_with(']') => (h, p.parse().ok()?),
        _ => (hostport, DEFAULT_PORT),
    };
    let host = host.trim_start_matches('[').trim_end_matches(']');
    (!host.is_empty() && !host.contains(char::is_whitespace)).then_some((password, host, port))
}

async fn query(addr: &str) -> Result<String, String> {
    let (password, host, port) = parse_addr(addr).ok_or("bad address")?;
    let stream = TcpStream::connect((host, port)).await.map_err(|e| e.to_string())?;
    let (rd, mut wr) = stream.into_split();
    let mut lines = BufReader::new(rd).lines();
    let mut next = async || -> Result<String, String> {
        lines.next_line().await.map_err(|e| e.to_string())?.ok_or_else(|| "connection closed".to_string())
    };
    let hello = next().await?;
    if !hello.starts_with("OK MPD") {
        return Err("not an MPD server".into());
    }
    let mut cmd = String::new();
    if let Some(p) = password {
        cmd.push_str(&format!("password \"{}\"\n", p.replace('\\', "\\\\").replace('"', "\\\"")));
    }
    cmd.push_str("command_list_begin\nstatus\ncurrentsong\ncommand_list_end\n");
    wr.write_all(cmd.as_bytes()).await.map_err(|e| e.to_string())?;
    // One `OK` closes the password command, the next the command list.
    let mut pending = 1 + usize::from(password.is_some());
    let mut pairs = Vec::new();
    while pending > 0 {
        let line = next().await?;
        if line == "OK" {
            pending -= 1;
        } else if let Some(err) = line.strip_prefix("ACK ") {
            // `[code@index] {command} message`
            let msg = err.rsplit_once("} ").map_or(err, |(_, m)| m);
            return Err(msg.to_string());
        } else if let Some((k, v)) = line.split_once(": ") {
            pairs.push((k.to_string(), v.to_string()));
        }
    }
    let _ = wr.write_all(b"close\n").await;
    Ok(now_playing(&pairs))
}

fn clock(secs: f64) -> String {
    let s = secs as u64;
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, s % 3600 / 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

/// One line describing what the `status` + `currentsong` answers say.
pub fn now_playing(pairs: &[(String, String)]) -> String {
    let get = |key: &str| {
        pairs.iter().find(|(k, _)| k.eq_ignore_ascii_case(key)).map(|(_, v)| v.as_str()).filter(|v| !v.is_empty())
    };
    let state = get("state").unwrap_or("stop");
    if state == "stop" || get("file").is_none() {
        return NOTHING.to_string();
    }
    // A radio stream has a station `Name` and often no artist; a file without
    // tags falls back to its name.
    let title = get("Title").map(str::to_string).unwrap_or_else(|| {
        let file = get("file").unwrap_or_default();
        file.rsplit('/').next().unwrap_or(file).to_string()
    });
    let mut out = match get("Artist").or(get("AlbumArtist")).or(get("Name")) {
        Some(artist) => format!("{artist} – {title}"),
        None => title,
    };
    if let Some(album) = get("Album") {
        out.push_str(&format!(" ({album})"));
    }
    let secs = |key: &str| get(key).and_then(|v| v.parse::<f64>().ok());
    match (secs("elapsed"), secs("duration").filter(|d| *d > 0.0)) {
        (Some(e), Some(d)) => out.push_str(&format!(" [{}/{}]", clock(e), clock(d))),
        (Some(e), None) => out.push_str(&format!(" [{}]", clock(e))),
        _ => {}
    }
    if state == "pause" {
        out.push_str(" (paused)");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pairs(kv: &[(&str, &str)]) -> Vec<(String, String)> {
        kv.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
    }

    #[test]
    fn addresses() {
        assert_eq!(parse_addr("master.local:6660"), Some((None, "master.local", 6660)));
        assert_eq!(parse_addr("master.local"), Some((None, "master.local", 6600)));
        assert_eq!(parse_addr("s3cret@10.0.0.2:6601"), Some((Some("s3cret"), "10.0.0.2", 6601)));
        assert_eq!(parse_addr("[::1]:6601"), Some((None, "::1", 6601)));
        assert_eq!(parse_addr("::1"), Some((None, "::1", 6600)));
        assert_eq!(parse_addr("mpd://radio.example.org:6601/"), Some((None, "radio.example.org", 6601)));
        assert_eq!(parse_addr("mpd://pw@10.0.0.2"), Some((Some("pw"), "10.0.0.2", 6600)));
        assert_eq!(parse_addr("host:port"), None);
        assert_eq!(parse_addr(""), None);
    }

    #[test]
    fn describes_a_playing_song() {
        let p = pairs(&[
            ("state", "play"),
            ("elapsed", "83.4"),
            ("duration", "296.0"),
            ("file", "music/a/b.flac"),
            ("Artist", "Boards of Canada"),
            ("Title", "Roygbiv"),
            ("Album", "Music Has the Right to Children"),
        ]);
        assert_eq!(now_playing(&p), "Boards of Canada – Roygbiv (Music Has the Right to Children) [1:23/4:56]");
    }

    #[test]
    fn untagged_files_streams_pause_and_stop() {
        let p = pairs(&[("state", "pause"), ("elapsed", "5"), ("file", "dir/some song.mp3")]);
        assert_eq!(now_playing(&p), "some song.mp3 [0:05] (paused)");
        let p = pairs(&[("state", "play"), ("file", "http://radio/stream"), ("Name", "Radio 3"), ("Title", "Live set")]);
        assert_eq!(now_playing(&p), "Radio 3 – Live set");
        assert_eq!(now_playing(&pairs(&[("state", "stop")])), "nothing playing");
    }

    #[tokio::test]
    async fn talks_to_a_server() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            sock.write_all(b"OK MPD 0.23.5\n").await.unwrap();
            let mut lines = BufReader::new(&mut sock).lines();
            let mut seen = Vec::new();
            while let Some(l) = lines.next_line().await.unwrap() {
                let end = l == "command_list_end";
                seen.push(l);
                if end {
                    break;
                }
            }
            assert_eq!(seen[0], "password \"pw\"");
            sock.write_all(b"OK\nstate: play\nelapsed: 1.0\nduration: 61.0\nfile: x.mp3\nArtist: A\nTitle: T\nOK\n")
                .await
                .unwrap();
        });
        assert_eq!(query(&format!("pw@127.0.0.1:{port}")).await.unwrap(), "A – T [0:01/1:01]");
    }

    #[tokio::test]
    async fn reports_server_errors() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            sock.write_all(b"OK MPD 0.23.5\nACK [4@0] {status} you don't have permission for \"status\"\n")
                .await
                .unwrap();
            tokio::time::sleep(Duration::from_millis(200)).await;
        });
        let err = query(&format!("127.0.0.1:{port}")).await.unwrap_err();
        assert_eq!(err, "you don't have permission for \"status\"");
    }
}
