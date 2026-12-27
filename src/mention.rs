//! Highlights `@name` in chat and plays a sound, only for the player who is mentioned.

use pumpkin_plugin_api::{
    Context, EventHandler, Player, Server,
    events::{EventPriority, EventRef, PlayerChatViewerEvent},
    host::sounds::{Sound, SoundCategory},
    text::TextComponent,
};
use serde_json::{Value, json};

struct Highlight;

impl EventHandler<PlayerChatViewerEvent> for Highlight {
    async fn handle(&self, server: Server, event: EventRef<'_, PlayerChatViewerEvent>) {
        let Ok(mut chat) = event.get() else { return };
        let name = chat.viewer.get_name();
        if chat.cancelled || find(&chat.message.get_text(), &name, &[]).is_none() {
            return;
        }
        let others: Vec<String> = server.get_all_players().iter().map(Player::get_name).collect();
        let Ok(mut text) = serde_json::from_str(&chat.rendered.to_json()) else { return };
        if !highlight(&mut text, &name, &others) {
            return;
        }
        let Ok(rendered) = TextComponent::from_json(&text.to_string()) else { return };
        chat.rendered = rendered;
        if chat.player.get_id() != chat.viewer.get_id() {
            chat.viewer.play_sound(Sound::BlockNoteBlockPling, SoundCategory::Players, 1.0, 1.5);
        }
        _ = event.set(chat);
    }
}

pub fn register(context: &Context) {
    context.register_viewer_renderer(Highlight, EventPriority::Normal);
}

/// Whether `text` starts with `name`, and the name ends there.
fn starts(text: &str, name: &str) -> bool {
    let (Some(start), Some(rest)) = (text.get(..name.len()), text.get(name.len()..)) else {
        return false;
    };
    let word = |c: char| c.is_alphanumeric() || c == '_';
    let mut rest = rest.chars();
    start.to_lowercase() == name.to_lowercase()
        && match rest.next() {
            Some('#') => false,
            // The end of a sentence, but not of `@name.other`.
            Some('.') => !rest.next().is_some_and(word),
            next => !next.is_some_and(word),
        }
}

/// Where `@name` is. Bedrock names have spaces, so `@Ann Lee` doesn't mention Ann if Ann Lee is on.
fn find(text: &str, name: &str, others: &[String]) -> Option<(usize, usize)> {
    text.match_indices('@').map(|(at, _)| at).find_map(|at| {
        let inside = text[..at].chars().next_back().is_some_and(|c| c.is_alphanumeric() || c == '_');
        let after = &text[at + 1..];
        let longer = |other: &String| other.len() > name.len() && starts(after, other);
        (!inside && starts(after, name) && !others.iter().any(longer))
            .then_some((at, at + 1 + name.len()))
    })
}

/// Splits the texts of a component around the mentions. Returns whether there were any.
fn highlight(component: &mut Value, name: &str, others: &[String]) -> bool {
    match component {
        Value::String(text) => {
            let Some(parts) = split(text, name, others) else { return false };
            *component = json!({"text": "", "extra": parts});
            true
        }
        Value::Array(parts) => {
            parts.iter_mut().fold(false, |found, part| highlight(part, name, others) || found)
        }
        Value::Object(fields) => {
            let mut found = false;
            if let Some(extra) = fields.get_mut("extra") {
                found = highlight(extra, name, others);
            }
            let parts = fields
                .get("text")
                .and_then(Value::as_str)
                .and_then(|text| split(text, name, others));
            if let Some(mut parts) = parts {
                if let Some(Value::Array(extra)) = fields.remove("extra") {
                    parts.extend(extra);
                }
                fields.insert("text".into(), "".into());
                fields.insert("extra".into(), parts.into());
                found = true;
            }
            found
        }
        _ => false,
    }
}

fn split(mut text: &str, name: &str, others: &[String]) -> Option<Vec<Value>> {
    let mut parts = Vec::new();
    while let Some((start, end)) = find(text, name, others) {
        if start > 0 {
            parts.push(json!({"text": text[..start]}));
        }
        parts.push(json!({"text": text[start..end], "color": "gold", "bold": true}));
        text = &text[end..];
    }
    if parts.is_empty() {
        return None;
    }
    if !text.is_empty() {
        parts.push(json!({"text": text}));
    }
    Some(parts)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_whole_names_only() {
        let found = |text| find(text, "Ann", &["Ann".into(), "Ann Lee".into()]).is_some();
        for text in ["@Ann", "hi @ann!", "@ANN.", "(@Ann)", "é @Ann, hi", "@Bob @Ann"] {
            assert!(found(text), "{text}");
        }
        for text in ["Ann", "@Anna", "@Ann_1", "me@Ann", "@Ann.b", "@Ann#12", "@Ann Lee", "@", "@é", ""] {
            assert!(!found(text), "{text}");
        }
    }

    #[test]
    fn only_the_mention_changes() {
        let mut chat = json!({"text": "", "extra": [
            {"text": "<Bob> "},
            {"text": "hi @Ann and @ann!", "italic": true, "extra": ["x"]},
        ]});
        assert!(highlight(&mut chat, "Ann", &[]));
        assert_eq!(chat, json!({"text": "", "extra": [
            {"text": "<Bob> "},
            {"text": "", "italic": true, "extra": [
                {"text": "hi "},
                {"text": "@Ann", "color": "gold", "bold": true},
                {"text": " and "},
                {"text": "@ann", "color": "gold", "bold": true},
                {"text": "!"},
                "x",
            ]},
        ]}));
        let before = chat.clone();
        assert!(!highlight(&mut chat, "Bob", &[]));
        assert_eq!(chat, before);
        let mut plain = json!("@Ann");
        assert!(highlight(&mut plain, "Ann", &[]));
        assert_eq!(plain["extra"][0]["color"], "gold");
    }
}
