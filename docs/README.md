# devcmd documentation

| Topic | Contents |
| --- | --- |
| [Installation](installation.md) | Install (script, Homebrew, source), update, background service |
| [Devices & pairing](pairing.md) | Link devices with a code, list them, unlink them |
| [Security](security.md) | TLS, certificate pinning, SPAKE2 pairing, sharing, tokens |
| [Git between devices](git.md) | `share`, `clone`, `repos`, `devcmd://` remotes |
| [Vault sync](vault-sync.md) | Keep Obsidian vaults and folders in sync, resolve conflicts |
| [Dotfiles](dotfiles.md) | Shell, git and editor settings the same on every device, with versions per OS or device |
| [Remote builds](remote-builds.md) | Build, test and run Go, Rust, C#, Swift/Xcode, Node.js, Python and Java/Kotlin on another device |
| [Remote Docker & ports](remote-docker.md) | Use the Docker engine and services of another device |
| [Handoff](handoff.md) | Continue working on another device – branch and uncommitted changes; park them there as a stash |
| [T3 Code](t3.md) | Move T3 Code threads (agent sessions) to another device with their context; T3 Code over HTTPS |
| [`.env` sync](env-sync.md) | Keep the `.env` files of a project in sync with paired devices |
| [Remote shell](shell.md) | A terminal on another device, without SSH |
| [Files & clipboard](files-clipboard.md) | `send` files, `clip` and a shared clipboard |
| [Network](network.md) | Devices outside the LAN (Tailscale, VPN), Wake-on-LAN, `status` |
| [Mirrors](mirror.md) | Backup copies of other devices' repositories |
| [MCP server](mcp.md) | `devcmd mcp` – your devices as tools for AI agents |
| [Cleaning up](clean.md) | `devcmd space` and `devcmd clean` – what fills the disk, build output, caches and workspaces |
| [Logs](logs.md) | `devcmd logs` – service, container and user service logs of other devices |
| [Remote debugging](remote-debugging.md) | `devcmd debug` – run under the debugger there, attach from here |
| [Dev servers & ports](ports.md) | `devcmd ports` – running dev servers here and on other devices |
| [Development tools](dev-tools.md) | `up` (.devcmd.toml), tests on push, `test --split`, `bench`, `release`, `profile`, `devcontainer` |
| [Data & services](data-services.md) | `image push/pull`, database snapshots, `expose` with a QR code |
| [Tasks](tasks.md) | `devcmd tasks` – a task manager for builds, tests and dev servers on every device |
| [Overview & everyday use](overview.md) | `dashboard`, `schedule`, battery and `--on auto`, `session` handover |
| [macOS app](../apps/macos/README.md) | The SwiftUI app: build, run, pages |
| [TUI](tui.md) | The git interface in the terminal: tools, keys, mouse, command palette, notifications, themes; dotfiles editor, T3 Code, backups and every devcmd command as a form |
| [Keymaps & init.lua](lua.md) | Leader sequences, which-key, modes, every action by name; `init.lua` (Lua): keymaps, options, commands, autocommands, tools of your own |
| [Plugins](plugins.md) | `devcmd.plugins` spec, Plugin Explorer, `devcmd plugins`, lockfile, writing a plugin |
| [Configuration](configuration.md) | `config.toml`, files and directories, environment variables |
| [Skill for AI agents](agent-skill.md) | `npx skills add bbenouarets/devcmd` |
| [Troubleshooting](troubleshooting.md) | Common messages and what to do |
| [Development](development.md) | Code layout, tests, protocols |

## Command overview

