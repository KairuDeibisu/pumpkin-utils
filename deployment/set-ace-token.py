from pathlib import Path
import json
import os
import sys
import tomllib

token = sys.stdin.read().strip()
if len(token) < 30 or any(c.isspace() for c in token):
    raise SystemExit('Invalid or missing bot token')

path = Path('/var/lib/pumpkin/server/pumpkin.toml')
text = path.read_text()
anchor = '[plugins.overrides."ace-srv".environment]\n'
if text.count(anchor) != 1 or 'ACE_SRV_BOT_TOKEN =' in text:
    raise SystemExit('Ace SRV environment section missing or token already configured')
updated = text.replace(anchor, anchor + 'ACE_SRV_BOT_TOKEN = ' + json.dumps(token) + '\n', 1)
parsed = tomllib.loads(updated)
assert parsed['plugins']['overrides']['ace-srv']['environment']['ACE_SRV_BOT_TOKEN'] == token
tmp = path.with_name(path.name + '.ace-srv-new')
fd = os.open(tmp, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
with os.fdopen(fd, 'w') as handle:
    handle.write(updated)
os.replace(tmp, path)
print('Ace SRV bot token configured in pumpkin.toml.')
