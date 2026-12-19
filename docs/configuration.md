# Configuration

## Files and directories

| | Linux | macOS |
| --- | --- | --- |
| Configuration (`config.toml`, `peers.gitconfig`, certificate) | `~/.config/devcmd/` | `~/Library/Application Support/devcmd/` |
| TUI Lua configuration (`init.lua`, modules in `lua/`) | `~/.config/devcmd/` | `~/Library/Application Support/devcmd/` |
| Data (repositories, vault repositories, mirrors, build workspaces, waiting handoffs) | `~/.local/share/devcmd/` | `~/Library/Application Support/devcmd/` |
| Docker sockets | `$XDG_RUNTIME_DIR/devcmd/` | `~/.devcmd/run/` |
| Service logs | `journalctl --user -u devcmd` | `~/Library/Logs/devcmd.log` |

`config.toml` and `tls-key.der` have mode `0600` – they hold tokens and the private key.

## `config.toml`

devcmd writes the file itself; values can be changed by hand. The service reloads changes automatically.

```toml
[device]
name = "Laptop"    # device name on the network, for peers and in the vault history (default: hostname)

[server]
serve = true       # run the server in the service
port = 9420
mirror_wip = true  # devices mirroring this one also get local branches, stashes and uncommitted changes (docs/mirror.md)

[service]
auto = true        # set up the service automatically on first use

[sync]
check_secs = 5     # how often to look for local changes
quiet_secs = 4     # how long the vault has to be quiet
fetch_secs = 30    # how often to ask other devices
notify = true      # desktop notifications

[build]
accept = false     # accept builds from paired devices (devcmd allow builds)
devices = []       # only these paired devices (ids; devcmd allow builds --for …); empty: all
keep_days = 14     # delete workspaces of other devices unused for this many days (0: keep)
projects = []      # only these projects (devcmd allow builds --project …); empty: all
                   # – every share below takes `devices` as well

[docker]
accept = false     # share the Docker engine (devcmd allow docker)
connect = []       # connected engines of paired devices (devcmd docker connect)

[ports]
accept = false     # localhost services for paired devices (devcmd allow ports)

[shell]
accept = false     # shells for paired devices (devcmd allow shell)

[logs]
accept = false     # paired devices may read logs here (devcmd allow logs)

[clean]
auto = false       # delete old build output in the background (devcmd clean --auto on ~/code)
paths = ["/home/me/code"]  # folders with projects for the automatic cleanup
older_than_days = 30       # only projects untouched for this many days
warn_free_gb = 10          # warn and remove old build workspaces when less disk space is free (0: never)
caches = false             # then also clear tool caches (devcmd clean --auto on --caches)

[cache]
host = false       # keep the shared build cache here (devcmd cache host on)
max_gb = 20        # its size limit
use = "<peer id>"  # use the cache of this device (devcmd cache use <device>)
token = "…"        # credential of build tools on this machine (only /cache/, only loopback)

[files]
accept = true      # receive files (devcmd send)
dir = "/home/me/Inbox"   # where they land (default: Downloads)

[clipboard]
accept = false     # paired devices may read/set the clipboard (devcmd allow clipboard)
sync = false       # shared clipboard (devcmd clip --sync on)

[browse]
accept = false     # paired devices may list and fetch files of the home directory (devcmd allow browse)
hidden = false     # also hidden files (dotfiles); keys and tokens are never handed out
guarded = false    # macOS: also Desktop, Documents, Downloads … (macOS asks for permission)

[env]
accept = false     # paired devices may read/write .env files of projects (devcmd allow env)
[[env.project]]    # projects whose .env files are synced (devcmd env sync on)
path = "/home/me/code/app"
devices = []       # peer ids; empty = all paired devices

[dotfiles]
accept = false     # paired devices may sync dotfiles with this device (devcmd allow dotfiles)
remote = "devcmd://mac/devcmd/dotfiles.git"   # the store this device syncs with (set by devcmd dotfiles add/sync)

[t3]
accept = true                         # devcmd allow t3: threads may be moved here
auto_restart = false                  # devcmd t3 restart --auto on: the service restarts T3 Code for new certificates
[t3.proxy]                            # devcmd t3 proxy on: T3 Code over HTTPS (absent: off)
port = 13773                          # https://0.0.0.0:13773
upstream = 3773                       # T3 Code on 127.0.0.1 (default: the running T3 Code's port, else 3773)
names = ["box.lan"]                   # more names for the certificate
```

The terminal interface has its own section ([TUI](tui.md#themes-and-styling)); the Themes tool writes the style keys with a live preview:

```toml
[tui]
theme = "gruvbox-dark"     # default (catppuccin-mocha), tokyonight, nord, rose-pine, … light, high-contrast, terminal
border = "rounded"         # rounded, plain, double, thick, none
statusline = "blocks"      # blocks, powerline (Nerd Font), plain
icons = "unicode"          # unicode, nerd, ascii
transparent = true         # false: paint the scheme's background
density = "comfortable"    # comfortable, compact
cursorline = true
toolbar = ["git", "devices", "run", "ports", "docker"]   # pinned tools; the rest open with /
startscreen = true         # start screen when the TUI opens
leader = " "               # leader key of the key sequences (<leader>g = Git …)
timeoutlen = 1000          # ms an ambiguous key sequence waits before the shorter mapping runs
whichkey_delay = 300       # ms before the which-key popup shows what can follow
[tui.colors]               # single colours on top of the scheme
accent = "#ff8800"         # #rrggbb or a name (blue, lightred, reset …)
[tui.keys]                 # mappings in mode normal: action = key
palette = "ctrl+k"
docker = "<leader>D"       # a tool, by its id or title
"status.stage" = "S"       # any action name (see docs/lua.md)
```

Keys, options, commands, autocommands and tools of your own can also come from `init.lua` next to `config.toml` – Lua, modelled on Neovim; its settings win over `[tui]`. See [Keymaps and init.lua](lua.md).

Time-limited shares (`devcmd allow … --for-time`) are kept as `[[timed]]` entries (`what`, `peer`, `until` as Unix time) until they end.

On top of that come `[[peer]]` entries (paired devices with address, tokens, certificate fingerprint `fp`, learned `mac` and `seen` addresses and `extra` addresses from `devcmd address`), `[[vault]]` entries and `[[mirror]]` entries. devcmd manages them through `pair`/`unpair`, `address`, `vault add`/`remove` and `mirror add`/`remove`.

Scheduled jobs and revoked devices are lists:

```toml
[[schedule]]               # devcmd schedule add
name = "nightly-tests"
args = ["test", "--on", "all"]
dir = "/home/me/src/app"
every = 86400              # seconds
at = "03:00"               # local time (optional)

[[revoked]]                # devcmd revoke
id = "7a97ef8317c6"
name = "old-laptop"
fp = "4d7a…"               # its certificate fingerprint
at = 1797567098
pending = []               # devices that still have to be told
```

The schedule's state (last run, exit code) and logs are in `<data>/devcmd/schedule/`.

## Environment variables

| Variable | Effect |
| --- | --- |
| `DEVCMD_NO_SERVICE=1` | Do not set up the background service automatically |
| `DEVCMD_NO_NOTIFY=1` | No desktop notifications |
| `DEVCMD_DEVICE=<name>` | Override the device name |
| `DEVCMD_RUNTIME_DIR=<dir>` | Directory for Docker sockets |
| `XDG_CONFIG_HOME`, `XDG_DATA_HOME` | Config and data directories (Linux; handy to simulate devices in isolation) |
