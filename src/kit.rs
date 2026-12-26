//! Operator inventory tools: /repair, /stash and /unstash.

use std::fs;

use pumpkin_plugin_api::{
    Player, Server,
    command::{CommandError, CommandSender, ConsumedArgs},
    commands::CommandHandler,
    common::{NbtEntry, NbtTag, NbtTree},
    item_stack::ItemStack,
    text::TextComponent,
};
use serde_json::{Value, json};

use crate::{key, lock, msg, player_only};

fn failed(message: &str) -> CommandError {
    CommandError::CommandFailed(TextComponent::text(message))
}

pub struct Repair;
impl CommandHandler for Repair {
    async fn handle(
        &self,
        sender: CommandSender,
        _server: Server,
        _args: ConsumedArgs,
    ) -> Result<i32, CommandError> {
        let player = player_only(&sender)?;
        let inventory = player.get_inventory();
        let Some(item) = inventory.get_main_hand() else {
            return Err(failed("Hold the item you want to repair."));
        };
        if !item.is_damageable().await {
            return Err(failed("That item has no durability."));
        }
        if item.get_damage().await == 0 {
            msg(&player, "That item is already fully repaired.");
            return Ok(1);
        }
        item.set_damage(0).await;
        inventory.set_main_hand(Some(item)).await;
        msg(&player, "Item repaired.");
        Ok(1)
    }
}

// ---- NBT trees <-> JSON, lossless (floats are stored as their bit patterns) ----

fn tag_to_json(tag: &NbtTag) -> Value {
    match tag {
        NbtTag::Byte(v) => json!({"b": v}),
        NbtTag::Short(v) => json!({"s": v}),
        NbtTag::Int(v) => json!({"i": v}),
        NbtTag::Long(v) => json!({"l": v}),
        NbtTag::Float(v) => json!({"f": v.to_bits()}),
        NbtTag::Double(v) => json!({"d": v.to_bits()}),
        NbtTag::ByteArray(v) => json!({"ba": v}),
        NbtTag::StringTag(v) => json!({"str": v}),
        NbtTag::ListTag(v) => json!({"list": v}),
        NbtTag::Compound(entries) => {
            json!({"c": entries.iter().map(|e| json!([e.key, e.value])).collect::<Vec<_>>()})
        }
        NbtTag::IntArray(v) => json!({"ia": v}),
        NbtTag::LongArray(v) => json!({"la": v}),
    }
}

fn tree_to_json(tree: &NbtTree) -> Value {
    json!({"root": tree.root, "tags": tree.tags.iter().map(tag_to_json).collect::<Vec<_>>()})
}

fn json_to_tag(value: &Value) -> Option<NbtTag> {
    let (kind, v) = value.as_object()?.iter().next()?;
    let ints = |v: &Value| -> Option<Vec<i64>> { v.as_array()?.iter().map(Value::as_i64).collect() };
    Some(match kind.as_str() {
        "b" => NbtTag::Byte(i8::try_from(v.as_i64()?).ok()?),
        "s" => NbtTag::Short(i16::try_from(v.as_i64()?).ok()?),
        "i" => NbtTag::Int(i32::try_from(v.as_i64()?).ok()?),
        "l" => NbtTag::Long(v.as_i64()?),
        "f" => NbtTag::Float(f32::from_bits(u32::try_from(v.as_u64()?).ok()?)),
        "d" => NbtTag::Double(f64::from_bits(v.as_u64()?)),
        "ba" => NbtTag::ByteArray(ints(v)?.into_iter().map(i8::try_from).collect::<Result<_, _>>().ok()?),
        "str" => NbtTag::StringTag(v.as_str()?.to_owned()),
        "list" => NbtTag::ListTag(ints(v)?.into_iter().map(u32::try_from).collect::<Result<_, _>>().ok()?),
        "c" => NbtTag::Compound(
            v.as_array()?
                .iter()
                .map(|e| {
                    Some(NbtEntry {
                        key: e.get(0)?.as_str()?.to_owned(),
                        value: u32::try_from(e.get(1)?.as_u64()?).ok()?,
                    })
                })
                .collect::<Option<_>>()?,
        ),
        "ia" => NbtTag::IntArray(ints(v)?.into_iter().map(i32::try_from).collect::<Result<_, _>>().ok()?),
        "la" => NbtTag::LongArray(ints(v)?),
        _ => return None,
    })
}

fn json_to_tree(value: &Value) -> Option<NbtTree> {
    Some(NbtTree {
        root: u32::try_from(value.get("root")?.as_u64()?).ok()?,
        tags: value.get("tags")?.as_array()?.iter().map(json_to_tag).collect::<Option<_>>()?,
    })
}

// ---- stash storage: <data>/stash/<uuid>.json = {"stack": [newest last]} ----

fn stash_path(player: &Player) -> (String, String) {
    let dir = format!("{}/stash", lock().data_path);
    let file = format!("{dir}/{}.json", key(player));
    (dir, file)
}

