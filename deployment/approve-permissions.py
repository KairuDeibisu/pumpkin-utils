from pathlib import Path
import tomllib

path = Path('/var/lib/pumpkin/server/pumpkin.toml')
original = path.read_text()
anchor = '[plugins.overrides.pumpkin-bedrock-whitelist.environment]\n'
assert original.count(anchor) == 1
assert '[plugins.overrides.pumpkin-utils]' not in original
addition = '''
[plugins.overrides.pumpkin-utils]
enabled = true
max_memory_mb = 64
allowed_permissions = ["http.outbound", "sys.env.PUMPKIN_OPENXBL_API_KEY", "fs.read.data", "fs.write.data"]
blocked_permissions = []

[plugins.overrides.pumpkin-utils.environment]
'''
updated = original.replace(anchor, anchor + addition, 1)
parsed = tomllib.loads(updated)
assert set(parsed['plugins']['overrides']['pumpkin-utils']['allowed_permissions']) == {
    'http.outbound', 'sys.env.PUMPKIN_OPENXBL_API_KEY', 'fs.read.data', 'fs.write.data'
}
backup = path.with_name(path.name + '.pre-pumpkin-utils-20261208')
assert not backup.exists()
backup.write_text(original)
backup.chmod(0o600)
path.write_text(updated)
path.chmod(0o600)
print('Approved Pumpkin Utils plugin permissions; retained prior plugin override for recovery.')
