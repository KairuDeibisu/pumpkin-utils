//! `/craft`: a crafting table without a table.
//!
//! A plugin GUI that looks like a crafting table is only a container, it doesn't craft. The
//! server's own table opens when a player uses the block. So the player's next packet is turned
//! into using a table that exists in the air near them for that moment. No client is told about
//! it. Recipes and giving back what is left in the grid are the server's.

use std::{
    collections::HashMap,
    sync::Mutex,
    time::{Duration, Instant},
};

use pumpkin_plugin_api::{
    Context, EventHandler, Player, Server, World,
    command::{CommandError, CommandSender, ConsumedArgs},
    commands::CommandHandler,
    common::BlockPos,
    events::{EventPriority, EventRef, PacketReceivedEvent},
    host::{
        event::ServerboundPacket,
        bedrock_packets::ServerboundPacket as Bedrock,
        java_packets::ServerboundPacket as Java,
        world::{BlockFlags, get_block_by_name, get_default_state_from_block},
    },
    scheduler::schedule_delayed_task,
};

use crate::{fail, freecam, key, msg, player_only};

/// `minecraft:use_item_on` of Java and `InventoryTransaction` of Bedrock.
const USE_ITEM_ON: i32 = 66;
const INVENTORY_TRANSACTION: i32 = 30;
/// A client that sends nothing for this long won't get the table any more.
const PATIENCE: Duration = Duration::from_secs(5);

/// Registers the packet handler, which can't be taken off again and costs a little for every
/// packet. So that happens when `/craft` is first used.
static CONTEXT: Mutex<Option<Context>> = Mutex::new(None);

pub fn prepare(context: Context) {
    *CONTEXT.lock().unwrap_or_else(|e| e.into_inner()) = Some(context);
}

/// Who waits for a table and since when.
static WAITING: Mutex<Option<HashMap<String, Instant>>> = Mutex::new(None);

fn waiting<T>(change: impl FnOnce(&mut HashMap<String, Instant>) -> T) -> T {
    change(WAITING.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_default())
}

pub struct Craft;
impl CommandHandler for Craft {
    async fn handle(
        &self,
        sender: CommandSender,
        _server: Server,
        _args: ConsumedArgs,
    ) -> Result<i32, CommandError> {
        let player = player_only(&sender)?;
        if freecam::active(&key(&player)) {
            return fail("You can't craft while in freecam. Run /exit first.");
        }
        if let Some(context) = CONTEXT.lock().unwrap_or_else(|e| e.into_inner()).take() {
            context.register_event_handler(OpenTable, EventPriority::Lowest, true);
        }
        waiting(|waiting| waiting.insert(key(&player), Instant::now()));
        Ok(1)
    }
}

pub struct OpenTable;
impl EventHandler<PacketReceivedEvent> for OpenTable {
    async fn handle(&self, _server: Server, event: EventRef<'_, PacketReceivedEvent>) {
        // Reading a packet is the expensive part, and this sees every packet of every player.
        let idle = waiting(|waiting| {
            waiting.retain(|_, since| since.elapsed() < PATIENCE);
            waiting.is_empty()
        });
        if idle {
            return;
        }
        let Ok(mut data) = event.get() else { return };
        // Packets that come all the time and don't matter once. The one a Java client sends at the
        // end of every tick is empty and has no type here.
        let bedrock = match &data.packet {
            ServerboundPacket::Java(Java::SPlayerPosition(_) | Java::SPlayerPositionRotation(_)) => {
                false
            }
            ServerboundPacket::Unknown
                if data.raw_payload.is_empty() && data.player.as_java().is_some() =>
            {
                false
            }
            ServerboundPacket::Bedrock(Bedrock::SPlayerAuthInput(_)) => true,
            _ => return,
        };
        // Sneaking places the held item instead of using the block.
        if data.cancelled || (!bedrock && data.player.as_entity().is_sneaking()) {
            return;
        }
        if waiting(|waiting| waiting.remove(&key(&data.player))).is_none() {
            return;
        }
        let (world, Some(table)) = (data.player.get_world(), table_state()) else { return };
        let Some(pos) = free_spot(&world, &data.player) else {
            msg(&data.player, "There is no room for a crafting table here.");
            return;
        };
        let before = world.get_block_state_id(pos);
        (data.packet_id, data.raw_payload) = if bedrock {
            (INVENTORY_TRANSACTION, bedrock_use(pos))
        } else {
            (USE_ITEM_ON, java_use(pos))
        };
        let changed = event.set(data).is_ok();
        // Packet numbers change with Minecraft versions. Never let the server run a wrong one.
        let Ok(mut data) = event.get() else { return };
        let right = match &data.packet {
            ServerboundPacket::Java(Java::SUseItemOn(used)) => {
                !bedrock && used.position == (pos.x, pos.y, pos.z)
            }
            ServerboundPacket::Bedrock(Bedrock::SInventoryTransaction(_)) => bedrock,
            _ => false,
        };
        if !changed || !right {
            eprintln!("/craft needs an update for this Minecraft version");
            msg(&data.player, "/craft doesn't work with this server version.");
            data.cancelled = true;
            _ = event.set(data);
            return;
        }
        // Without NOTIFY_LISTENERS clients never see the table.
        let quiet = BlockFlags::FORCE_STATE | BlockFlags::SKIP_DROPS;
        schedule_delayed_task(1, move |server| async move {
            _ = &server;
            if world.get_block_state_id(pos) == table {
                world.set_block_state(pos, before, quiet).await;
            }
        });
        data.player.get_world().set_block_state(pos, table, quiet).await;
    }
}