fn load_stack(player: &Player) -> Result<Vec<Value>, CommandError> {
    let (_, file) = stash_path(player);
    match fs::read_to_string(&file) {
        Ok(raw) => serde_json::from_str::<Value>(&raw)
            .ok()
            .and_then(|v| v.get("stack")?.as_array().cloned())
            .ok_or_else(|| failed("Your stash file is damaged; ask an admin to check it.")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(_) => Err(failed("Could not read your stash.")),
    }
}

fn save_stack(player: &Player, stack: &[Value]) -> Result<(), CommandError> {
    let (dir, file) = stash_path(player);
    if stack.is_empty() {
        return match fs::remove_file(&file) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(_) => Err(failed("Could not save your stash.")),
        };
    }
    let bytes = serde_json::to_vec(&json!({"stack": stack})).map_err(|_| failed("Could not encode your stash."))?;
    let tmp = format!("{file}.tmp");
    fs::create_dir_all(&dir)
        .and_then(|()| fs::write(&tmp, bytes))
        .and_then(|()| fs::rename(&tmp, &file))
        .map_err(|_| failed("Could not save your stash."))
}

async fn encode(item: Option<ItemStack>) -> Result<Value, CommandError> {
    let Some(item) = item else { return Ok(Value::Null) };
    match item.to_nbt().await {
        Ok(Some(tree)) => Ok(tree_to_json(&tree)),
        Ok(None) => Ok(Value::Null),
        Err(_) => Err(failed("An item in your inventory could not be saved; nothing was stashed.")),
    }
}

fn decode(value: &Value) -> Result<Option<ItemStack>, ()> {
    if value.is_null() {
        return Ok(None);
    }
    let tree = json_to_tree(value).ok_or(())?;
    ItemStack::from_nbt(&tree).map(Some).ok_or(())
}

fn decode_list(entry: &Value, field: &str, len: usize) -> Result<Vec<Option<ItemStack>>, ()> {
    let list = entry.get(field).and_then(Value::as_array).ok_or(())?;
    let mut items: Vec<Option<ItemStack>> = list.iter().map(decode).collect::<Result<_, _>>()?;
    items.resize_with(len, || None);
    Ok(items)
}

pub struct Stash;
impl CommandHandler for Stash {
    async fn handle(
        &self,
        sender: CommandSender,
        _server: Server,
        _args: ConsumedArgs,
    ) -> Result<i32, CommandError> {
        let player = player_only(&sender)?;
        let inventory = player.get_inventory();
        let mut storage = Vec::new();
        for item in inventory.get_storage_contents() {
            storage.push(encode(item).await?);
        }
        let mut armor = Vec::new();
        for item in inventory.get_armor_contents() {
            armor.push(encode(item).await?);
        }
        let off_hand = encode(inventory.get_off_hand()).await?;
        if storage.iter().chain(&armor).all(Value::is_null) && off_hand.is_null() {
            return Err(failed("Your inventory is empty; nothing to stash."));
        }
        let mut stack = load_stack(&player)?;
        stack.push(json!({"storage": storage, "armor": armor, "off_hand": off_hand}));
        // Save before clearing so a failed write never loses items.
        save_stack(&player, &stack)?;
        inventory.clear_all().await;
        inventory.set_off_hand(None).await;
        inventory.sync();
        msg(
            &player,
            &format!("Inventory stashed ({} in your stash). Use /unstash to restore it.", stack.len()),
        );
        Ok(1)
    }
}

pub struct Unstash;
impl CommandHandler for Unstash {
    async fn handle(
        &self,
        sender: CommandSender,
        _server: Server,
        _args: ConsumedArgs,
    ) -> Result<i32, CommandError> {
        let player = player_only(&sender)?;
        let mut stack = load_stack(&player)?;
        let Some(entry) = stack.last().cloned() else {
            return Err(failed("You have nothing stashed."));
        };
        let (storage, armor, off_hand) = (|| {
            Ok::<_, ()>((
                decode_list(&entry, "storage", 36)?,
                decode_list(&entry, "armor", 4)?,
                decode(entry.get("off_hand").unwrap_or(&Value::Null))?,
            ))
        })()
        .map_err(|()| failed("Your newest stash could not be read; it was left in place."))?;
        // Remove it from disk first so a crash can't let it be restored twice.
        stack.pop();
        save_stack(&player, &stack)?;
        let inventory = player.get_inventory();
        inventory.set_storage_contents(storage).await;
        inventory.set_armor_contents(armor).await;
        inventory.set_off_hand(off_hand).await;
        inventory.sync();
        msg(
            &player,
            &if stack.is_empty() {
                "Inventory restored. Your stash is now empty.".to_owned()
            } else {
                format!("Inventory restored ({} left in your stash).", stack.len())
            },
        );
        Ok(1)
    }
}