| Command | Purpose | Docs |
| --- | --- | --- |
| `devcmd` / `devcmd tui [path] [--clean]` | Open the git TUI (`--clean`: without init.lua) | [TUI](tui.md) |
| `devcmd tui --init` | Write a commented starter `init.lua` | [Keymaps & init.lua](lua.md) |
| `devcmd plugins [list\|install\|update\|sync\|clean\|restore\|check]` | TUI plugins of init.lua: install, update, lockfile | [Plugins](plugins.md) |
| `devcmd pair [code] [--host H]` | Show a code / connect with a code | [Pairing](pairing.md) |
| `devcmd devices` | This device, paired and nearby devices | [Pairing](pairing.md) |
| `devcmd unpair <device>` | Remove the link on both sides | [Pairing](pairing.md) |
| `devcmd share [--to D]` | Publish a repository | [Git](git.md) |
| `devcmd clone <device>/<repo> [dir]` | Clone a repository | [Git](git.md) |
| `devcmd repos [device]` | Repositories of a device | [Git](git.md) |
| `devcmd handoff <device> [--env] [--include P]` | Continue the current work on another device | [Handoff](handoff.md) |
| `devcmd pickup [name] [--dir D] [--as B]` | Take over a handoff | [Handoff](handoff.md) |
| `devcmd t3 move [thread] --to D [--full]` | Move a T3 Code thread with its context, repository and changes | [T3 Code](t3.md) |
| `devcmd t3 proxy [on\|off]` · `t3 proxy trust D` · `t3 list [--on D]` | T3 Code over HTTPS on port 13773, trusted on your devices | [T3 Code](t3.md#t3-code-over-https) |
| `devcmd t3 link D [--access A]` · `t3 restart [--when-idle]` | Link T3 Code with T3 Code on another device over the proxy; restart T3 Code for new certificates | [T3 Code](t3.md#linking-t3-code) |
| `devcmd t3 doctor [--on D\|--all]` | Check T3 Code across devices: versions, `allow t3`, proxy, certificates, restart needed | [T3 Code](t3.md#checking-the-setup) |
| `devcmd stash --to D [-m M] [--move] \| --from D` | Park uncommitted changes there as a git stash entry | [Handoff](handoff.md#stash-to-another-device) |
| `devcmd env sync on\|off [--with D] \| push --to D \| pull --from D \| status` | `.env` files in sync with paired devices | [`.env` sync](env-sync.md) |
| `devcmd shell [--on D] [-- command]` | Shell on another device | [Remote shell](shell.md) |
| `devcmd send <paths…> [--to D]` | Files and folders to another device's Downloads | [Files & clipboard](files-clipboard.md) |
| `devcmd clip --to D \| --from D \| --sync on\|off` | Clipboard between devices | [Files & clipboard](files-clipboard.md) |
| `devcmd status [device]` | CPU, memory, disk, uptime, power, build jobs | [Network](network.md#status) |
| `devcmd wake <device>` | Wake-on-LAN | [Network](network.md#wake-on-lan) |
| `devcmd address <device> [host[:port]]` | Addresses outside the LAN | [Network](network.md) |
| `devcmd mirror add\|list\|update\|remove` | Backup mirrors | [Mirrors](mirror.md) |
| `devcmd mirror push [repo\|--all] [--to all\|D,…]` | Every paired device keeps a backup of this device's repository | [Mirrors](mirror.md#mirroring-to-all-devices) |
| `devcmd mcp` | MCP server on stdio | [MCP server](mcp.md) |
| `devcmd space [--on D] [--clean [KEY…]] [--deep]` | What fills the disk; delete what is safe to delete | [Cleaning up](clean.md#what-fills-the-disk-devcmd-space) |
| `devcmd clean [path] [--older-than N] [--caches] [--remote]` | Free disk space taken by builds | [Cleaning up](clean.md) |
| `devcmd ports [--on D\|all] [--all]` | Running dev servers and their ports | [Dev servers & ports](ports.md) |
| `devcmd logs [source] [--on D] [-f] [--list]` | Logs of the service, containers, user services | [Logs](logs.md) |
| `devcmd debug [--on D] [--vscode] [-- args]` | Run under the debugger there, attach from here | [Remote debugging](remote-debugging.md) |
| `devcmd clean --auto on\|off [path]` | Clean up old build output in the background | [Cleaning up](clean.md#automatically) |
| `devcmd vault add\|list\|sync\|remove\|conflicts\|diff\|resolve` | Vault sync | [Vault sync](vault-sync.md) |
| `devcmd dotfiles add\|remove\|list\|sync\|diff\|conflicts\|resolve` | Dotfiles in sync with paired devices, versions per OS or device | [Dotfiles](dotfiles.md) |
| `devcmd vault add --preset vscode\|zed\|shell [--install]` | Editor settings and a shell snippet on every device | [Vault sync](vault-sync.md#settings-and-dotfiles) |
| `devcmd build\|test\|run [--on D\|all] [--watch]` | Remote builds (`all`: every build device at once) | [Remote builds](remote-builds.md) |
| `devcmd remote --on D -- <command>` | Run any command in the project there | [Remote builds](remote-builds.md) |
| `devcmd dev --on D [-- <command>]` | Dev server there with hot reload, ports on localhost | [Remote builds](remote-builds.md#dev-servers-with-hot-reload-devcmd-dev) |
| `devcmd builder on\|off\|status\|clean` | Manage accepting builds | [Remote builds](remote-builds.md) |
| `devcmd docker connect\|disconnect\|status\|proxy` | Remote Docker | [Remote Docker](remote-docker.md) |
| `devcmd compose --on D …` | `docker compose` there, with the project files | [Remote Docker](remote-docker.md) |
| `devcmd forward [--on D] [--auto] 5432 8080:80` | Ports of a device as `localhost` (`--auto`: its dev servers) | [Remote Docker](remote-docker.md) |
| `devcmd allow\|deny [builds\|docker\|ports\|logs\|shell\|files\|clipboard\|browse\|env\|dotfiles] [--for D] [--project P] [--for-time 1h]` | Sharing, for all or some devices (builds: or projects), optionally for a limited time | [Security](security.md#sharing) |
| `devcmd audit [--since 1d] [--device D] [--what shell] [--json]` | Which device used what here, and when | [Security](security.md#audit-log) |
| `devcmd up [--on D] [--init] [--no-logs]` · `devcmd down` | Project environment from `.devcmd.toml`: compose, ports, logs | [Development tools](dev-tools.md#project-environment-devcmd-up) |
| `devcmd hooks install [--on D] [--shared]\|uninstall\|status` | Tests on every push, result as notification | [Development tools](dev-tools.md#tests-on-push) |
| `devcmd test --split [--on D,…]` | Divide the tests between devices | [Development tools](dev-tools.md#distributed-test-runs) |
| `devcmd bench [--on D,…] [--time] [-- args]` | Compare benchmarks across devices | [Development tools](dev-tools.md#benchmark-comparison) |
| `devcmd release [--archive] [--out DIR]` | Release binaries for every platform | [Development tools](dev-tools.md#release-builds-for-every-platform) |
| `devcmd profile [--on D] [--seconds N]` | Profile there, flamegraph here | [Development tools](dev-tools.md#remote-profiling) |
| `devcmd devcontainer up\|shell\|sync\|down [--on D]` | Dev container on another device | [Development tools](dev-tools.md#dev-containers-on-another-device) |
| `devcmd image push --to D \| pull --from D <images…>` | Docker images without a registry | [Data & services](data-services.md#moving-docker-images) |
| `devcmd db dump\|restore\|copy [device:]container` | Database snapshots | [Data & services](data-services.md#database-snapshots) |
| `devcmd expose <port> [--minutes N]` | A port in the LAN with a QR code | [Data & services](data-services.md#sharing-a-port-with-a-qr-code) |
| `devcmd dashboard [--watch] [--web]` | All devices at a glance | [Overview](overview.md#dashboard) |
| `devcmd schedule add\|list\|run\|log\|pause\|resume\|remove` | Scheduled devcmd jobs | [Overview](overview.md#scheduled-jobs) |
| `devcmd session --to D [--session S]` | Hand over a tmux/zellij session | [Overview](overview.md#handing-over-terminal-sessions) |
| `devcmd revoke <device>` | Lock out a lost device everywhere | [Security](security.md#locking-out-a-lost-device) |
| `devcmd rotate [--force]` | New certificate and tokens | [Security](security.md#rotating-keys) |
| `devcmd update [--all] [--check]` | Update to the latest release (also paired devices, then verifies the version each runs) | [Installation](installation.md#updating) |
| `devcmd service status\|install\|uninstall\|run` | Background service | [Installation](installation.md) |

Every command has `--help`.
