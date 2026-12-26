//! /freecam: a spectator camera that leaves a mannequin behind.
//!
//! The camera can't enter blocks, can't go more than `RANGE` blocks from the mannequin, and
//! (outside the Nether) can't go below the surface where no sky light reaches. Any damage to the
//! mannequin ends freecam and is dealt to the player at the mannequin's spot.

use std::{
    collections::HashMap,
    fs,
};

use pumpkin_plugin_api::{
    EntityType, EventHandler, EventRef, Player, Server,
    command::{CommandError, CommandSender, ConsumedArgs},
    commands::CommandHandler,
    common::{BlockPos, GameMode},
    damage_types_wit::DamageType,
    events::{EntityDamageEvent, PlayerJoinEvent, PlayerLeaveEvent},
    text::TextComponent,
    uuid,
    world::{EquipmentSlot, HeightmapType, World},
};
use serde::{Deserialize, Serialize};

use crate::{Location, current, key, lock, msg, player_only};

const RANGE: f64 = 128.0;
const STEP: f64 = 0.25;
const HALF_WIDTH: f64 = 0.299;
const HEIGHTS: [f64; 3] = [0.05, 0.9, 1.75];

#[derive(Clone, Serialize, Deserialize)]
pub struct Session {
    anchor: Location,
    mode: u8,
    mannequin: String,
    #[serde(skip)]
    mannequin_id: Option<i64>,
    #[serde(skip)]
    last_valid: Option<(f64, f64, f64)>,
    /// Set when the player logged out mid-freecam; re-applied when they join again.
    #[serde(default)]
    restored: bool,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Orphan {
    world: String,
    world_name: Option<String>,
    mannequin: String,
}

#[derive(Default)]
pub struct FreecamState {
    pub sessions: HashMap<String, Session>,
    pub orphans: Vec<Orphan>,
    shapes: HashMap<u16, Vec<((f64, f64, f64), (f64, f64, f64))>>,
}

#[derive(Serialize, Deserialize, Default)]
struct Saved {
    sessions: HashMap<String, Session>,
    orphans: Vec<Orphan>,
}

fn failed(message: &str) -> CommandError {
    CommandError::CommandFailed(TextComponent::text(message))
}

fn mode_to_u8(mode: GameMode) -> u8 {
    match mode {
        GameMode::Survival => 0,
        GameMode::Creative => 1,
        GameMode::Adventure => 2,
        GameMode::Spectator => 3,
    }
}
fn mode_from_u8(mode: u8) -> GameMode {
    match mode {
        1 => GameMode::Creative,
        2 => GameMode::Adventure,
        _ => GameMode::Survival,
    }
}

pub fn active(id: &str) -> bool {
    lock().freecam.sessions.get(id).is_some_and(|s| !s.restored)
}

pub fn load(data_path: &str) -> FreecamState {
    let saved: Saved = fs::read_to_string(format!("{data_path}/freecam.json"))
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default();
    FreecamState {
        sessions: saved
            .sessions
            .into_iter()
            .map(|(id, mut s)| {
                // After a crash or restart, every session is finished on the player's next join.
                s.restored = true;
                (id, s)
            })
            .collect(),
        orphans: saved.orphans,
        shapes: HashMap::new(),
    }
}

fn persist() {
    let (path, saved) = {
        let state = lock();
        (
            state.data_path.clone(),
            Saved {
                sessions: state.freecam.sessions.clone(),
                orphans: state.freecam.orphans.clone(),
            },
        )
    };
    let Ok(bytes) = serde_json::to_vec(&saved) else { return };
    let file = format!("{path}/freecam.json");
    let tmp = format!("{file}.tmp");
    let _ = fs::create_dir_all(&path)
        .and_then(|()| fs::write(&tmp, bytes))
        .and_then(|()| fs::rename(&tmp, &file));
}

fn find_world(server: &Server, location: &Location) -> Option<World> {
    if let Some(name) = &location.world_name {
        server
            .get_all_worlds()
            .into_iter()
            .find(|w| w.get_name() == *name && w.get_dimension() == location.world)
    } else {
        server.get_world_by_name(&location.world)
    }
}

// ---- entering ----

fn snbt_string(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for c in value.chars() {
        if c == '"' || c == '\\' {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('"');
    out
}

/// Gives the mannequin the player's own skin. The plugin API can't set a mannequin
/// profile directly, so this goes through `/data merge entity` as the console with a
/// full profile (id, name and the signed `textures` property). Players without a
/// textures property (offline-mode or some Bedrock clients) get a name-only profile,
/// which the client resolves from Mojang.
async fn apply_skin(server: &Server, player: &Player, mannequin: &str) {
    let id = player.get_id();
    let ints = [
        (id.high >> 32) as u32 as i32,
        id.high as u32 as i32,
        (id.low >> 32) as u32 as i32,
        id.low as u32 as i32,
    ];
    let mut profile = format!(
        "id:[I;{},{},{},{}],name:{}",
        ints[0],
        ints[1],
        ints[2],
        ints[3],
        snbt_string(&player.get_name())
    );
    if let Some(skin) = player.get_skin() {
        profile.push_str(&format!(",properties:[{{name:\"textures\",value:{}", snbt_string(&skin.value)));
        if let Some(signature) = &skin.signature {
            profile.push_str(&format!(",signature:{}", snbt_string(signature)));
        }
        profile.push_str("}]");
    }
    server
        .execute_command(
            format!("data merge entity {mannequin} {{profile:{{{profile}}}}}"),
            pumpkin_plugin_api::server::CommandSender::Console,
        )
        .await;
}

pub struct Toggle;
impl CommandHandler for Toggle {
    async fn handle(
        &self,
        sender: CommandSender,
        server: Server,
        _args: ConsumedArgs,
    ) -> Result<i32, CommandError> {
        let player = player_only(&sender)?;
        if active(&key(&player)) {
            leave(&server, &player, None, "You left freecam.").await;
            return Ok(1);
        }
        enter(&server, &player).await?;
        Ok(1)
    }
}

pub struct Exit;
impl CommandHandler for Exit {
    async fn handle(
        &self,
        sender: CommandSender,
        server: Server,
        _args: ConsumedArgs,
    ) -> Result<i32, CommandError> {
        let player = player_only(&sender)?;
        if !active(&key(&player)) {
            return Err(failed("You're not in freecam."));
        }
        leave(&server, &player, None, "You left freecam.").await;
        Ok(1)
    }
}

async fn enter(server: &Server, player: &Player) -> Result<(), CommandError> {
    let mode = player.get_gamemode();
    if mode == GameMode::Spectator {
        return Err(failed("You can't use freecam while in spectator mode."));
    }
    let entity = player.as_entity();
    if entity.get_vehicle().is_some() {
        return Err(failed("Get off what you're riding first."));
    }
    if entity.is_dead() {
        return Err(failed("You can't use freecam right now."));
    }
    let anchor = current(player);
    let world = player.get_world();
    let nether = world.get_dimension().ends_with("the_nether");
    let mut shapes = std::mem::take(&mut lock().freecam.shapes);
    let ok = allowed(&world, nether, anchor.pos, anchor.pos, &mut shapes);
    lock().freecam.shapes = shapes;
    if !ok {
        return Err(failed("You can't start freecam here. Move somewhere open to the sky first."));
    }
    let mannequin = world.spawn_entity(EntityType::Mannequin, anchor.pos).await;
    mannequin.set_rotation(anchor.yaw, anchor.pitch);
    mannequin.set_custom_name(TextComponent::text(&player.get_name()));
    mannequin.set_custom_name_visible(true);
    apply_skin(server, player, &uuid::to_string(mannequin.get_uuid())).await;
    if let Some(living) = mannequin.as_living() {
        // Display copies only: the real items stay in the player's inventory.
        let inventory = player.get_inventory();
        for (slot, item) in [
            (EquipmentSlot::Head, inventory.get_helmet()),
            (EquipmentSlot::Chest, inventory.get_chestplate()),
            (EquipmentSlot::Legs, inventory.get_leggings()),
            (EquipmentSlot::Feet, inventory.get_boots()),
            (EquipmentSlot::MainHand, inventory.get_main_hand()),
            (EquipmentSlot::OffHand, inventory.get_off_hand()),
        ] {
            if let Some(item) = item {
                living.set_equipment(slot, Some(item.clone().await)).await;
            }
        }
    }
    {
        let mut state = lock();
        state.freecam.sessions.insert(
            key(player),
            Session {
                anchor: anchor.clone(),
                mode: mode_to_u8(mode),
                mannequin: uuid::to_string(mannequin.get_uuid()),
                mannequin_id: Some(i64::from(mannequin.get_id())),
                last_valid: Some(anchor.pos),
                restored: false,
            },
        );
    }
    persist();
    player.set_gamemode(GameMode::Spectator).await;
    msg(player, "Freecam on. Run /freecam or /exit to return. If your body is hurt, you'll be pulled back.");
    Ok(())
}

// ---- leaving ----

/// Ends a session: puts the player where the mannequin stands, restores their game mode,
/// removes the mannequin and applies `damage` if the mannequin was hurt.
async fn leave(server: &Server, player: &Player, damage: Option<(f32, DamageType)>, message: &str) {
    let Some(session) = lock().freecam.sessions.remove(&key(player)) else { return };
    let world = find_world(server, &session.anchor).unwrap_or_else(|| player.get_world());
    let mut pos = session.anchor.pos;
    let mut removed = false;
    if let Some(mannequin) = uuid::parse(&session.mannequin).and_then(|id| world.get_entity_by_uuid(id)) {
        if !mannequin.is_dead() {
            pos = mannequin.get_position();
        }
        mannequin.remove();
        removed = true;
    }
    if !removed {
        lock().freecam.orphans.push(Orphan {
            world: session.anchor.world.clone(),
            world_name: session.anchor.world_name.clone(),
            mannequin: session.mannequin.clone(),
        });
    }
    persist();
    player
        .teleport(pos, Some(session.anchor.yaw), Some(session.anchor.pitch), world)
        .await;
    player.set_gamemode(mode_from_u8(session.mode)).await;
    if let Some((amount, kind)) = damage {
        player.damage(amount, kind).await;
    }
    msg(player, message);
}

pub struct DamageWatch;
impl EventHandler<EntityDamageEvent> for DamageWatch {
    async fn handle(&self, _server: Server, event: EventRef<'_, EntityDamageEvent>) {
        let Ok(data) = event.get() else { return };
        let id = i64::from(data.entity_id);
        let owner = {
            let state = lock();
            state
                .freecam
                .sessions
                .iter()
                .find(|(_, s)| !s.restored && s.mannequin_id == Some(id))
                .map(|(owner, _)| owner.clone())
        };
        let Some(owner) = owner else { return };
        // The mannequin never takes the hit; the player does, once they're back in their body.
        let _ = event.update(|e| e.cancelled = true);
        let (amount, kind) = (data.damage, data.damage_type);
        pumpkin_plugin_api::scheduler::schedule_delayed_task(1, move |server| async move {
            if let Some(player) = uuid::parse(&owner).and_then(|id| server.get_player_by_uuid(id)) {
                leave(&server, &player, Some((amount, kind)), "Your body was hurt, so you were pulled out of freecam.").await;
            }
        });
    }
}

pub struct LeaveWatch;
impl EventHandler<PlayerLeaveEvent> for LeaveWatch {
    async fn handle(&self, server: Server, event: EventRef<'_, PlayerLeaveEvent>) {
        let Ok(event) = event.get() else { return };
        let id = key(&event.player);
        let Some(session) = lock().freecam.sessions.get(&id).cloned() else { return };
        if session.restored {
            return;
        }
        leave(&server, &event.player, None, "You left freecam.").await;
        // In case the player's save was written before the restore, finish it again on join.
        let mut restored = session;
        restored.restored = true;
        lock().freecam.sessions.insert(id, restored);
        persist();
    }
}

pub struct JoinWatch;
impl EventHandler<PlayerJoinEvent> for JoinWatch {
    async fn handle(&self, _server: Server, event: EventRef<'_, PlayerJoinEvent>) {
        let Ok(event) = event.get() else { return };
        let id = key(&event.player);
        let Some(session) = lock().freecam.sessions.get(&id).cloned() else { return };
        pumpkin_plugin_api::scheduler::schedule_delayed_task(5, move |server| async move {
            let Some(player) = uuid::parse(&id).and_then(|u| server.get_player_by_uuid(u)) else { return };
            if player.get_gamemode() == GameMode::Spectator {
                // They're still a camera (crash, or the logout restore wasn't saved).
                let mut s = session;
                s.restored = false;
                lock().freecam.sessions.insert(id.clone(), s);
                leave(&server, &player, None, "You were returned from freecam.").await;
            } else {
                lock().freecam.sessions.remove(&id);
                persist();
            }
        });
    }
}

// ---- per-tick camera limits ----

fn collides(world: &World, shapes: &mut HashMap<u16, Vec<((f64, f64, f64), (f64, f64, f64))>>, x: f64, y: f64, z: f64) -> bool {
    let block = BlockPos { x: x.floor() as i32, y: y.floor() as i32, z: z.floor() as i32 };
    let state = world.get_block_state_id(block);
    let boxes = shapes.entry(state).or_insert_with(|| {
        world
            .get_block_state(block)
            .collision_shapes
            .iter()
            .map(|b| (b.min, b.max))
            .collect()
    });
    let (fx, fy, fz) = (x - x.floor(), y - y.floor(), z - z.floor());
    boxes.iter().any(|(min, max)| {
        fx >= min.0 && fx <= max.0 && fy >= min.1 && fy <= max.1 && fz >= min.2 && fz <= max.2
    })
}

fn allowed(world: &World, nether: bool, anchor: (f64, f64, f64), p: (f64, f64, f64), shapes: &mut HashMap<u16, Vec<((f64, f64, f64), (f64, f64, f64))>>) -> bool {
    let (x, y, z) = p;
    let d = ((x - anchor.0).powi(2) + (y - anchor.1).powi(2) + (z - anchor.2).powi(2)).sqrt();
    if d > RANGE || y < f64::from(world.get_min_y()) {
        return false;
    }
    for dx in [-HALF_WIDTH, 0.0, HALF_WIDTH] {
        for dz in [-HALF_WIDTH, 0.0, HALF_WIDTH] {
            for dy in HEIGHTS {
                if collides(world, shapes, x + dx, y + dy, z + dz) {
                    return false;
                }
            }
        }
    }
    if !nether {
        let (bx, bz) = (x.floor() as i32, z.floor() as i32);
        let surface = world.get_heightmap_height(HeightmapType::MotionBlockingNoLeaves, bx, bz);
        let eye = BlockPos { x: bx, y: (y + 1.62).floor() as i32, z: bz };
        if (y.floor() as i32) < surface && world.get_sky_light(eye) == 0 {
            return false;
        }
    }
    true
}

pub async fn tick(server: &Server, check_orphans: bool) {
    let sessions: Vec<(String, Session)> = {
        let state = lock();
        if state.freecam.sessions.is_empty() && state.freecam.orphans.is_empty() {
            return;
        }
        state
            .freecam
            .sessions
            .iter()
            .filter(|(_, s)| !s.restored)
            .map(|(k, s)| (k.clone(), s.clone()))
            .collect()
    };
    let mut shapes = std::mem::take(&mut lock().freecam.shapes);
    for (id, session) in sessions {
        let Some(player) = uuid::parse(&id).and_then(|u| server.get_player_by_uuid(u)) else { continue };
        let world = player.get_world();
        let same_world = world.get_dimension() == session.anchor.world
            && session.anchor.world_name.as_ref().is_none_or(|n| *n == world.get_name());
        let body = uuid::parse(&session.mannequin).and_then(|u| world.get_entity_by_uuid(u));
        if !same_world || player.get_gamemode() != GameMode::Spectator || body.as_ref().is_none_or(|b| b.is_dead()) {
            leave(server, &player, None, "You were pulled out of freecam.").await;
            continue;
        }
        let nether = world.get_dimension().ends_with("the_nether");
        let last = session.last_valid.unwrap_or(session.anchor.pos);
        let now = player.get_position();
        let dist = ((now.0 - last.0).powi(2) + (now.1 - last.1).powi(2) + (now.2 - last.2).powi(2)).sqrt();
        // Sample the path since the last good spot so fast flight can't tunnel through walls.
        let steps = (dist / STEP).ceil().min(256.0) as usize;
        let ok = dist <= RANGE * 2.0
            && (1..=steps.max(1)).all(|i| {
                let t = i as f64 / steps.max(1) as f64;
                let p = (last.0 + (now.0 - last.0) * t, last.1 + (now.1 - last.1) * t, last.2 + (now.2 - last.2) * t);
                allowed(&world, nether, session.anchor.pos, p, &mut shapes)
            });
        if ok {
            if let Some(s) = lock().freecam.sessions.get_mut(&id) {
                s.last_valid = Some(now);
            }
        } else {
            player.teleport(last, Some(player.get_yaw()), Some(player.get_pitch()), world).await;
        }
    }
    lock().freecam.shapes = shapes;
    if !check_orphans {
        return;
    }
    // Mannequins we couldn't remove yet (unloaded chunk, or left over from a crash).
    let orphans = std::mem::take(&mut lock().freecam.orphans);
    let before = orphans.len();
    let mut keep = Vec::new();
    for orphan in orphans {
        let location = Location { world: orphan.world.clone(), world_name: orphan.world_name.clone(), pos: (0.0, 0.0, 0.0), yaw: 0.0, pitch: 0.0 };
        let found = find_world(server, &location)
            .and_then(|w| uuid::parse(&orphan.mannequin).and_then(|u| w.get_entity_by_uuid(u)));
        if let Some(entity) = found {
            entity.remove();
        } else {
            keep.push(orphan);
        }
    }
    let changed = keep.len() != before;
    lock().freecam.orphans.extend(keep);
    if changed {
        persist();
    }
}
