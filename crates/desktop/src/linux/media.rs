//! Media players through MPRIS, and volume through PipeWire or PulseAudio.

use crate::daemon::{Act, Hub};
use futures_util::StreamExt;
use serde_json::{json, Value};
use std::collections::HashMap;
use zbus::{Connection, MatchRule, MessageStream, OwnedVariant};

const PREFIX: &str = "org.mpris.MediaPlayer2.";
const PATH: &str = "/org/mpris/MediaPlayer2";
const PLAYER: &str = "org.mpris.MediaPlayer2.Player";
const PROPS: &str = "org.freedesktop.DBus.Properties";

/// Players announce changes themselves, so this costs nothing while they are quiet.
pub async fn watch(bus: Connection, hub: Hub) {
    let rule = MatchRule::builder().msg_type(zbus::message::Type::Signal).interface(PROPS).path(PATH).build();
    let Ok(rule) = rule else { return };
    let Ok(mut s) = MessageStream::for_match_rule(rule, &bus, None).await else { return };
    while let Some(m) = s.next().await {
        if m.is_ok() {
            hub.act(Act::MediaChanged);
        }
    }
}

fn string(v: Option<&OwnedVariant>) -> String {
    v.and_then(|v| v.try_clone().ok()).and_then(|v| String::try_from(v).ok()).unwrap_or_default()
}

pub async fn state(bus: &Connection) -> Value {
    let mut players = vec![];
    for name in names(bus).await {
        let r = bus.call_method(Some(name.as_str()), PATH, Some(PROPS), "GetAll", &(PLAYER,)).await;
        let Some(p) = r.ok().and_then(|m| m.body().deserialize::<HashMap<String, OwnedVariant>>().ok()) else { continue };
        let meta: HashMap<String, OwnedVariant> = p.get("Metadata").and_then(|v| v.try_clone().ok()).and_then(|v| v.try_into().ok()).unwrap_or_default();
        let artist: Vec<String> = meta.get("xesam:artist").and_then(|v| v.try_clone().ok()).and_then(|v| v.try_into().ok()).unwrap_or_default();
        let id = name.trim_start_matches(PREFIX);
        players.push(json!({
            "id": id,
            "name": id.split('.').next().unwrap_or(id),
            "title": string(meta.get("xesam:title")),
            "artist": artist.join(", "),
            "playing": string(p.get("PlaybackStatus")) == "Playing",
        }));
    }
    // Whatever is playing comes first.
    players.sort_by_key(|p| p["playing"] != true);
    json!({"players": players, "volume": volume().await})
}

async fn names(bus: &Connection) -> Vec<String> {
    let r = bus.call_method(Some("org.freedesktop.DBus"), "/org/freedesktop/DBus", Some("org.freedesktop.DBus"), "ListNames", &()).await;
    let all: Vec<String> = r.ok().and_then(|m| m.body().deserialize().ok()).unwrap_or_default();
    // playerctld mirrors the other players and would show up twice.
    all.into_iter().filter(|n| n.starts_with(PREFIX) && !n.ends_with(".playerctld")).collect()
}

pub async fn act(bus: &Connection, player: &str, act: &str) {
    let method = match act {
        "play_pause" => "PlayPause",
        "next" => "Next",
        "prev" => "Previous",
        "stop" => "Stop",
        _ => return,
    };
    // Only names that really are media players, since `player` comes from another device.
    let Some(name) = names(bus).await.into_iter().find(|n| n.trim_start_matches(PREFIX) == player) else { return };
    let _ = bus.call_method(Some(name.as_str()), PATH, Some(PLAYER), method, &()).await;
}

async fn run(cmd: &'static str, args: Vec<String>) -> Option<String> {
    tokio::task::spawn_blocking(move || {
        let o = std::process::Command::new(cmd).args(args).stdin(std::process::Stdio::null()).output().ok()?;
        o.status.success().then(|| String::from_utf8_lossy(&o.stdout).into_owned())
    })
    .await
    .ok()?
}

async fn volume() -> Option<u32> {
    let s = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    if let Some(o) = run("wpctl", s(&["get-volume", "@DEFAULT_AUDIO_SINK@"])).await {
        // "Volume: 0.45"
        let v: f32 = o.split_whitespace().nth(1)?.parse().ok()?;
        return Some((v * 100.0).round().min(100.0) as u32);
    }
    let o = run("pactl", s(&["get-sink-volume", "@DEFAULT_SINK@"])).await?;
    let end = o.find('%')?;
    o[..end].rsplit(' ').next()?.parse::<u32>().ok().map(|v| v.min(100))
}

pub async fn set_volume(level: u32) {
    let v = format!("{level}%");
    if run("wpctl", vec!["set-volume".into(), "@DEFAULT_AUDIO_SINK@".into(), v.clone()]).await.is_none() {
        run("pactl", vec!["set-sink-volume".into(), "@DEFAULT_SINK@".into(), v]).await;
    }
}
