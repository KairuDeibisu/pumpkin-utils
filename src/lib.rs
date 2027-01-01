mod appleskin;
mod craft;
mod freecam;
mod kit;
mod landing;
mod mention;
mod tablist;
mod update;

use std::{
    collections::{HashMap, HashSet, VecDeque},
    env, fs,
    sync::{Mutex, OnceLock},
    time::{Duration, Instant},
};

use pumpkin_plugin_api::{
    Context, EventHandler, Player, Plugin, PluginMetadata, Screen, Server,
    command::{
        Arg, ArgumentType, Command, CommandError, CommandNode, CommandSender, CommandSuggestion,
        CommandSuggestions, ConsumedArgs, StringType, SuggestionRequest,
    },
    commands::{CommandHandler, CommandSuggestionHandler},
    common::BlockPos,
    events::{EventPriority, EventRef, PlayerInputEvent, PlayerJoinEvent, PlayerLeaveEvent},
    gui::Gui,
    permission::{Permission, PermissionDefault, PermissionLevel},
    player::{BedrockDisconnectReason, BedrockKickOptions},
    scoreboard::{BedrockDisplaySlot, BedrockSortOrder, DisplaySlot, RenderType},
    text::TextComponent,
    uuid,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use wasip3::http::{
    client,
    types::{Fields, Request as HttpRequest, RequestOptions, Scheme},
};

const PUBLIC: &str = "pumpkin-utils:command.use";
const ADMIN: &str = "pumpkin-utils:command.admin";
const OP: &str = "pumpkin-utils:command.op";
const MAX_BACK: usize = 12;
const TPA_LIFETIME: Duration = Duration::from_secs(120);
const POS_OBJECTIVE: &str = "pumpkin_pos";
const AFK_AFTER: Duration = Duration::from_secs(5 * 60);

// Java and Bedrock input flags for forward, backward, left, right and jump.
const MOVE_KEYS: u8 = 0b1_1111;

#[derive(Default)]
struct Afk {
    active: Option<Instant>,
    away_since: Option<Instant>,
    holding: bool,
}

#[derive(Clone, Serialize, Deserialize)]
struct Location {
    world: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    world_name: Option<String>,
    pos: (f64, f64, f64),
    yaw: f32,
    pitch: f32,
}

#[derive(Clone, Copy)]
enum RequestKind {
    To,
    Here,
}

struct Request {
    from: String,
    from_name: String,
    to: String,
    kind: RequestKind,
    created: Instant,
}

#[derive(Default)]
struct State {
    back: HashMap<String, VecDeque<Location>>,
    requests: HashMap<String, Request>,
    ignored: HashMap<String, HashSet<String>>,
    toggled: HashSet<String>,
    positions: HashSet<String>,
    last_dimension: HashMap<String, String>,
    spawn: Option<Location>,
    data_path: String,
    afk: HashMap<String, Afk>,
    auto_feed: HashSet<String>,
    freecam: freecam::FreecamState,
    update_seen: Option<String>,
}

static STATE: OnceLock<Mutex<State>> = OnceLock::new();
fn state() -> &'static Mutex<State> {
    STATE.get_or_init(|| Mutex::new(State::default()))
}
pub(crate) fn lock() -> std::sync::MutexGuard<'static, State> {
    state().lock().unwrap_or_else(|e| e.into_inner())
}
pub(crate) fn key(player: &Player) -> String {
    uuid::to_string(player.get_id())
}
pub(crate) fn msg(player: &Player, message: &str) {
    player.send_system_message(TextComponent::text(message), false);
}
fn add_completions(player: &Player, names: Vec<String>) {
    player.add_custom_chat_completions(
        &names
            .into_iter()
            .map(|name| format!("@{name}"))
            .collect::<Vec<_>>(),
    );
}

fn remove_completion(player: &Player, name: &str) {
    player.remove_custom_chat_completions(&[format!("@{name}")]);
}

struct MentionJoin;
impl EventHandler<PlayerJoinEvent> for MentionJoin {
    async fn handle(&self, server: Server, event: EventRef<'_, PlayerJoinEvent>) {
        let Ok(event) = event.get() else { return };
        tablist::joined(&key(&event.player));
        let joining = event.player.get_name();
        let players = server.get_all_players();
        let mut names: Vec<String> = players.iter().map(Player::get_name).collect();
        if !names.iter().any(|name| name.eq_ignore_ascii_case(&joining)) {
            names.push(joining.clone());
        }
        add_completions(&event.player, names);
        for player in players {
            if key(&player) != key(&event.player) {
                add_completions(&player, vec![joining.clone()]);
            }
        }
    }
}

struct MentionLeave;
impl EventHandler<PlayerLeaveEvent> for MentionLeave {
    async fn handle(&self, server: Server, event: EventRef<'_, PlayerLeaveEvent>) {
        let Ok(event) = event.get() else { return };
        let leaving = event.player.get_name();
        for player in server.get_all_players() {
            if key(&player) != key(&event.player) {
                remove_completion(&player, &leaving);
            }
        }
    }
}
fn set_afk(server: &Server, player: &Player, away: bool) {
    let name = player.get_name();
    let notice = if away {
        format!("\u{a7}7{name} is now AFK.")
    } else {
        format!("\u{a7}7{name} is no longer AFK.")
    };
    for online in server.get_all_players() {
        online.send_system_message(TextComponent::from_legacy_string(&notice), false);
    }
}

// Only movement keys count, so pushes, knockback, water and turning the camera do not.
struct AfkInput;
impl EventHandler<PlayerInputEvent> for AfkInput {
    async fn handle(&self, _server: Server, event: EventRef<'_, PlayerInputEvent>) {
        let Ok(event) = event.get() else { return };
        let keys = u8::from_str_radix(&event.input, 2).unwrap_or(0);
        let holding = keys & MOVE_KEYS != 0;
        let mut state = lock();
        let entry = state.afk.entry(key(&event.player)).or_default();
        if holding || entry.holding {
            entry.active = Some(Instant::now());
        }
        entry.holding = holding;
    }
}

// Polled from the repeating task.
fn check_afk(server: &Server, players: &[Player]) {
    let mut changes = Vec::new();
    {
        let mut state = lock();
        for player in players {
            let entry = state.afk.entry(key(player)).or_default();
            if entry.holding {
                entry.active = Some(Instant::now());
            }
            let active = *entry.active.get_or_insert_with(Instant::now);
            match entry.away_since {
                Some(since) if active > since => {
                    entry.away_since = None;
                    changes.push((player, false));
                }
                None if active.elapsed() >= AFK_AFTER => {
                    entry.away_since = Some(Instant::now());
                    changes.push((player, true));
                }
                _ => {}
            }
        }
    }
    for (player, away) in changes {
        set_afk(server, player, away);
    }
}