fn table_state() -> Option<u16> {
    get_block_by_name("minecraft:crafting_table").map(|block| get_default_state_from_block(&block).id)
}

/// Air in reach and outside of the player, preferably above their head.
fn free_spot(world: &World, player: &Player) -> Option<BlockPos> {
    let (x, y, z) = player.get_position();
    let feet = BlockPos { x: x.floor() as i32, y: y.floor() as i32, z: z.floor() as i32 };
    let around = [(2, 0), (-2, 0), (0, 2), (0, -2), (2, 2), (-2, 2), (2, -2), (-2, -2)];
    [(0, 3, 0), (0, 4, 0)]
        .into_iter()
        .chain([1, 0, 2, 3, -1].into_iter().flat_map(|y| around.map(|(x, z)| (x, y, z))))
        .map(|(x, y, z)| BlockPos { x: feet.x + x, y: feet.y + y, z: feet.z + z })
        .filter(|pos| (world.get_min_y()..=world.get_max_y()).contains(&pos.y))
        .find(|pos| world.get_block_state(*pos).is_air)
}

fn java_use(pos: BlockPos) -> Vec<u8> {
    let (x, y, z) = (pos.x as u64 & 0x3ff_ffff, pos.y as u64 & 0xfff, pos.z as u64 & 0x3ff_ffff);
    let mut payload = vec![0]; // main hand
    payload.extend((x << 38 | z << 12 | y).to_be_bytes());
    payload.push(0); // face
    payload.extend([0.5_f32; 3].into_iter().flat_map(f32::to_be_bytes));
    payload.extend([0; 3]); // inside block, against world border, sequence
    payload
}

fn bedrock_use(pos: BlockPos) -> Vec<u8> {
    // No legacy request and slots, "use item", no inventory actions, "click block", trigger.
    let mut payload = vec![0, 0, 2, 0, 0, 1];
    for n in [pos.x, pos.y, pos.z] {
        let mut n = ((n << 1) ^ (n >> 31)) as u32;
        while n > 0x7f {
            payload.push(n as u8 | 0x80);
            n >>= 7;
        }
        payload.push(n as u8);
    }
    payload.extend([0; 3]); // face, hotbar slot, main hand
    payload.extend([0; 8]); // no item
    payload.extend([0; 24]); // player and click position
    payload.extend([0, 1, 0]); // block id, client prediction and cooldown
    payload
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packets_are_encoded_like_the_clients_do() {
        let pos = BlockPos { x: 310, y: 64, z: -422 };
        // The start of a packet a real Bedrock client sent.
        let real = [0, 0, 2, 0, 0, 1, 0xec, 0x04, 0x80, 0x01, 0xcb, 0x06];
        assert_eq!(bedrock_use(pos)[..12], real);
        assert_eq!(bedrock_use(pos).len(), 50);
        let java = java_use(pos);
        let packed = u64::from_be_bytes(java[1..9].try_into().unwrap()) as i64;
        assert_eq!((packed >> 38, packed << 52 >> 52, packed << 26 >> 38), (310, 64, -422));
        assert_eq!(java.len(), 25);
    }
}
