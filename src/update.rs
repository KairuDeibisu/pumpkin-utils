//! /update: level-2 operators queue a run of the host's update script.
//!
//! The plugin cannot run programs, so it writes `<data>/update/request`. A root
//! systemd path unit on the host notices the file, deletes it, runs
//! /usr/local/bin/update.sh and writes progress to `<data>/update/status.json`
//! as `{"id": <unix seconds>, "state": "running"|"done"|"failed", "message": "..."}`.
//! The plugin polls that file and tells online level-2+ operators when it changes.

use std::fs;

use pumpkin_plugin_api::{
    Server,
    command::{CommandError, CommandSender, ConsumedArgs},
    commands::CommandHandler,
    permission::PermissionLevel,
    text::TextComponent,
};
use serde::Deserialize;

use crate::lock;

#[derive(Deserialize)]
struct Status {
    state: String,
    #[serde(default)]
    message: String,
}

fn dir() -> String {
    format!("{}/update", lock().data_path)
}

fn read_status() -> Option<(String, Status)> {
    let raw = fs::read_to_string(format!("{}/status.json", dir())).ok()?;
    let status = serde_json::from_str(&raw).ok()?;
    Some((raw, status))
}

/// Remember the current status so a restart does not re-announce an old result.
pub fn load() -> Option<String> {
    read_status().map(|(raw, _)| raw)
}

fn is_op(level: PermissionLevel) -> bool {
    !matches!(level, PermissionLevel::Zero | PermissionLevel::One)
}

fn tell_ops(server: &Server, text: &str) {
    for player in server.get_all_players() {
        if is_op(player.get_permission_level()) {
            player.send_system_message(TextComponent::text(text), false);
        }
    }
}

pub struct Update;
impl CommandHandler for Update {
    async fn handle(
        &self,
        sender: CommandSender,
        server: Server,
        _args: ConsumedArgs,
    ) -> Result<i32, CommandError> {
        let failed = |m: &str| CommandError::CommandFailed(TextComponent::text(m));
        let dir = dir();
        let request = format!("{dir}/request");
        if fs::metadata(&request).is_ok() {
            return Err(failed("An update is already queued."));
        }
        if read_status().is_some_and(|(_, s)| s.state == "running") {
            return Err(failed("An update is already running."));
        }
        fs::create_dir_all(&dir).map_err(|_| failed("Could not queue the update."))?;
        fs::write(&request, sender.get_name()).map_err(|_| failed("Could not queue the update."))?;
        tell_ops(
            &server,
            &format!(
                "[Update] {} started a server update. Building takes several minutes; players get a 60-second warning before the restart.",
                sender.get_name()
            ),
        );
        if sender.as_player().is_none() {
            sender.send_message(TextComponent::text("Update queued."));
        }
        Ok(1)
    }
}

/// Called about once a second: announce status changes to online operators.
pub fn poll(server: &Server) {
    let Some((raw, status)) = read_status() else { return };
    {
        let mut state = lock();
        if state.update_seen.as_deref() == Some(raw.as_str()) {
            return;
        }
        state.update_seen = Some(raw);
    }
    let text = match status.state.as_str() {
        "running" if status.message.is_empty() => "[Update] Working...".to_owned(),
        "running" | "done" => format!("[Update] {}", status.message),
        _ => format!("[Update] Failed: {}", status.message),
    };
    tell_ops(server, &text);
}

/// /rollback: console only. Plain /rollback explains, /rollback confirm queues it.
/// The host runs /usr/local/libexec/pumpkin-rollback.sh, which puts back the server,
/// plugins and world from just before the most recent update.
pub struct Rollback(pub bool);
impl CommandHandler for Rollback {
    async fn handle(
        &self,
        sender: CommandSender,
        server: Server,
        _args: ConsumedArgs,
    ) -> Result<i32, CommandError> {
        let failed = |m: &str| CommandError::CommandFailed(TextComponent::text(m));
        if !matches!(
            sender.get_command_sender_type(),
            pumpkin_plugin_api::host::command::CommandSenderType::Console
        ) {
            return Err(failed("/rollback can only be run from the server console."));
        }
        if !self.0 {
            sender.send_message(TextComponent::text(
                "/rollback undoes the most recent update: it restores the previous Pumpkin build, its plugins, \
                 and the world backup taken just before that update. Everything built or changed in the world since \
                 then is lost (the current world is backed up first). Players get a 60-second warning. \
                 Run /rollback confirm to proceed.",
            ));
            return Ok(1);
        }
        let dir = dir();
        let request = format!("{dir}/rollback-request");
        if fs::metadata(&request).is_ok() || fs::metadata(format!("{dir}/request")).is_ok() {
            return Err(failed("An update or rollback is already queued."));
        }
        if read_status().is_some_and(|(_, s)| s.state == "running") {
            return Err(failed("An update or rollback is already running."));
        }
        fs::create_dir_all(&dir).map_err(|_| failed("Could not queue the rollback."))?;
        fs::write(&request, "console").map_err(|_| failed("Could not queue the rollback."))?;
        sender.send_message(TextComponent::text(
            "Rollback queued. Follow it with: journalctl -fu pumpkin-rollback",
        ));
        tell_ops(&server, "[Update] A rollback to the previous build was started from the console.");
        Ok(1)
    }
}