// AFK players are left out of the players_sleeping_percentage game rule, unless they are in bed.
fn check_sleep(players: &[Player]) {
    let away: HashSet<String> = {
        let state = lock();
        let away = state.afk.iter().filter(|(_, afk)| afk.away_since.is_some());
        away.map(|(id, _)| id.clone()).collect()
    };
    let mut changed = HashSet::new();
    for player in players {
        let ignored = away.contains(&key(player)) && !player.is_sleeping();
        if player.is_sleeping_ignored() != ignored {
            player.set_sleeping_ignored(ignored);
            changed.insert(player.get_world().get_id());
        }
    }
    if changed.is_empty() {
        return;
    }
    // Pumpkin only counts again when someone gets in or out of bed, so one sleeper per world does.
    for player in players.iter().filter(|player| player.is_sleeping()) {
        if changed.remove(&player.get_world().get_id()) {
            let (x, y, z) = player.get_position();
            player.sleep(BlockPos {
                x: x.floor() as i32,
                y: y.floor() as i32,
                z: z.floor() as i32,
            });
        }
    }
}

fn fail(message: &str) -> Result<i32, CommandError> {
    Err(CommandError::CommandFailed(TextComponent::text(message)))
}
pub(crate) fn current(player: &Player) -> Location {
    let world = player.get_world();
    Location {
        world: world.get_dimension(),
        world_name: Some(world.get_name()),
        pos: player.get_position(),
        yaw: player.get_yaw(),
        pitch: player.get_pitch(),
    }
}
fn find_player(server: &Server, name: &str) -> Option<Player> {
    server
        .get_all_players()
        .into_iter()
        .find(|p| p.get_name().eq_ignore_ascii_case(name))
}
struct OnlinePlayerSuggestions;
impl CommandSuggestionHandler for OnlinePlayerSuggestions {
    async fn suggest(
        &self,
        _sender: CommandSender,
        server: Server,
        request: SuggestionRequest,
    ) -> CommandSuggestions {
        let prefix = request.remaining.to_ascii_lowercase();
        let values = server
            .get_all_players()
            .into_iter()
            .map(|p| p.get_name())
            .filter(|name| name.to_ascii_lowercase().starts_with(&prefix))
            .map(|value| CommandSuggestion {
                value,
                tooltip: None,
            });
        request.suggestions(values)
    }
}
fn find_player_id(server: &Server, id: &str) -> Option<Player> {
    server.get_all_players().into_iter().find(|p| key(p) == id)
}
pub(crate) fn player_only(sender: &CommandSender) -> Result<Player, CommandError> {
    sender.as_player().ok_or_else(|| {
        CommandError::CommandFailed(TextComponent::text("This command requires a player."))
    })
}
fn require_admin(sender: &CommandSender) -> Result<(), CommandError> {
    if sender.has_permission_level(pumpkin_plugin_api::command_wit::PermissionLevel::Four) {
        Ok(())
    } else {
        Err(CommandError::PermissionDenied)
    }
}
fn arg_name(args: &ConsumedArgs, name: &str) -> Option<String> {
    match args.try_get_value(name)? {
        Arg::Simple(s) => Some(s),
        _ => None,
    }
}
fn push_back(player: &Player) {
    let id = key(player);
    let location = current(player);
    let mut state = lock();
    let stack = state.back.entry(id).or_default();
    if stack.len() == MAX_BACK {
        stack.pop_front();
    }
    stack.push_back(location);
}
struct Top;
impl CommandHandler for Top {
    async fn handle(
        &self,
        sender: CommandSender,
        server: Server,
        _args: ConsumedArgs,
    ) -> Result<i32, CommandError> {
        let player = player_only(&sender)?;
        let world = player.get_world();
        let mut target = current(&player);
        let (x, z) = (target.pos.0.floor() as i32, target.pos.2.floor() as i32);
        let highest = world.get_motion_blocking_height(x, z).min(world.get_max_y() - 1);
        let Some(top) = (world.get_min_y()..=highest).rev().find(|&y| {
            let state = world.get_block_state(pumpkin_plugin_api::common::BlockPos { x, y, z });
            state.is_liquid || !state.collision_shapes.is_empty()
        }) else {
            return fail("There is no block above or below you.");
        };
        target.pos.1 = f64::from(top + 1);
        teleport(&player, &server, &target, true).await?;
        msg(&player, "Teleported to the top. Use /back to return.");
        Ok(1)
    }
}
async fn teleport(
    player: &Player,
    server: &Server,
    target: &Location,
    save_history: bool,
) -> Result<(), CommandError> {
    if freecam::active(&key(player)) {
        return Err(CommandError::CommandFailed(TextComponent::text(
            "You can't teleport while in freecam. Run /exit first.",
        )));
    }
    let world = if let Some(name) = &target.world_name {
        server
            .get_all_worlds()
            .into_iter()
            .find(|world| world.get_name() == *name && world.get_dimension() == target.world)
    } else {
        server.get_world_by_name(&target.world)
    }
    .ok_or_else(|| {
        CommandError::CommandFailed(TextComponent::text("The destination world is unavailable."))
    })?;
    let (x, y, z) = target.pos;
    if [x, y, z].into_iter().any(|coord| !coord.is_finite())
        || x.abs() > 30_000_000.0
        || z.abs() > 30_000_000.0
    {
        return Err(CommandError::CommandFailed(TextComponent::text(
            "Invalid teleport destination.",
        )));
    }
    let margin = landing::HORIZONTAL_RADIUS + 2;
    let (bx, bz) = (x.floor() as i32, z.floor() as i32);
    for cx in (bx - margin).div_euclid(16)..=(bx + margin).div_euclid(16) {
        for cz in (bz - margin).div_euclid(16)..=(bz + margin).div_euclid(16) {
            if !world.is_chunk_loaded(cx, cz) {
                // The host reports unloaded blocks as air. Load existing terrain
                // so it can be checked; do not generate new chunks for the search.
                let _ = world.load_chunk(cx, cz, false).await;
            }
        }
    }
    let border = world.get_world_border();
    let (x, y, z) = landing::find(
        target.pos,
        world.get_min_y(),
        world.get_max_y(),
        |x, z| border.contains(x, z),
        |(x, y, z)| {
            if !world.is_chunk_loaded(x.div_euclid(16), z.div_euclid(16)) {
                return None;
            }
            let state = world.get_block_state(pumpkin_plugin_api::common::BlockPos { x, y, z });
            let hazardous = state.is_liquid
                || landing::dangerous(&state.block_name)
                || state
                    .properties
                    .iter()
                    .any(|(name, value)| name == "waterlogged" && value == "true");
            Some(landing::Tile {
                hazardous,
                shapes: state
                    .collision_shapes
                    .into_iter()
                    .map(|shape| {
                        let shift = |(dx, dy, dz)| {
                            (f64::from(x) + dx, f64::from(y) + dy, f64::from(z) + dz)
                        };
                        landing::Aabb {
                            min: shift(shape.min),
                            max: shift(shape.max),
                        }
                    })
                    .collect(),
            })
        },
    )
    .ok_or_else(|| {
        CommandError::CommandFailed(TextComponent::text(
            "No safe landing near the destination. Teleport cancelled.",
        ))
    })?;
    let position = (x, y + 1.0, z);
    if save_history {
        push_back(player);
    }
    let current_world = player.get_world();
    if current_world.get_name() == world.get_name()
        && current_world.get_dimension() == world.get_dimension()
    {
        player
            .teleport(position, Some(target.yaw), Some(target.pitch), world)
            .await;
    } else {
        player
            .teleport_world(world, position, Some(target.yaw), Some(target.pitch))
            .await;
    }
    Ok(())
}
fn default_spawn(server: &Server) -> Result<Location, CommandError> {
    let world = server
        .get_world_by_name("minecraft:overworld")
        .or_else(|| server.get_world_by_name("world"))
        .ok_or_else(|| {
            CommandError::CommandFailed(TextComponent::text("The overworld is unavailable."))
        })?;
    let spawn = world.get_spawn_location();
    Ok(Location {
        world: world.get_dimension(),
        world_name: Some(world.get_name()),
        pos: (
            spawn.pos.x as f64 + 0.5,
            spawn.pos.y as f64,
            spawn.pos.z as f64 + 0.5,
        ),
        yaw: spawn.yaw,
        pitch: spawn.pitch,
    })
}
fn spawn_location(server: &Server) -> Result<Location, CommandError> {
    if let Some(location) = lock().spawn.clone() {
        Ok(location)
    } else {
        default_spawn(server)
    }
}
fn save_spawn(location: &Location) -> Result<(), CommandError> {
    let path = lock().data_path.clone();
    fs::create_dir_all(&path).map_err(|_| {
        CommandError::CommandFailed(TextComponent::text("Could not create plugin data folder."))
    })?;
    let bytes = serde_json::to_vec_pretty(location)
        .map_err(|_| CommandError::CommandFailed(TextComponent::text("Could not encode spawn.")))?;
    let tmp = format!("{path}/spawn.json.tmp");
    fs::write(&tmp, bytes)
        .and_then(|_| fs::rename(&tmp, format!("{path}/spawn.json")))
        .map_err(|_| CommandError::CommandFailed(TextComponent::text("Could not save spawn.")))?;
    lock().spawn = Some(location.clone());
    Ok(())
}

