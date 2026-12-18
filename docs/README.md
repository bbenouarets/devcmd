# devcmd documentation

| Topic | Contents |
| --- | --- |
| [Installation](installation.md) | Install, update, background service, uninstall |
| [Devices & pairing](pairing.md) | Link devices with a code, list them, unlink them |
| [Security](security.md) | TLS, certificate pinning, SPAKE2 pairing, sharing, tokens |
| [Git between devices](git.md) | `share`, `clone`, `repos`, `devcmd://` remotes |
| [Vault sync](vault-sync.md) | Keep Obsidian vaults and folders in sync, resolve conflicts |
| [Remote builds](remote-builds.md) | Build, test and run Go, Rust and C# on another device |
| [Remote Docker & ports](remote-docker.md) | Use the Docker engine and services of another device |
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
| `devcmd vault add\|list\|sync\|remove\|conflicts\|diff\|resolve` | Vault sync | [Vault sync](vault-sync.md) |
| `devcmd build\|test\|run [--on D]` | Remote builds | [Remote builds](remote-builds.md) |
| `devcmd remote --on D -- <command>` | Run any command in the project there | [Remote builds](remote-builds.md) |
| `devcmd builder on\|off\|status\|clean` | Manage accepting builds | [Remote builds](remote-builds.md) |
| `devcmd docker connect\|disconnect\|status\|proxy` | Remote Docker | [Remote Docker](remote-docker.md) |
| `devcmd compose --on D …` | `docker compose` there, with the project files | [Remote Docker](remote-docker.md) |
| `devcmd forward [--on D] 5432 8080:80` | Ports of a device as `localhost` | [Remote Docker](remote-docker.md) |
| `devcmd allow\|deny [builds\|docker\|ports]` | Sharing | [Security](security.md) |
| `devcmd service status\|install\|uninstall\|run` | Background service | [Installation](installation.md) |

Every command has `--help`.
