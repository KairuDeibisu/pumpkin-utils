//! Tells the mod AppleSkin a player's saturation and exhaustion, as its server side does.
//!
//! Without this the mod can only guess: the game is told the saturation when hunger or health
//! changes, and never the exhaustion.

use std::{
    collections::HashMap,
    sync::{Mutex, MutexGuard},
};

use pumpkin_plugin_api::{
    Context, EventHandler, Server,
    events::{EventPriority, EventRef, PlayerLeaveEvent, PlayerRegisterChannelEvent},
};

use crate::key;

const SATURATION: &str = "appleskin:saturation";
const EXHAUSTION: &str = "appleskin:exhaustion";

/// Who has the mod, and the saturation and exhaustion it was told.
static VIEWERS: Mutex<Option<HashMap<String, Known>>> = Mutex::new(None);

#[derive(Default)]
struct Known {
    saturation: Option<f32>,
    exhaustion: Option<f32>,
}

fn viewers() -> MutexGuard<'static, Option<HashMap<String, Known>>> {
    VIEWERS.lock().unwrap_or_else(|e| e.into_inner())
}

impl Known {
    /// What to send. The game forgets both on respawning or changing worlds, so `all` repeats them.
    fn update(&mut self, all: bool, saturation: f32, exhaustion: f32) -> Vec<(&'static str, f32)> {
        let mut out = Vec::new();
        if all || self.saturation != Some(saturation) {
            self.saturation = Some(saturation);
            out.push((SATURATION, saturation));
        }
        if all || self.exhaustion.is_none_or(|old| (old - exhaustion).abs() >= 0.01) {
            self.exhaustion = Some(exhaustion);
            out.push((EXHAUSTION, exhaustion));
        }
        out
    }
}

/// Mods say which channels they read when joining.
struct Register;
impl EventHandler<PlayerRegisterChannelEvent> for Register {
    async fn handle(&self, _: Server, event: EventRef<'_, PlayerRegisterChannelEvent>) {
        let Ok(event) = event.get() else { return };
        if event.channel == SATURATION {
            viewers().get_or_insert_default().insert(key(&event.player), Known::default());
        }
    }
}

struct Leave;
impl EventHandler<PlayerLeaveEvent> for Leave {
    async fn handle(&self, _: Server, event: EventRef<'_, PlayerLeaveEvent>) {
        let Ok(event) = event.get() else { return };
        viewers().get_or_insert_default().remove(&key(&event.player));
    }
}

pub fn register(context: &Context) {
    context.register_event_handler(Register, EventPriority::Normal, false);
    context.register_event_handler(Leave, EventPriority::Normal, false);
}

pub async fn tick(server: &Server, all: bool) {
    if viewers().as_ref().is_none_or(HashMap::is_empty) {
        return;
    }
    for player in server.get_all_players() {
        let changed = {
            let mut viewers = viewers();
            let Some(known) = viewers.as_mut().and_then(|v| v.get_mut(&key(&player))) else {
                continue;
            };
            known.update(all, player.get_saturation(), player.get_exhaustion())
        };
        let Some(java) = player.as_java() else { continue };
        for (channel, value) in changed {
            java.send_custom_payload(channel.into(), value.to_be_bytes().to_vec()).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_changes_are_sent() {
        let mut known = Known::default();
        let both = |s, e| vec![(SATURATION, s), (EXHAUSTION, e)];
        assert_eq!(known.update(false, 5.0, 0.0), both(5.0, 0.0));
        assert!(known.update(false, 5.0, 0.005).is_empty());
        // Small steps add up.
        assert_eq!(known.update(false, 5.0, 0.012), [(EXHAUSTION, 0.012)]);
        assert_eq!(known.update(false, 4.0, 0.012), [(SATURATION, 4.0)]);
        assert_eq!(known.update(true, 4.0, 0.012), both(4.0, 0.012));
    }
}