fn update_position(player: &Player, old_dim: Option<&str>) {
    let position = player.get_position();
    let dimension = player.get_world().get_dimension();
    let dimension_label = format!(
        "Dimension: {}",
        dimension.strip_prefix("minecraft:").unwrap_or(&dimension)
    );
    if let Some(bedrock) = player.as_bedrock() {
        let board = bedrock.get_scoreboard();
        if old_dim.is_none() {
            board.add_objective(POS_OBJECTIVE, "Position", BedrockSortOrder::Descending);
            board.set_display_slot(BedrockDisplaySlot::Sidebar, POS_OBJECTIVE);
        }
        if let Some(old) = old_dim.filter(|old| *old != dimension_label) {
            board.remove_score(old, POS_OBJECTIVE);
        }
        board.update_score(&dimension_label, POS_OBJECTIVE, 4);
        board.update_score("X", POS_OBJECTIVE, position.0.floor() as i32);
        board.update_score("Y", POS_OBJECTIVE, position.1.floor() as i32);
        board.update_score("Z", POS_OBJECTIVE, position.2.floor() as i32);
    } else if let Some(java) = player.as_java() {
        let board = java.get_scoreboard();
        if old_dim.is_none() {
            board.add_objective(
                POS_OBJECTIVE,
                TextComponent::text("Position"),
                RenderType::Integer,
                None,
            );
            board.set_display_slot(DisplaySlot::Sidebar, POS_OBJECTIVE);
        }
        if let Some(old) = old_dim.filter(|old| *old != dimension_label) {
            board.remove_score(old, POS_OBJECTIVE);
        }
        board.update_score(&dimension_label, POS_OBJECTIVE, 4, None);
        board.update_score("X", POS_OBJECTIVE, position.0.floor() as i32, None);
        board.update_score("Y", POS_OBJECTIVE, position.1.floor() as i32, None);
        board.update_score("Z", POS_OBJECTIVE, position.2.floor() as i32, None);
    }
    lock().last_dimension.insert(key(player), dimension_label);
}
fn hide_position(player: &Player) {
    if let Some(bedrock) = player.as_bedrock() {
        let board = bedrock.get_scoreboard();
        board.clear_display_slot(BedrockDisplaySlot::Sidebar);
        board.remove_objective(POS_OBJECTIVE);
    } else if let Some(java) = player.as_java() {
        let board = java.get_scoreboard();
        board.clear_display_slot(DisplaySlot::Sidebar);
        board.remove_objective(POS_OBJECTIVE);
    }
    let mut state = lock();
    state.positions.remove(&key(player));
    state.last_dimension.remove(&key(player));
}

