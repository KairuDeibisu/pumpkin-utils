# Pumpkin Utils

Pumpkin SMP plugin for player utilities and Bedrock whitelist management.

## Commands

| Command | Access | Action |
| --- | --- | --- |
| `/?` | Everyone | Show command help. |
| `/pos show`, `/pos hide` | Everyone | Show or hide a live sidebar with dimension and block coordinates. |
| `/spawn` | Everyone | Teleport to main spawn. |
| `/back` | Everyone | Return to the previous plugin teleport location. Each player has a 12-location, in-memory history. |
| `/tpa <player>` | Everyone | Ask to teleport to another player. |
| `/tpahere <player>` | Everyone | Ask another player to teleport to you. |
| `/tpaccept [player]` | Everyone | Accept all pending incoming requests, or only the named player’s request. |
| `/tpadeny` | Everyone | Decline the newest incoming request. |
| `/tpacancel` | Everyone | Cancel your outgoing request. |
| `/tpatoggle` | Everyone | Toggle all incoming teleport requests. |
| `/tpaignore <player>` | Everyone | Toggle ignoring requests from a named player. |
| `/trash` | Everyone | Open a bin. Anything left in it is destroyed when it closes. |
| `/afk` | Everyone | Toggle AFK. Players who do not press a movement key (WASD or jump) for 5 minutes are marked AFK automatically; walking or jumping clears it. Being pushed, knocked back or carried by water does not, and neither does looking around. AFK players show as `[AFK]` in the tab list and the change is announced to everyone. They do not count toward the players needed to sleep through the night. |
| `/fly` | Operators (level 2+) | Toggle flight. |
| `/god` | Operators (level 2+) | Toggle invulnerability. |
| `/feed` | Operators (level 2+) | Fill hunger and saturation. |
| `/craft` | Operators (level 2+) | Open a crafting table anywhere. |
| `/top` | Operators (level 2+) | Teleport to the highest block where you stand. In the Nether that is the bedrock roof. `/back` returns. |
| `/spawn <player>` | Permission level 2+ | Send an online player to spawn. |
| `/setspawn` | Permission level 4 | Set spawn to your current location. |
| `/spawn set <x> <y> <z>` | Permission level 4 | Set spawn to absolute or `~` relative coordinates in your dimension. |
| `/bedrock whitelist add <Xbox gamertag>` | Permission level 4 | Resolve the Xbox XUID and add its native Bedrock UUID to the SMP whitelist. |
| `/bedrock whitelist remove <Xbox gamertag>` | Permission level 4 | Remove a Bedrock player from the SMP whitelist. |
| `/bedrock whitelist list` | Permission level 4 | List the Bedrock players on the SMP whitelist. |

Teleport requests expire after two minutes. Position display, teleport requests, ignore settings, and return history reset when the plugin or server restarts. Main spawn is stored in the plugin data folder as `spawn.json` and survives restarts. When no custom spawn is set, `/spawn` uses the overworld spawn.

## Tab list

Java players see a header with the server's name and address, and a footer with the player count and TPS. They see everyone's ping in milliseconds next to their name, `[Owner]` in front of JustATempest and `[Mod]` in front of other operators, who are listed first. None of it shows in chat.

## AppleSkin

Players with the mod [AppleSkin](https://modrinth.com/mod/appleskin) see their exact saturation and exhaustion on the hunger bar. There is nothing to set up. If the plugin is reloaded while the server runs, players have to rejoin to see it again.

## Build and deployment

The project builds as a `wasm32-wasip2` component against the Pumpkin source running on the SMP server. `/opt/pumpkin/pumpkin-server-source` links to `/opt/pumpkin/source`. The plugin's live path is `/var/lib/pumpkin/server/plugins/pumpkin-utils.wasm`.

`/usr/local/bin/update.sh` builds the plugin alongside a new Pumpkin server build. `/usr/local/libexec/pumpkin-cutover.sh` installs both after a one-minute restart announcement and checks the plugin load log. Run `update.sh --check` to check for an available Pumpkin update without installing it.

To set the Overworld border at startup, put its diameter in blocks in
`plugins/data/pumpkin-utils/world-border.txt`. For example, use `25000`
for a border 25,000 blocks wide.
