//! The tab list: a header, a footer, and names with `[AFK]`, `[Owner]` or `[Mod]` and the ping.
//!
//! Chat uses another name, so none of this shows there.

use std::{
    collections::HashMap,
    sync::Mutex,
};

use pumpkin_plugin_api::{Player, Server, text::TextComponent};

use crate::{key, lock};

const OWNER: &str = "JustATempest";
// Text before the first color code is left out, even a line break.
const HEADER: &str = "\u{a7}7\n  \u{a7}6\u{a7}lPUMPKIN SMP  \n\u{a7}7smp.pumpkinmc.org\n";
/// Checks between updates of the pings and the footer, 5 seconds.
const SLOW: u64 = 5;

/// What each player has in the tab list.
static SHOWN: Mutex<Option<HashMap<String, Shown>>> = Mutex::new(None);

#[derive(Default)]
struct Shown {
    ping: Option<u32>,
    name: String,
    order: i32,
    footer: String,
}

#[derive(Clone, Copy, PartialEq)]
enum Rank {
    Player,
    Mod,
    Owner,
}

fn line(name: &str, away: bool, rank: Rank, ping: u32) -> String {
    let afk = if away { "\u{a7}8[\u{a7}7AFK\u{a7}8] " } else { "" };
    let rank = match rank {
        Rank::Owner => "\u{a7}8[\u{a7}6Owner\u{a7}8] ",
        Rank::Mod => "\u{a7}8[\u{a7}9Mod\u{a7}8] ",
        Rank::Player => "",
    };
    let color = if away { "\u{a7}7" } else { "\u{a7}f" };
    let ping = match ping {
        // Not measured yet.
        0 => String::new(),
        1..150 => format!("  \u{a7}8{ping}ms"),
        150..300 => format!("  \u{a7}e{ping}ms"),
        _ => format!("  \u{a7}c{ping}ms"),
    };
    format!("{afk}{rank}{color}{name}{ping}")
}

fn footer(online: usize, tps: f64) -> String {
    let tps = tps.min(20.0);
    format!("\u{a7}7\n  Online \u{a7}f{online}  \u{a7}8|  \u{a7}7TPS \u{a7}f{tps:.1}  \n")
}

/// A player who joins starts without all of this.
pub fn joined(id: &str) {
    if let Some(shown) = SHOWN.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        shown.remove(id);
    }
}

/// Runs every second. Only changes are sent.
pub fn update(server: &Server, players: &[Player], check: u64) {
    let away: Vec<bool> = {
        let state = lock();
        let away = |p| state.afk.get(&key(p)).is_some_and(|afk| afk.away_since.is_some());
        players.iter().map(away).collect()
    };
    let operators = server.get_op_manager();
    let slow = check % SLOW == 0;
    let now = footer(players.len(), server.get_tps());
    let mut shown = SHOWN.lock().unwrap_or_else(|e| e.into_inner());
    let mut old = shown.take().unwrap_or_default();
    let mut new = HashMap::new();
    for (player, away) in players.iter().zip(away) {
        let id = key(player);
        let mut last = old.remove(&id).unwrap_or_default();
        let ping = match last.ping {
            Some(ping) if ping != 0 && !slow => ping,
            _ => player.get_ping(),
        };
        let name = player.get_name();
        let rank = if name == OWNER {
            Rank::Owner
        } else if operators.is_op(player.get_id()) {
            Rank::Mod
        } else {
            Rank::Player
        };
        let name = line(&name, away, rank, ping);
        if last.ping != Some(ping) {
            player.set_tab_list_latency(ping as i32);
            last.ping = Some(ping);
        }
        if last.name != name {
            player.set_tab_list_name(Some(TextComponent::from_legacy_string(&name)));
            last.name = name;
        }
        // The highest is at the top. Everyone starts at 0.
        if last.order != rank as i32 || last.footer.is_empty() {
            last.order = rank as i32;
            player.set_tab_list_order(last.order);
        }
        if last.footer.is_empty() || (slow && last.footer != now) {
            player.set_tab_list_header_footer(
                TextComponent::from_legacy_string(HEADER),
                TextComponent::from_legacy_string(&now),
            );
            last.footer.clone_from(&now);
        }
        new.insert(id, last);
    }
    *shown = Some(new);
}

#[cfg(test)]
mod tests {
    use super::{Rank, footer, line};

    fn plain(text: &str) -> String {
        let mut parts = text.split('\u{a7}');
        let first = parts.next().unwrap_or_default().to_owned();
        first + &parts.map(|part| &part[1..]).collect::<String>()
    }

    #[test]
    fn lines() {
        let line = |name, away, rank, ping| plain(&line(name, away, rank, ping));
        assert_eq!(line("Bob", false, Rank::Player, 0), "Bob");
        assert_eq!(line("Bob", false, Rank::Player, 34), "Bob  34ms");
        assert_eq!(line("Bob", true, Rank::Mod, 300), "[AFK] [Mod] Bob  300ms");
        assert_eq!(line("Ann", false, Rank::Owner, 1), "[Owner] Ann  1ms");
        assert_eq!(plain(&footer(2, 20.03)), "\n  Online 2  |  TPS 20.0  \n");
    }
}