struct PumpkinUtils;
impl Plugin for PumpkinUtils {
    fn new() -> Self {
        Self
    }
    fn metadata(&self) -> PluginMetadata {
        PluginMetadata {
            name: "pumpkin-utils".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            authors: vec!["Toolbelts".into()],
            description:
                "Bedrock whitelist, position display, spawn, teleport requests and Java chat completions"
                    .into(),
            dependencies: vec![],
            permissions: vec![
                "http.outbound".into(),
                "sys.env.PUMPKIN_OPENXBL_API_KEY".into(),
                "fs.read.data".into(),
                "fs.write.data".into(),
            ],
        }
    }
    async fn on_load(&self, context: Context) -> pumpkin_plugin_api::Result<()> {
        let data_path = context.get_data_folder();
        let spawn = fs::read_to_string(format!("{data_path}/spawn.json"))
            .ok()
            .and_then(|raw| serde_json::from_str(&raw).ok());
        let freecam = freecam::load(&data_path);
        *lock() = State {
            data_path,
            spawn,
            freecam,
            ..State::default()
        };
        let seen = update::load();
        lock().update_seen = seen;
        context.register_permission(&Permission {
            node: PUBLIC.into(),
            description: "Use Pumpkin utility commands".into(),
            default: PermissionDefault::Allow,
            children: vec![],
        })?;
        context.register_event_handler(MentionJoin, EventPriority::Normal, false);
        context.register_event_handler(MentionLeave, EventPriority::Normal, false);
        mention::register(&context);
        appleskin::register(&context);
        context.register_event_handler(AfkInput, EventPriority::Normal, false);
        context.register_event_handler(freecam::DamageWatch, EventPriority::Highest, false);
        context.register_event_handler(freecam::LeaveWatch, EventPriority::Normal, false);
        context.register_event_handler(freecam::JoinWatch, EventPriority::Normal, false);
        let server = context.get_server();
        let players = server.get_all_players();
        let names: Vec<String> = players.iter().map(Player::get_name).collect();
        for player in players {
            add_completions(&player, names.clone());
        }
        context.register_permission(&Permission {
            node: ADMIN.into(),
            description: "Manage Pumpkin utility settings".into(),
            default: PermissionDefault::Op(PermissionLevel::Four),
            children: vec![],
        })?;
        context.register_permission(&Permission {
            node: OP.into(),
            description: "Use operator utility commands".into(),
            default: PermissionDefault::Op(PermissionLevel::Two),
            children: vec![],
        })?;
        for (name, description, handler) in [
            ("fly", "Toggle flight", Ability::Fly),
            ("god", "Toggle invulnerability", Ability::God),
        ] {
            context
                .register_command(
                    Command::new(&[name.into()], description).execute(handler),
                    OP.to_owned(),
                )
                .await;
        }
        context
            .register_command(
                Command::new(&["feed".into()], "Fill your hunger")
                    .execute(Feed)
                    .then(
                        CommandNode::literal("auto")
                            .then(CommandNode::literal("on").execute(FeedAuto(true)))
                            .then(CommandNode::literal("off").execute(FeedAuto(false))),
                    ),
                OP.to_owned(),
            )
            .await;
        for (name, description, handler) in [
            ("repair", "Fully repair the item in your hand", 0),
            ("stash", "Stash your whole inventory and clear it", 1),
            ("unstash", "Restore your newest stashed inventory", 2),
        ] {
            let command = Command::new(&[name.into()], description);
            let command = match handler {
                0 => command.execute(kit::Repair),
                1 => command.execute(kit::Stash),
                _ => command.execute(kit::Unstash),
            };
            context.register_command(command, OP.to_owned()).await;
        }
        context
            .register_command(
                Command::new(&["craft".into()], "Open a crafting table").execute(craft::Craft),
                OP.to_owned(),
            )
            .await;
        context
            .register_command(
                Command::new(&["top".into()], "Teleport to the highest block above or below you")
                    .execute(Top),
                OP.to_owned(),
            )
            .await;
        context
            .register_command(
                Command::new(&["update".into()], "Build and deploy the latest Pumpkin nightly")
                    .execute(update::Update),
                OP.to_owned(),
            )
            .await;
        context
            .register_command(
                Command::new(&["rollback".into()], "Console only: undo the most recent update")
                    .execute(update::Rollback(false))
                    .then(CommandNode::literal("confirm").execute(update::Rollback(true))),
                ADMIN.to_owned(),
            )
            .await;
        context
            .register_command(
                Command::new(&["freecam".into()], "Fly around as a camera, leaving your body behind")
                    .execute(freecam::Toggle),
                PUBLIC.to_owned(),
            )
            .await;
        context
            .register_command(
                Command::new(&["exit".into()], "Leave freecam").execute(freecam::Exit),
                PUBLIC.to_owned(),
            )
            .await;
        context
            .register_command(
                Command::new(&["afk".into()], "Toggle your AFK status").execute(AfkToggle),
                PUBLIC.to_owned(),
            )
            .await;
        context
            .register_command(
                Command::new(&["trash".into()], "Open a bin that destroys items").execute(Trash),
                PUBLIC.to_owned(),
            )
            .await;
        let bedrock = Command::new(&["bedrock".into()], "Bedrock utilities").then(
            CommandNode::literal("whitelist")
                .then(
                    CommandNode::literal("add").then(
                        CommandNode::argument("gamertag", &ArgumentType::String(StringType::Greedy))
                            .execute(AddBedrockPlayer),
                    ),
                )
                .then(
                    CommandNode::literal("remove").then(
                        CommandNode::argument("gamertag", &ArgumentType::String(StringType::Greedy))
                            .suggest(BedrockWhitelistSuggestions)
                            .execute(RemoveBedrockPlayer),
                    ),
                )
                .then(CommandNode::literal("list").execute(ListBedrockPlayers)),
        );
        context.register_command(bedrock, ADMIN.to_owned()).await;
        let pos = Command::new(&["pos".into()], "Show or hide your coordinates")
            .then(CommandNode::literal("show").execute(PosShow))
            .then(CommandNode::literal("hide").execute(PosHide));
        context.register_command(pos, PUBLIC.to_owned()).await;
        let spawn = Command::new(&["spawn".into()], "Teleport to spawn")
            .execute(SpawnSelf)
            .then(
                CommandNode::literal("set").require_permission(ADMIN).then(
                    CommandNode::argument("position", &ArgumentType::Position3d)
                        .execute(SpawnSetPosition),
                ),
            )
            .then(
                CommandNode::argument("player", &ArgumentType::String(StringType::SingleWord))
                    .require_permission(OP)
                    .suggest(OnlinePlayerSuggestions)
                    .execute(SpawnOther),
            );
        context.register_command(spawn, PUBLIC.to_owned()).await;
        context
            .register_command(
                Command::new(&["setspawn".into()], "Set spawn to your position").execute(SetSpawn),
                ADMIN.to_owned(),
            )
            .await;
        context
            .register_command(
                Command::new(
                    &["back".into()],
                    "Return to your previous teleport location",
                )
                .execute(Back),
                PUBLIC.to_owned(),
            )
            .await;
        context
            .register_command(
                Command::new(&["tpa".into()], "Ask to teleport to a player").then(
                    CommandNode::argument("player", &ArgumentType::String(StringType::SingleWord))
                        .suggest(OnlinePlayerSuggestions)
                        .execute(Tpa(RequestKind::To)),
                ),
                PUBLIC.to_owned(),
            )
            .await;
        context
            .register_command(
                Command::new(&["tpahere".into()], "Ask a player to teleport to you").then(
                    CommandNode::argument("player", &ArgumentType::String(StringType::SingleWord))
                        .suggest(OnlinePlayerSuggestions)
                        .execute(Tpa(RequestKind::Here)),
                ),
                PUBLIC.to_owned(),
            )
            .await;
        context
            .register_command(
                Command::new(&["tpaccept".into()], "Accept a teleport request")
                    .execute(TpAccept)
                    .then(
                        CommandNode::argument(
                            "player",
                            &ArgumentType::String(StringType::SingleWord),
                        )
                        .suggest(OnlinePlayerSuggestions)
                        .execute(TpAccept),
                    ),
                PUBLIC.to_owned(),
            )
            .await;
        context
            .register_command(
                Command::new(&["tpadeny".into()], "Decline a teleport request").execute(TpDeny),
                PUBLIC.to_owned(),
            )
            .await;
        context
            .register_command(
                Command::new(
                    &["tpacancel".into()],
                    "Cancel your outgoing teleport request",
                )
                .execute(TpCancel),
                PUBLIC.to_owned(),
            )
            .await;
        context
            .register_command(
                Command::new(
                    &["tpatoggle".into()],
                    "Toggle all incoming teleport requests",
                )
                .execute(TpaToggle),
                PUBLIC.to_owned(),
            )
            .await;
        context
            .register_command(
                Command::new(&["tpaignore".into()], "Ignore or unignore a player").then(
                    CommandNode::argument("player", &ArgumentType::String(StringType::SingleWord))
                        .suggest(OnlinePlayerSuggestions)
                        .execute(TpaIgnore),
                ),
                PUBLIC.to_owned(),
            )
            .await;
        context
            .register_command(
                Command::new(&["?".into()], "Show Pumpkin utility help").execute(Help),
                PUBLIC.to_owned(),
            )
            .await;
        // Pumpkin's live border is initialized from defaults at startup.
        if let Ok(value) = fs::read_to_string(format!("{}/world-border.txt", lock().data_path)) {
            let diameter = value
                .trim()
                .parse::<u32>()
                .map_err(|_| "world-border.txt must contain an integer diameter".to_owned())?;
            if !(1..=59_999_968).contains(&diameter) {
                return Err("world-border.txt is outside Pumpkin's supported range".into());
            }
            pumpkin_plugin_api::scheduler::schedule_delayed_task(1, move |server| async move {
                server
                    .execute_command(
                        format!("worldborder set {diameter}"),
                        pumpkin_plugin_api::server::CommandSender::Console,
                    )
                    .await;
            });
        }
        let camera_ticks = std::sync::atomic::AtomicU64::new(0);
        pumpkin_plugin_api::scheduler::schedule_repeating_task(1, 1, move |server| {
            let tick = camera_ticks.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            async move {
                freecam::tick(&server, tick % 20 == 0).await;
                if tick % 5 == 0 {
                    appleskin::tick(&server, tick % 20 == 0).await;
                }
            }
        });
        let ticks = std::sync::atomic::AtomicU64::new(0);
        pumpkin_plugin_api::scheduler::schedule_repeating_task(10, 10, move |server| {
            let tick = ticks.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            async move {
                let players = server.get_all_players();
                let enabled = { lock().positions.clone() };
                let online: HashSet<String> = players.iter().map(key).collect();
                if tick % 2 == 0 {
                    check_afk(&server, &players);
                    check_sleep(&players);
                    tablist::update(&server, &players, tick / 2);
                    update::poll(&server);
                }
                let fed = { lock().auto_feed.clone() };
                for player in players {
                    let id = key(&player);
                    if fed.contains(&id) && (player.get_food_level() < 20 || player.get_saturation() < 20.0) {
                        player.set_food_level(20).await;
                        player.set_saturation(20.0);
                        player.set_exhaustion(0.0);
                    }
                    if enabled.contains(&id) {
                        let old = { lock().last_dimension.get(&id).cloned() };
                        update_position(&player, old.as_deref());
                    }
                }
                let mut state = lock();
                state.afk.retain(|id, _| online.contains(id));
                // Auto-feed lasts until the player logs out.
                state.auto_feed.retain(|id| online.contains(id));
                state.positions.retain(|id| online.contains(id));
                state.last_dimension.retain(|id, _| online.contains(id));
                state.requests.retain(|_, request| {
                    request.created.elapsed() < TPA_LIFETIME
                        && online.contains(&request.from)
                        && online.contains(&request.to)
                });
            }
        });
        craft::prepare(context);
        Ok(())
    }
}

