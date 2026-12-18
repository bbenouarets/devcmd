# devcmd documentation

| Topic | Contents |
| --- | --- |
| [Installation](installation.md) | Install (script, Homebrew, source), update, background service |
| [Devices & pairing](pairing.md) | Link devices with a code, list them, unlink them |
| [Security](security.md) | TLS, certificate pinning, SPAKE2 pairing, sharing, tokens |
| [Git between devices](git.md) | `share`, `clone`, `repos`, `devcmd://` remotes |
| [Vault sync](vault-sync.md) | Keep Obsidian vaults and folders in sync, resolve conflicts |
| [Remote builds](remote-builds.md) | Build, test and run Go, Rust, C#, Swift/Xcode, Node.js, Python and Java/Kotlin on another device |
| [Remote Docker & ports](remote-docker.md) | Use the Docker engine and services of another device |
| [Handoff](handoff.md) | Continue working on another device – branch and uncommitted changes |
| [Remote shell](shell.md) | A terminal on another device, without SSH |
| [Files & clipboard](files-clipboard.md) | `send` files, `clip` and a shared clipboard |
| [Network](network.md) | Devices outside the LAN (Tailscale, VPN), Wake-on-LAN, `status` |
| [Mirrors](mirror.md) | Backup copies of other devices' repositories |
| [MCP server](mcp.md) | `devcmd mcp` – your devices as tools for AI agents |
| [Cleaning up](clean.md) | `devcmd clean` – build output, caches and workspaces |
| [Logs](logs.md) | `devcmd logs` – service, container and user service logs of other devices |
| [Remote debugging](remote-debugging.md) | `devcmd debug` – run under the debugger there, attach from here |
| [Dev servers & ports](ports.md) | `devcmd ports` – running dev servers here and on other devices |
| [TUI](tui.md) | The git interface in the terminal: tabs, keys, mouse |
| [Configuration](configuration.md) | `config.toml`, files and directories, environment variables |
| [Skill for AI agents](agent-skill.md) | `npx skills add bbenouarets/devcmd` |
| [Troubleshooting](troubleshooting.md) | Common messages and what to do |
| [Development](development.md) | Code layout, tests, protocols |

## Command overview

| Command | Purpose | Docs |
| --- | --- | --- |
| `devcmd` / `devcmd tui [path]` | Open the git TUI | [TUI](tui.md) |
| `devcmd pair [code] [--host H]` | Show a code / connect with a code | [Pairing](pairing.md) |
| `devcmd devices` | This device, paired and nearby devices | [Pairing](pairing.md) |
| `devcmd unpair <device>` | Remove the link on both sides | [Pairing](pairing.md) |
| `devcmd share [--to D]` | Publish a repository | [Git](git.md) |
| `devcmd clone <device>/<repo> [dir]` | Clone a repository | [Git](git.md) |
| `devcmd repos [device]` | Repositories of a device | [Git](git.md) |
| `devcmd handoff <device> [--env] [--include P]` | Continue the current work on another device | [Handoff](handoff.md) |
| `devcmd pickup [name] [--dir D] [--as B]` | Take over a handoff | [Handoff](handoff.md) |
| `devcmd shell [--on D] [-- command]` | Shell on another device | [Remote shell](shell.md) |
| `devcmd send <paths…> [--to D]` | Files and folders to another device's Downloads | [Files & clipboard](files-clipboard.md) |
| `devcmd clip --to D \| --from D \| --sync on\|off` | Clipboard between devices | [Files & clipboard](files-clipboard.md) |
| `devcmd status [device]` | CPU, memory, disk, uptime | [Network](network.md#status) |
| `devcmd wake <device>` | Wake-on-LAN | [Network](network.md#wake-on-lan) |
| `devcmd address <device> [host[:port]]` | Addresses outside the LAN | [Network](network.md) |
| `devcmd mirror add\|list\|update\|remove` | Backup mirrors | [Mirrors](mirror.md) |
| `devcmd mcp` | MCP server on stdio | [MCP server](mcp.md) |
| `devcmd clean [path] [--older-than N] [--caches] [--remote]` | Free disk space taken by builds | [Cleaning up](clean.md) |
| `devcmd ports [--on D\|all] [--all]` | Running dev servers and their ports | [Dev servers & ports](ports.md) |
| `devcmd logs [source] [--on D] [-f] [--list]` | Logs of the service, containers, user services | [Logs](logs.md) |
| `devcmd debug [--on D] [--vscode] [-- args]` | Run under the debugger there, attach from here | [Remote debugging](remote-debugging.md) |
| `devcmd clean --auto on\|off [path]` | Clean up old build output in the background | [Cleaning up](clean.md#automatically) |
| `devcmd vault add\|list\|sync\|remove\|conflicts\|diff\|resolve` | Vault sync | [Vault sync](vault-sync.md) |
| `devcmd build\|test\|run [--on D\|all] [--watch]` | Remote builds (`all`: every build device at once) | [Remote builds](remote-builds.md) |
| `devcmd remote --on D -- <command>` | Run any command in the project there | [Remote builds](remote-builds.md) |
| `devcmd builder on\|off\|status\|clean` | Manage accepting builds | [Remote builds](remote-builds.md) |
| `devcmd docker connect\|disconnect\|status\|proxy` | Remote Docker | [Remote Docker](remote-docker.md) |
| `devcmd compose --on D …` | `docker compose` there, with the project files | [Remote Docker](remote-docker.md) |
| `devcmd forward [--on D] [--auto] 5432 8080:80` | Ports of a device as `localhost` (`--auto`: its dev servers) | [Remote Docker](remote-docker.md) |
| `devcmd allow\|deny [builds\|docker\|ports\|logs\|shell\|files\|clipboard] [--for D]` | Sharing, for all or some devices | [Security](security.md#sharing) |
| `devcmd update [--all] [--check]` | Update to the latest release (also paired devices) | [Installation](installation.md#updating) |
| `devcmd service status\|install\|uninstall\|run` | Background service | [Installation](installation.md) |

Every command has `--help`.
