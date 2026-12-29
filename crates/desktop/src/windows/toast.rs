//! Windows notifications.

use super::{store, AUMID};
use crate::daemon::{Act, Hub};
use std::{collections::HashMap, sync::Mutex};
use windows::{
    core::{Interface, HSTRING},
    Data::Xml::Dom::XmlDocument,
    Foundation::TypedEventHandler,
    UI::Notifications::{ToastActivatedEventArgs, ToastDismissalReason, ToastDismissedEventArgs, ToastNotification, ToastNotificationManager, ToastNotifier},
};

pub struct Toasts {
    hub: Hub,
    notifier: Option<ToastNotifier>,
    /// Kept alive so their click handlers keep working.
    live: Mutex<HashMap<String, ToastNotification>>,
}

fn esc(s: &str) -> String {
    let s: String = s.chars().filter(|c| *c >= ' ' || *c == '\n').take(1000).collect();
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

impl Toasts {
    pub fn new(hub: Hub) -> Self {
        let notifier = match store::family() {
            Some(_) => ToastNotificationManager::CreateToastNotifier(),
            None => ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(AUMID)),
        }
        .ok();
        Self { hub, notifier, live: Default::default() }
    }

    pub fn show(&self, key: &str, title: &str, body: &str, actions: &[(&str, &str)]) {
        let _ = self.try_show(key, title, body, actions);
    }

    fn try_show(&self, key: &str, title: &str, body: &str, actions: &[(&str, &str)]) -> windows::core::Result<()> {
        let Some(n) = &self.notifier else { return Ok(()) };
        self.close(key);
        let buttons: String = actions.iter().map(|(id, l)| format!("<action content=\"{}\" arguments=\"{}\"/>", esc(l), esc(id))).collect();
        let xml = format!(
            "<toast launch=\"default\"><visual><binding template=\"ToastGeneric\"><text>{}</text><text>{}</text></binding></visual><actions>{buttons}</actions></toast>",
            esc(title),
            esc(body)
        );
        let doc = XmlDocument::new()?;
        doc.LoadXml(&HSTRING::from(xml))?;
        let t = ToastNotification::CreateToastNotification(&doc)?;
        let (hub, k) = (self.hub.clone(), key.to_string());
        t.Activated(&TypedEventHandler::new(move |_, a: windows::core::Ref<windows::core::IInspectable>| {
            let arg = a.as_ref().and_then(|a| a.cast::<ToastActivatedEventArgs>().ok()).and_then(|a| a.Arguments().ok()).unwrap_or_default();
            hub.act(Act::NoteClicked(k.clone(), arg.to_string_lossy()));
            Ok(())
        }))?;
        let (hub, k) = (self.hub.clone(), key.to_string());
        t.Dismissed(&TypedEventHandler::new(move |_, a: windows::core::Ref<ToastDismissedEventArgs>| {
            if a.as_ref().and_then(|a| a.Reason().ok()) == Some(ToastDismissalReason::UserCanceled) {
                hub.act(Act::NoteClosed(k.clone()));
            }
            Ok(())
        }))?;
        n.Show(&t)?;
        let mut live = self.live.lock().unwrap();
        if live.len() > 100 {
            live.clear();
        }
        live.insert(key.into(), t);
        Ok(())
    }

    pub fn close(&self, key: &str) {
        let t = self.live.lock().unwrap().remove(key);
        if let (Some(n), Some(t)) = (&self.notifier, t) {
            let _ = n.Hide(&t);
        }
    }
}