fn gamertag(args: &ConsumedArgs) -> Result<String, CommandError> {
    let name = arg_name(args, "gamertag").unwrap_or_default();
    let name = name.trim();
    let valid = |c: char| c.is_ascii_alphanumeric() || c == ' ' || c == '#';
    if name.is_empty() || name.len() > 16 || !name.chars().all(valid) {
        return Err(CommandError::CommandFailed(TextComponent::text(
            "Enter a valid Xbox gamertag (up to 16 letters, digits, spaces, or #).",
        )));
    }
    Ok(name.to_owned())
}

async fn lookup_bedrock_uuid(name: &str) -> Result<uuid::Uuid, CommandError> {
    let xuid = lookup_xuid(name)
        .await
        .map_err(|m| CommandError::CommandFailed(TextComponent::text(&m)))?;
    Ok(native_bedrock_uuid(xuid))
}

/// Name and UUID of every Bedrock player on the whitelist, sorted by name.
fn whitelisted_bedrock(server: &Server) -> Vec<(String, uuid::Uuid)> {
    let entries = server.get_whitelist_manager().list_entries().into_iter();
    let mut players: Vec<_> = entries
        .filter(|entry| is_native_bedrock(entry.uuid))
        .map(|entry| (entry.name, entry.uuid))
        .collect();
    players.sort_by_key(|(name, _)| name.to_lowercase());
    players
}

struct BedrockWhitelistSuggestions;
impl CommandSuggestionHandler for BedrockWhitelistSuggestions {
    async fn suggest(
        &self,
        _sender: CommandSender,
        server: Server,
        request: SuggestionRequest,
    ) -> CommandSuggestions {
        let prefix = request.remaining.to_lowercase();
        let values = whitelisted_bedrock(&server)
            .into_iter()
            .filter(|(name, _)| name.to_lowercase().starts_with(&prefix))
            .map(|(value, _)| CommandSuggestion {
                value,
                tooltip: None,
            });
        request.suggestions(values)
    }
}

struct RemoveBedrockPlayer;
impl CommandHandler for RemoveBedrockPlayer {
    async fn handle(
        &self,
        sender: CommandSender,
        server: Server,
        args: ConsumedArgs,
    ) -> Result<i32, CommandError> {
        require_admin(&sender)?;
        let name = gamertag(&args)?;
        let listed = whitelisted_bedrock(&server)
            .into_iter()
            .find(|(listed, _)| listed.eq_ignore_ascii_case(&name));
        let (name, id) = match listed {
            Some(player) => player,
            // They may have changed their gamertag since.
            None => {
                let id = lookup_bedrock_uuid(&name).await?;
                (name, id)
            }
        };
        let manager = server.get_whitelist_manager();
        if !manager.remove_player(id) {
            return fail(&format!("{name} is not on the SMP Bedrock whitelist."));
        }
        sender.send_message(TextComponent::text(&format!(
            "Removed Xbox gamertag {name} from the SMP whitelist."
        )));
        // As /whitelist remove does on a server that enforces its whitelist.
        if manager.is_enabled()
            && server.get_op_manager().get_op(id).is_none()
            && let Some(player) = server.get_player_by_uuid(id)
            && let Some(bedrock) = player.as_bedrock()
        {
            let message = "You are not whitelisted on this server!";
            bedrock.kick(BedrockKickOptions::new(BedrockDisconnectReason::Kicked, message)).await;
        }
        Ok(1)
    }
}

struct ListBedrockPlayers;
impl CommandHandler for ListBedrockPlayers {
    async fn handle(
        &self,
        sender: CommandSender,
        server: Server,
        _args: ConsumedArgs,
    ) -> Result<i32, CommandError> {
        require_admin(&sender)?;
        let names: Vec<_> = whitelisted_bedrock(&server).into_iter().map(|(name, _)| name).collect();
        sender.send_message(TextComponent::text(&if names.is_empty() {
            "There are no Bedrock players on the SMP whitelist.".to_owned()
        } else {
            format!("Bedrock players on the SMP whitelist ({}): {}", names.len(), names.join(", "))
        }));
        Ok(names.len() as i32)
    }
}

