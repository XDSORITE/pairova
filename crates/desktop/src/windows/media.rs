//! Media sessions (whatever shows up in the Windows volume flyout) and the main volume.

use crate::daemon::{Act, Hub};
use serde_json::{json, Value};
use std::{collections::HashSet, sync::Mutex};
use windows::{
    Foundation::TypedEventHandler,
    Media::Control::{
        GlobalSystemMediaTransportControlsSession as Session, GlobalSystemMediaTransportControlsSessionManager as Manager,
        GlobalSystemMediaTransportControlsSessionPlaybackStatus as Status,
    },
    Win32::{
        Media::Audio::{eConsole, eRender, Endpoints::IAudioEndpointVolume, IMMDeviceEnumerator, MMDeviceEnumerator},
        System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_ALL, COINIT_MULTITHREADED},
    },
};

pub struct Media {
    hub: Hub,
    manager: Mutex<Option<Manager>>,
    watched: Mutex<HashSet<String>>,
}

impl Media {
    pub fn new(hub: Hub) -> Self {
        Self { hub, manager: Mutex::new(None), watched: Default::default() }
    }

    /// Created on first use, so nothing runs until a device connects.
    fn sessions(&self) -> windows::core::Result<Vec<Session>> {
        let mut m = self.manager.lock().unwrap();
        if m.is_none() {
            let new = Manager::RequestAsync()?.join()?;
            let hub = self.hub.clone();
            new.SessionsChanged(&TypedEventHandler::new(move |_, _| {
                hub.act(Act::MediaChanged);
                Ok(())
            }))?;
            *m = Some(new);
        }
        let list: Vec<Session> = m.as_ref().expect("set above").GetSessions()?.into_iter().collect();
        let mut watched = self.watched.lock().unwrap();
        let ids: HashSet<String> = list.iter().map(id).collect();
        watched.retain(|w| ids.contains(w));
        for s in &list {
            if watched.insert(id(s)) {
                let hub = self.hub.clone();
                s.MediaPropertiesChanged(&TypedEventHandler::new(move |_, _| {
                    hub.act(Act::MediaChanged);
                    Ok(())
                }))?;
                let hub = self.hub.clone();
                s.PlaybackInfoChanged(&TypedEventHandler::new(move |_, _| {
                    hub.act(Act::MediaChanged);
                    Ok(())
                }))?;
            }
        }
        Ok(list)
    }

    pub fn state(&self) -> Value {
        let mut players: Vec<Value> = self.sessions().unwrap_or_default().iter().filter_map(|s| describe(s).ok()).collect();
        players.sort_by_key(|p| p["playing"] != true);
        json!({"players": players, "volume": volume()})
    }

    pub fn act(&self, player: &str, act: &str) {
        let Some(s) = self.sessions().unwrap_or_default().into_iter().find(|s| id(s) == player) else { return };
        let r = match act {
            "play_pause" => s.TryTogglePlayPauseAsync(),
            "next" => s.TrySkipNextAsync(),
            "prev" => s.TrySkipPreviousAsync(),
            "stop" => s.TryStopAsync(),
            _ => return,
        };
        let _ = r.and_then(|r| r.join());
    }
}

fn id(s: &Session) -> String {
    s.SourceAppUserModelId().map(|h| h.to_string_lossy()).unwrap_or_default()
}

fn describe(s: &Session) -> windows::core::Result<Value> {
    let p = s.TryGetMediaPropertiesAsync()?.join()?;
    let id = id(s);
    // "Spotify.exe", or "Vendor.App_hash!App" for Store apps.
    let name = id.split('!').next().unwrap_or("").trim_end_matches(".exe").split('_').next().unwrap_or("").rsplit('.').next().unwrap_or("").to_string();
    Ok(json!({
        "name": name,
        "id": id,
        "title": p.Title()?.to_string_lossy(),
        "artist": p.Artist()?.to_string_lossy(),
        "playing": s.GetPlaybackInfo()?.PlaybackStatus()? == Status::Playing,
    }))
}

fn endpoint() -> windows::core::Result<IAudioEndpointVolume> {
    // SAFETY: COM is initialised on this thread first; a second call is harmless.
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let e: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        e.GetDefaultAudioEndpoint(eRender, eConsole)?.Activate(CLSCTX_ALL, None)
    }
}

fn volume() -> Option<u32> {
    // SAFETY: a valid interface pointer.
    let v = unsafe { endpoint().ok()?.GetMasterVolumeLevelScalar().ok()? };
    Some((v * 100.0).round() as u32)
}

pub fn set_volume(level: u32) {
    if let Ok(e) = endpoint() {
        // SAFETY: a valid interface pointer, and the event context may be null.
        let _ = unsafe { e.SetMasterVolumeLevelScalar(level.min(100) as f32 / 100.0, std::ptr::null()) };
    }
}
