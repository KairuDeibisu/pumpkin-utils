from pathlib import Path
import tomllib
import os
import pwd

server = Path('/var/lib/pumpkin/server')
config = server / 'pumpkin.toml'
text = config.read_text()
assert '[plugins.overrides.ace-srv]' not in text
assert '[plugins.overrides."ace-srv"]' not in text
anchor = '[advancement]'
assert text.count(anchor) == 1
override = '''[plugins.overrides."ace-srv"]
enabled = true
max_memory_mb = 128
allowed_permissions = ["fs.write.data", "fs.read.data", "http.outbound", "network.dns", "network.tcp.connect", "sys.env.ACE_SRV_BOT_TOKEN"]
blocked_permissions = []

[plugins.overrides."ace-srv".environment]

'''
updated = text.replace(anchor, override + anchor, 1)
parsed = tomllib.loads(updated)
assert len(parsed['plugins']['overrides']['ace-srv']['allowed_permissions']) == 6
assert parsed['plugins']['overrides']['ace-srv']['environment'] == {}
backup = config.with_name(config.name + '.pre-ace-srv-20261208')
assert not backup.exists()
backup.write_text(text)
backup.chmod(0o600)
config.write_text(updated)
config.chmod(0o600)

data = server / 'plugins/data/ace-srv'
data.mkdir(mode=0o700, exist_ok=True)
channel_config = data / 'config.toml'
assert not channel_config.exists()
channel_config.write_text('[channels]\nglobal = "1579094925189062736"\n\n[chat.canned_responses]\n\n[chat.console_command]\nenabled = false\n\n[chat.player_list]\ndelete_request = false\n\n[topic]\nenabled = false\n\n[linking]\nlinked_role = ""\n')
channel_config.chmod(0o600)
uid = pwd.getpwnam('pumpkin').pw_uid
gid = pwd.getpwnam('pumpkin').pw_gid
os.chown(data, uid, gid)
os.chown(channel_config, uid, gid)
print('Ace SRV permissions and chat channel configured; bot token still required.')