struct AddBedrockPlayer;
impl CommandHandler for AddBedrockPlayer {
    async fn handle(
        &self,
        sender: CommandSender,
        server: Server,
        args: ConsumedArgs,
    ) -> Result<i32, CommandError> {
        require_admin(&sender)?;
        let name = gamertag(&args)?;
        let name = name.as_str();
        let id = lookup_bedrock_uuid(name).await?;
        let manager = server.get_whitelist_manager();
        if manager.is_whitelisted(id) {
            sender.send_message(TextComponent::text(&format!(
                "{name} is already on the SMP Bedrock whitelist."
            )));
            return Ok(0);
        }
        if !manager.add_player(name, id) {
            return fail("The server did not add this player to the whitelist.");
        }
        sender.send_message(TextComponent::text(&format!(
            "Added Xbox gamertag {name} to the SMP whitelist (Bedrock UUID {}).",
            uuid::to_string(id)
        )));
        Ok(1)
    }
}
struct PosShow;
impl CommandHandler for PosShow {
    async fn handle(
        &self,
        sender: CommandSender,
        _server: Server,
        _args: ConsumedArgs,
    ) -> Result<i32, CommandError> {
        let player = player_only(&sender)?;
        lock().positions.insert(key(&player));
        let old = lock().last_dimension.get(&key(&player)).cloned();
        update_position(&player, old.as_deref());
        msg(
            &player,
            "Position scoreboard enabled. Use /pos hide to remove it.",
        );
        Ok(1)
    }
}
struct PosHide;
impl CommandHandler for PosHide {
    async fn handle(
        &self,
        sender: CommandSender,
        _server: Server,
        _args: ConsumedArgs,
    ) -> Result<i32, CommandError> {
        let player = player_only(&sender)?;
        hide_position(&player);
        msg(&player, "Position scoreboard hidden.");
        Ok(1)
    }
}
struct SetSpawn;
impl CommandHandler for SetSpawn {
    async fn handle(
        &self,
        sender: CommandSender,
        _server: Server,
        _args: ConsumedArgs,
    ) -> Result<i32, CommandError> {
        require_admin(&sender)?;
        let player = player_only(&sender)?;
        let location = current(&player);
        save_spawn(&location)?;
        msg(&player, "Main spawn set to your current location.");
        Ok(1)
    }
}
struct SpawnSetPosition;
impl CommandHandler for SpawnSetPosition {
    async fn handle(
        &self,
        sender: CommandSender,
        _server: Server,
        args: ConsumedArgs,
    ) -> Result<i32, CommandError> {
        require_admin(&sender)?;
        let player = player_only(&sender)?;
        let Some(Arg::Pos3d(pos)) = args.try_get_value("position") else {
            return fail("Usage: /spawn set <x> <y> <z>");
        };
        let mut location = current(&player);
        location.pos = pos;
        save_spawn(&location)?;
        msg(&player, "Main spawn set to those coordinates.");
        Ok(1)
    }
}
struct SpawnSelf;
impl CommandHandler for SpawnSelf {
    async fn handle(
        &self,
        sender: CommandSender,
        server: Server,
        _args: ConsumedArgs,
    ) -> Result<i32, CommandError> {
        let player = player_only(&sender)?;
        let location = spawn_location(&server)?;
        teleport(&player, &server, &location, true).await?;
        msg(&player, "Teleported to spawn. Use /back to return.");
        Ok(1)
    }
}
struct SpawnOther;
impl CommandHandler for SpawnOther {
    async fn handle(
        &self,
        sender: CommandSender,
        server: Server,
        args: ConsumedArgs,
    ) -> Result<i32, CommandError> {
        if !sender.has_permission_level(pumpkin_plugin_api::command_wit::PermissionLevel::Two) {
            return Err(CommandError::PermissionDenied);
        }
        let name = arg_name(&args, "player").ok_or_else(|| {
            CommandError::CommandFailed(TextComponent::text("Usage: /spawn <player>"))
        })?;
        let player = find_player(&server, &name).ok_or_else(|| {
            CommandError::CommandFailed(TextComponent::text("Player is not online."))
        })?;
        let location = spawn_location(&server)?;
        teleport(&player, &server, &location, true).await?;
        msg(&player, "An admin sent you to spawn. Use /back to return.");
        sender.send_message(TextComponent::text(&format!(
            "Sent {} to spawn.",
            player.get_name()
        )));
        Ok(1)
    }
}
struct Back;
impl CommandHandler for Back {
    async fn handle(
        &self,
        sender: CommandSender,
        server: Server,
        _args: ConsumedArgs,
    ) -> Result<i32, CommandError> {
        let player = player_only(&sender)?;
        let id = key(&player);
        let location =
            { lock().back.get_mut(&id).and_then(VecDeque::pop_back) }.ok_or_else(|| {
                CommandError::CommandFailed(TextComponent::text(
                    "No previous teleport location remains.",
                ))
            })?;
        if let Err(error) = teleport(&player, &server, &location, false).await {
            lock().back.entry(id).or_default().push_back(location);
            return Err(error);
        }
        msg(&player, "Returned to your previous location.");
        Ok(1)
    }
}
struct Tpa(RequestKind);
impl CommandHandler for Tpa {
    async fn handle(
        &self,
        sender: CommandSender,
        server: Server,
        args: ConsumedArgs,
    ) -> Result<i32, CommandError> {
        let from = player_only(&sender)?;
        let name = arg_name(&args, "player").ok_or_else(|| {
            CommandError::CommandFailed(TextComponent::text(
                "Usage: /tpa <player> or /tpahere <player>",
            ))
        })?;
        let target = find_player(&server, &name).ok_or_else(|| {
            CommandError::CommandFailed(TextComponent::text("Player is not online."))
        })?;
        let from_id = key(&from);
        let to_id = key(&target);
        if from_id == to_id {
            return fail("You cannot request a teleport to yourself.");
        }
        let mut state = lock();
        if state.toggled.contains(&to_id)
            || state
                .ignored
                .get(&to_id)
                .is_some_and(|set| set.contains(&from.get_name().to_ascii_lowercase()))
        {
            return fail("That player is not accepting teleport requests.");
        }
        state.requests.insert(
            from_id.clone(),
            Request {
                from: from_id,
                from_name: from.get_name(),
                to: to_id,
                kind: self.0,
                created: Instant::now(),
            },
        );
        drop(state);
        match self.0 {
            RequestKind::To => msg(
                &target,
                &format!(
                    "{} wants to teleport to you. Use /tpaccept or /tpadeny.",
                    from.get_name()
                ),
            ),
            RequestKind::Here => msg(
                &target,
                &format!(
                    "{} asks you to teleport to them. Use /tpaccept or /tpadeny.",
                    from.get_name()
                ),
            ),
        }
        msg(
            &from,
            &format!(
                "Teleport request sent to {} (expires in 2 minutes).",
                target.get_name()
            ),
        );
        Ok(1)
    }
}
fn take_requests(player: &Player, specified: Option<&str>, newest_only: bool) -> Vec<Request> {
    let id = key(player);
    let mut state = lock();
    let mut matching: Vec<_> = state
        .requests
        .iter()
        .filter(|(_, r)| {
            r.to == id
                && r.created.elapsed() < TPA_LIFETIME
                && specified.is_none_or(|s| r.from_name.eq_ignore_ascii_case(s))
        })
        .map(|(key, r)| (r.created, key.clone()))
        .collect();
    matching.sort_unstable();
    if newest_only {
        return matching
            .pop()
            .and_then(|(_, key)| state.requests.remove(&key))
            .into_iter()
            .collect();
    }
    matching
        .into_iter()
        .filter_map(|(_, key)| state.requests.remove(&key))
        .collect()
}
struct TpAccept;
impl CommandHandler for TpAccept {
    async fn handle(
        &self,
        sender: CommandSender,
        server: Server,
        args: ConsumedArgs,
    ) -> Result<i32, CommandError> {
        let recipient = player_only(&sender)?;
        let specified = arg_name(&args, "player");
        let requests = take_requests(&recipient, specified.as_deref(), false);
        if requests.is_empty() {
            return if let Some(name) = specified.as_deref() {
                fail(&format!("No incoming teleport request from {name}."))
            } else {
                fail("No incoming teleport requests.")
            };
        }
        let recipient_location = current(&recipient);
        let mut accepted = 0;
        let total = requests.len();
        for request in requests {
            let Some(requester) = find_player_id(&server, &request.from) else {
                continue;
            };
            let (moving, destination) = match request.kind {
                RequestKind::To => (&requester, recipient_location.clone()),
                RequestKind::Here => (&recipient, current(&requester)),
            };
            let result = if freecam::active(&key(&requester)) || freecam::active(&key(&recipient)) {
                Err(CommandError::CommandFailed(TextComponent::text(
                    "Teleports can't happen while either player is in freecam.",
                )))
            } else {
                teleport(moving, &server, &destination, true).await
            };
            if let Err(error) = result {
                let mut state = lock();
                if request.created.elapsed() < TPA_LIFETIME {
                    state
                        .requests
                        .entry(request.from.clone())
                        .or_insert(request);
                }
                if total == 1 {
                    return Err(error);
                }
                continue;
            }
            msg(&requester, "Teleport request accepted.");
            accepted += 1;
        }
        if accepted == 0 {
            return fail("No pending teleport could be completed.");
        }
        msg(
            &recipient,
            &format!(
                "Accepted {accepted} teleport request{}.",
                if accepted == 1 { "" } else { "s" }
            ),
        );
        Ok(accepted as i32)
    }
}
struct TpDeny;
impl CommandHandler for TpDeny {
    async fn handle(
        &self,
        sender: CommandSender,
        server: Server,
        _args: ConsumedArgs,
    ) -> Result<i32, CommandError> {
        let recipient = player_only(&sender)?;
        let request = take_requests(&recipient, None, true).pop().ok_or_else(|| {
            CommandError::CommandFailed(TextComponent::text("No incoming teleport request."))
        })?;
        if let Some(from) = find_player_id(&server, &request.from) {
            msg(
                &from,
                &format!("{} declined your teleport request.", recipient.get_name()),
            );
        }
        msg(&recipient, "Teleport request declined.");
        Ok(1)
    }
}
struct TpCancel;
impl CommandHandler for TpCancel {
    async fn handle(
        &self,
        sender: CommandSender,
        server: Server,
        _args: ConsumedArgs,
    ) -> Result<i32, CommandError> {
        let player = player_only(&sender)?;
        let request = lock().requests.remove(&key(&player)).ok_or_else(|| {
            CommandError::CommandFailed(TextComponent::text(
                "You have no outgoing teleport request.",
            ))
        })?;
        if let Some(target) = find_player_id(&server, &request.to) {
            msg(
                &target,
                &format!("{} cancelled their teleport request.", player.get_name()),
            );
        }
        msg(&player, "Teleport request cancelled.");
        Ok(1)
    }
}
struct TpaToggle;
impl CommandHandler for TpaToggle {
    async fn handle(
        &self,
        sender: CommandSender,
        _server: Server,
        _args: ConsumedArgs,
    ) -> Result<i32, CommandError> {
        let player = player_only(&sender)?;
        let id = key(&player);
        let mut state = lock();
        let blocked = if state.toggled.remove(&id) {
            false
        } else {
            state.toggled.insert(id);
            true
        };
        drop(state);
        msg(
            &player,
            if blocked {
                "Incoming teleport requests are now blocked."
            } else {
                "Incoming teleport requests are now allowed."
            },
        );
        Ok(1)
    }
}
struct TpaIgnore;
impl CommandHandler for TpaIgnore {
    async fn handle(
        &self,
        sender: CommandSender,
        _server: Server,
        args: ConsumedArgs,
    ) -> Result<i32, CommandError> {
        let player = player_only(&sender)?;
        let name = arg_name(&args, "player")
            .ok_or_else(|| {
                CommandError::CommandFailed(TextComponent::text("Usage: /tpaignore <player>"))
            })?
            .to_ascii_lowercase();
        if name == player.get_name().to_ascii_lowercase() {
            return fail("You cannot ignore yourself.");
        }
        let mut state = lock();
        let ignored = state.ignored.entry(key(&player)).or_default();
        let blocked = if ignored.remove(&name) {
            false
        } else {
            ignored.insert(name.clone());
            true
        };
        drop(state);
        msg(
            &player,
            &format!(
                "Teleport requests from {name} are now {}.",
                if blocked { "ignored" } else { "allowed" }
            ),
        );
        Ok(1)
    }
}
struct Help;
impl CommandHandler for Help {
    async fn handle(
        &self,
        sender: CommandSender,
        _server: Server,
        _args: ConsumedArgs,
    ) -> Result<i32, CommandError> {
        sender.send_message(TextComponent::text("Pumpkin Utils: type @name and press Tab to complete online players in Java chat. /pos show|hide, /spawn, /tpa <player>, /tpahere <player>, /tpaccept [player], /tpadeny, /tpacancel, /tpatoggle, /tpaignore <player>, /back, /trash, /afk, /freecam (/exit to leave). Operators: /fly, /god, /feed, /feed auto on|off, /craft, /top, /repair, /stash, /unstash, /update. Console: /rollback. Admins: /setspawn, /spawn <player>, /spawn set <x> <y> <z>, /bedrock whitelist add|remove <Xbox gamertag>, /bedrock whitelist list."));
        Ok(1)
    }
}
async fn get_profile(
    host: &str,
    path: &str,
    headers: &[(&str, &str)],
) -> Result<(u16, Vec<u8>), ()> {
    let headers = headers
        .iter()
        .map(|(key, value)| (key.to_string(), value.as_bytes().to_vec()))
        .collect::<Vec<_>>();
    let fields = Fields::from_list(&headers).map_err(|_| ())?;
    let options = RequestOptions::new();
    options
        .set_connect_timeout(Some(5_000_000_000))
        .map_err(|_| ())?;
    options
        .set_first_byte_timeout(Some(10_000_000_000))
        .map_err(|_| ())?;
    options
        .set_between_bytes_timeout(Some(5_000_000_000))
        .map_err(|_| ())?;
    let (trailers, input) = wasip3::wit_future::new(|| Ok(None));
    drop(trailers);
    let (req, _) = HttpRequest::new(fields, None, input, Some(options));
    req.set_scheme(Some(&Scheme::Https))?;
    req.set_authority(Some(host))?;
    req.set_path_with_query(Some(path))?;
    let resp = client::send(req).await.map_err(|_| ())?;
    let status = resp.get_status_code();
    let (result, input) = wasip3::wit_future::new(|| Ok(()));
    drop(result);
    let (mut stream, trailers) = wasip3::http::types::Response::consume_body(resp, input);
    let mut body = Vec::new();
    loop {
        let (read, chunk) = stream.read(Vec::with_capacity(4096)).await;
        body.extend(chunk);
        if body.len() > 256 * 1024 {
            return Err(());
        }
        match read {
            wasip3::wit_bindgen::StreamResult::Complete(_) => {}
            wasip3::wit_bindgen::StreamResult::Dropped => break,
            wasip3::wit_bindgen::StreamResult::Cancelled => return Err(()),
        }
    }
    trailers.await.map_err(|_| ())?;
    Ok((status, body))
}

