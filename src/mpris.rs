//! Now playing from whatever media player is running, over MPRIS (the D-Bus
//! interface Spotify, Firefox, VLC, mpv… publish on Linux desktops).

use std::collections::HashMap;

use zbus::zvariant::{OwnedValue, Value};

const PREFIX: &str = "org.mpris.MediaPlayer2.";

fn text(v: &Value) -> Option<String> {
    match v {
        Value::Str(s) => Some(s.to_string()),
        // `xesam:artist` is a list of names.
        Value::Array(a) => {
            let names: Vec<String> = a.iter().filter_map(text).collect();
            (!names.is_empty()).then(|| names.join(", "))
        }
        Value::Value(inner) => text(inner),
        _ => None,
    }
    .filter(|s| !s.trim().is_empty())
}

/// Microseconds, which players send as either signed or unsigned.
fn micros(v: &Value) -> Option<f64> {
    match v {
        Value::I64(n) => Some(*n as f64),
        Value::U64(n) => Some(*n as f64),
        Value::I32(n) => Some(*n as f64),
        Value::U32(n) => Some(*n as f64),
        Value::F64(n) => Some(*n),
        Value::Value(inner) => micros(inner),
        _ => None,
    }
}

async fn player_proxy<'a>(conn: &zbus::Connection, name: &'a str) -> zbus::Result<zbus::Proxy<'a>> {
    zbus::proxy::Builder::new(conn)
        .destination(name)?
        .path("/org/mpris/MediaPlayer2")?
        .interface("org.mpris.MediaPlayer2.Player")?
        .cache_properties(zbus::proxy::CacheProperties::No)
        .build()
        .await
}

/// What the active player is playing, formatted like the MPD answer. `None`
/// when no player is playing or paused (or there is no session bus at all).
pub async fn query() -> Result<Option<String>, String> {
    let Ok(conn) = zbus::Connection::session().await else {
        return Ok(None);
    };
    let dbus = zbus::fdo::DBusProxy::new(&conn).await.map_err(|e| e.to_string())?;
    let names = dbus.list_names().await.map_err(|e| e.to_string())?;
    // A playing player wins over a paused one.
    let mut paused: Option<Vec<(String, String)>> = None;
    for name in names.iter().map(|n| n.as_str()).filter(|n| n.starts_with(PREFIX)) {
        // One-shot reads: no property cache (and no signal subscription) needed.
        let Ok(player) = player_proxy(&conn, name).await else {
            continue;
        };
        let Ok(status) = player.get_property::<String>("PlaybackStatus").await else {
            continue;
        };
        let state = match status.as_str() {
            "Playing" => "play",
            "Paused" => "pause",
            _ => continue,
        };
        let Ok(meta) = player.get_property::<HashMap<String, OwnedValue>>("Metadata").await else {
            continue;
        };
        let mut pairs = vec![("state".to_string(), state.to_string())];
        let mut put = |key: &str, value: Option<String>| {
            if let Some(v) = value {
                pairs.push((key.to_string(), v));
            }
        };
        let get = |key: &str| meta.get(key).and_then(|v| text(v));
        put("Title", get("xesam:title"));
        put("Artist", get("xesam:artist").or_else(|| get("xesam:albumArtist")));
        put("Album", get("xesam:album"));
        // `file` is what marks a song as loaded; fall back to the player's name.
        put("file", get("xesam:url").or_else(|| Some(name[PREFIX.len()..].to_string())));
        put("duration", meta.get("mpris:length").and_then(|v| micros(v)).map(|us| (us / 1e6).to_string()));
        // Position is optional (and not every player implements it).
        if let Ok(pos) = player.get_property::<i64>("Position").await {
            put("elapsed", Some((pos as f64 / 1e6).to_string()));
        }
        if state == "play" {
            return Ok(Some(crate::mpd::now_playing(&pairs)));
        }
        paused.get_or_insert(pairs);
    }
    Ok(paused.map(|p| crate::mpd::now_playing(&p)))
}

#[cfg(test)]
mod tests {
    /// Prints what the session's players report. Run by hand:
    /// `cargo test mpris -- --ignored --nocapture`.
    #[tokio::test]
    #[ignore = "needs a session bus with an MPRIS player"]
    async fn live_query() {
        println!("mpris: {:?}", super::query().await);
    }
}
