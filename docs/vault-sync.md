# Vault sync

devcmd keeps folders – typically Obsidian vaults – in sync on all paired devices. No cloud, with a full history and automatic conflict resolution.

## Setting up

```sh
# Device A: share the vault
devcmd vault add ~/Obsidian/Notes

# Device B (paired): same name → finds the vault on A and joins it
devcmd vault add ~/Obsidian/Notes
```

`vault add` looks for a vault with the same name (directory name or `--name`) on the paired devices. If there is one, this device joins it; otherwise the vault lives on this device.

| Option | Effect |
| --- | --- |
| `--name <name>` | Vault name (default: directory name) |
| `--from <device>` | Device that holds the vault (default: found automatically) |

An empty folder is filled, an existing one is merged. The background service picks up new vaults automatically.

## How the service works

- Local changes are committed once the vault has been quiet for a few seconds (not in the middle of typing), at the latest after one minute.
- Changes from other devices are fetched and applied every 30 seconds. Obsidian reloads changed notes by itself.
- Device-specific files are not synced: `.obsidian/workspace*.json`, cache, `.trash/`, `.DS_Store` …
- Every change ends up in the history with the device name (`git log` in the vault) – nothing is lost for good.

## Conflicts

When the same note is edited on two devices, devcmd resolves automatically:

- changes in different places of a note
- the same change on both devices, or a difference in whitespace only
- both devices only added lines (lists, daily notes, logs): both additions stay
- one device simply kept writing (one version extends the other)
- deleted on one device, edited on the other: the edit stays
- Obsidian settings (`.obsidian/`): the newer version wins

What cannot be decided safely (the same line changed differently, an image replaced on both devices):

- The note keeps a clean version – **never conflict markers**.
- Both versions are stored in `.devcmd-sync/conflicts/` (invisible to Obsidian, synced as well).
- Every device shows a desktop notification; the TUI shows `▲ 2 sync conflicts` in the top right.

```sh
devcmd vault conflicts                 # open conflicts of all vaults
devcmd vault diff <id> [--lines]       # compare both versions (word diff)
devcmd vault resolve                   # interactive: [c] current · [o] other · [b] both · [e] merge in the editor
devcmd vault resolve <id> --current | --other | --both
```

"Keep both" puts the other version next to it as `Note (conflict <device> <date>).md`.

## Commands

| Command | Purpose |
| --- | --- |
| `devcmd vault add <path> [--from D] [--name N]` | Sync a folder |
| `devcmd vault list` | Vaults, last sync, errors, open conflicts |
| `devcmd vault sync [name]` | Sync now |
| `devcmd vault remove <name>` | Stop syncing (files and history stay) |
| `devcmd vault conflicts` / `diff` / `resolve` | View and resolve conflicts |

Intervals and notifications are under `[sync]` in the [configuration](configuration.md).

## Trying it out safely

```sh
scripts/demo-sync.sh start     # two simulated devices (pc, laptop) under /tmp/devcmd-demo
scripts/demo-sync.sh stop      # stop
scripts/demo-sync.sh clean     # remove
```

The demo has its own configuration and its own service processes. Your real vaults, `~/.config/devcmd` and the real service are not touched.