async fn lookup_xuid(name: &str) -> Result<u64, String> {
    let encoded = percent_encode(name);
    let (status, body) = get_profile("api.geysermc.org", &format!("/v2/xbox/xuid/{encoded}"), &[])
        .await
        .map_err(|_| "Xbox profile lookup is temporarily unavailable.".to_string())?;
    let body = String::from_utf8(body).map_err(|_| "Invalid Xbox lookup response.".to_string())?;
    match status {
        200 => {
            let profile: Value = serde_json::from_str(&body)
                .map_err(|_| "Invalid Xbox lookup response.".to_string())?;
            let xuid = profile
                .get("xuid")
                .ok_or("Xbox lookup did not return an XUID.")?;
            if let Some(number) = xuid.as_u64() {
                parse_xuid(&number.to_string())
            } else {
                parse_xuid(
                    xuid.as_str()
                        .ok_or("Xbox lookup returned an invalid XUID.")?,
                )
            }
        }
        404 | 204 => Err(format!("No Xbox profile found for {name}.")),
        503 if body.contains("Unable to find user in our cache") => {
            lookup_openxbl(name, &encoded).await
        }
        _ => Err("Xbox profile lookup is temporarily unavailable.".into()),
    }
}

async fn lookup_openxbl(name: &str, encoded: &str) -> Result<u64, String> {
    let key = env::var("PUMPKIN_OPENXBL_API_KEY")
        .map_err(|_| "OpenXBL API key is not configured for this plugin.".to_string())?;
    if key.trim().is_empty() {
        return Err("OpenXBL API key is not configured for this plugin.".into());
    }
    let (status, body) = get_profile(
        "api.xbl.io",
        &format!("/v2/search/{encoded}"),
        &[
            ("x-authorization", key.trim()),
            ("accept", "application/json"),
            ("user-agent", "Pumpkin-SMP-Bedrock-Whitelist/0.1"),
        ],
    )
    .await
    .map_err(|_| "Live Xbox lookup is temporarily unavailable.".to_string())?;
    if status == 401 || status == 403 {
        return Err("OpenXBL rejected its configured API key.".into());
    }
    if status != 200 {
        return Err("Live Xbox lookup is temporarily unavailable.".into());
    }
    let profile: Value = serde_json::from_slice(&body)
        .map_err(|_| "Invalid live Xbox lookup response.".to_string())?;
    let people = profile
        .pointer("/content/people")
        .and_then(Value::as_array)
        .ok_or("Invalid live Xbox lookup response.")?;
    let mut match_id = None;
    for person in people {
        let exact = ["gamertag", "uniqueModernGamertag"]
            .into_iter()
            .filter_map(|field| person.get(field).and_then(Value::as_str))
            .any(|tag| tag.eq_ignore_ascii_case(name));
        if exact {
            let xuid = parse_xuid(
                person
                    .get("xuid")
                    .and_then(Value::as_str)
                    .ok_or("Invalid live Xbox lookup response.")?,
            )?;
            if match_id
                .replace(xuid)
                .is_some_and(|previous| previous != xuid)
            {
                return Err(
                    "Multiple Xbox accounts matched. Use the full gamertag including its suffix."
                        .into(),
                );
            }
        }
    }
    match_id.ok_or_else(|| {
        format!(
            "No exact Xbox gamertag match for {name}. Use the full gamertag including its suffix."
        )
    })
}

fn parse_xuid(value: &str) -> Result<u64, String> {
    let xuid = value
        .parse::<u64>()
        .map_err(|_| "Xbox lookup returned an invalid XUID.".to_string())?;
    if xuid == 0 {
        return Err("Xbox lookup returned an invalid XUID.".into());
    }
    Ok(xuid)
}

fn native_bedrock_uuid(xuid: u64) -> uuid::Uuid {
    let mut bytes = md5::compute(format!("pocket-auth-1-xuid:{xuid}").as_bytes()).0;
    bytes[6] = (bytes[6] & 0x0f) | 0x30;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    uuid::Uuid {
        high: u64::from_be_bytes(bytes[..8].try_into().expect("eight bytes")),
        low: u64::from_be_bytes(bytes[8..].try_into().expect("eight bytes")),
    }
}

/// Java accounts have version 4 UUIDs.
fn is_native_bedrock(id: uuid::Uuid) -> bool {
    (id.high >> 12) & 0xf == 3
}

fn percent_encode(value: &str) -> String {
    let mut encoded = String::new();
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() {
            encoded.push(byte as char);
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

pumpkin_plugin_api::register_plugin!(PumpkinUtils);

#[derive(Clone, Copy)]
enum Ability {
    Fly,
    God,
}
impl CommandHandler for Ability {
    async fn handle(
        &self,
        sender: CommandSender,
        _server: Server,
        _args: ConsumedArgs,
    ) -> Result<i32, CommandError> {
        let player = player_only(&sender)?;
        let mut abilities = player.get_abilities();
        let (on, name) = match self {
            Self::Fly => {
                abilities.allow_flying = !abilities.allow_flying;
                if !abilities.allow_flying {
                    abilities.flying = false;
                }
                (abilities.allow_flying, "Flight")
            }
            Self::God => {
                abilities.invulnerable = !abilities.invulnerable;
                (abilities.invulnerable, "God mode")
            }
        };
        player.set_abilities(abilities);
        msg(
            &player,
            &format!("{name} {}.", if on { "enabled" } else { "disabled" }),
        );
        Ok(1)
    }
}
struct Feed;
impl CommandHandler for Feed {
    async fn handle(
        &self,
        sender: CommandSender,
        _server: Server,
        _args: ConsumedArgs,
    ) -> Result<i32, CommandError> {
        let player = player_only(&sender)?;
        player.set_food_level(20).await;
        player.set_saturation(20.0);
        player.set_exhaustion(0.0);
        msg(&player, "You are no longer hungry.");
        Ok(1)
    }
}
struct FeedAuto(bool);
impl CommandHandler for FeedAuto {
    async fn handle(
        &self,
        sender: CommandSender,
        _server: Server,
        _args: ConsumedArgs,
    ) -> Result<i32, CommandError> {
        let player = player_only(&sender)?;
        if self.0 {
            lock().auto_feed.insert(key(&player));
            player.set_food_level(20).await;
            player.set_saturation(20.0);
            player.set_exhaustion(0.0);
            msg(&player, "Auto-feed on: you won't get hungry until you log out or run /feed auto off.");
        } else {
            lock().auto_feed.remove(&key(&player));
            msg(&player, "Auto-feed off.");
        }
        Ok(1)
    }
}
struct AfkToggle;
impl CommandHandler for AfkToggle {
    async fn handle(
        &self,
        sender: CommandSender,
        server: Server,
        _args: ConsumedArgs,
    ) -> Result<i32, CommandError> {
        let player = player_only(&sender)?;
        let away = {
            let mut state = lock();
            let entry = state.afk.entry(key(&player)).or_default();
            let now = Instant::now();
            entry.active = Some(now);
            entry.away_since = if entry.away_since.is_some() {
                None
            } else {
                Some(now)
            };
            entry.away_since.is_some()
        };
        set_afk(&server, &player, away);
        Ok(1)
    }
}
struct Trash;
impl CommandHandler for Trash {
    async fn handle(
        &self,
        sender: CommandSender,
        _server: Server,
        _args: ConsumedArgs,
    ) -> Result<i32, CommandError> {
        let player = player_only(&sender)?;
        // Each bin is a fresh GUI the plugin doesn't keep, so whatever is left in it is
        // destroyed when it closes.
        let bin = Gui::new(
            Screen::Generic9x4,
            TextComponent::text("Trash (destroyed on close)"),
        );
        player.open_gui(bin).await;
        Ok(1)
    }
}
