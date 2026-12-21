<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/wordmark-dark.svg">
  <img src="assets/wordmark-light.svg" alt="devcmd" width="400">
</picture>

**Git, sync, builds and Docker across your own devices – one binary, no cloud, encrypted.**

[![CI](https://img.shields.io/github/actions/workflow/status/bbenouarets/devcmd/ci.yml?branch=main&style=flat-square&label=CI&logo=githubactions&logoColor=white)](https://github.com/bbenouarets/devcmd/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/github/license/bbenouarets/devcmd?style=flat-square&color=4f46e5)](LICENSE)
[![Rust 2024](https://img.shields.io/badge/Rust-2024-b7410e?style=flat-square&logo=rust&logoColor=white)](https://www.rust-lang.org)
[![Platform](https://img.shields.io/badge/platform-macOS%20%7C%20Linux-334155?style=flat-square&logo=apple&logoColor=white)](docs/installation.md)
[![Encryption](https://img.shields.io/badge/TLS%20%2B%20SPAKE2-pinned-059669?style=flat-square&logo=letsencrypt&logoColor=white)](docs/security.md)
[![Agent Skill](https://img.shields.io/badge/agent%20skill-npx%20skills%20add-22d3ee?style=flat-square&logo=anthropic&logoColor=white)](docs/agent-skill.md)
[![Last commit](https://img.shields.io/github/last-commit/bbenouarets/devcmd?style=flat-square&color=64748b)](https://github.com/bbenouarets/devcmd/commits/main)

[Installation](docs/installation.md) · [Documentation](docs/README.md) · [Security](docs/security.md) · [Agent skill](docs/agent-skill.md)

</div>

---

devcmd connects your machines – say a MacBook and a Linux workstation – directly over the local network. Every installation is both server **and** client: devices are paired once with a 6-digit code and stay linked, even when their IP address changes. A lean Rust binary (~5 MB) with a small background service (~5 MB RAM).

## Features

| Feature | Description |
| --- | --- |
| 🔗 **Git between devices** | Share, clone and push repositories – with stable `devcmd://device/repo` remotes instead of IP addresses. [More](docs/git.md) |
| 📝 **Vault sync** | Keep Obsidian vaults and folders in sync on all devices, with history and automatic conflict resolution – also VS Code and Zed settings and a shared shell snippet (`--preset`). [More](docs/vault-sync.md) |
| 🛠️ **Remote builds** | Build, test and run Go, Rust, C#, Swift/Xcode, Node.js, Python and Java/Kotlin projects on another device – live output, `--watch`, binaries come back, a build cache shared between devices (Rust, Go, Gradle, Bazel). [More](docs/remote-builds.md) |
| 🐳 **Remote Docker** | Use another device's Docker engine as a Docker context, including `compose` – without exposing Docker to the network; manage containers, images, volumes, networks and compose projects of every engine in the TUI, `devcmd docker stats/df/prune --on <device>`, volume backups as tar.gz. [More](docs/remote-docker.md) |
| 🔀 **Handoff** | Continue on another device mid-change: branch, staged and unstaged changes, new files and optionally `.env` files – no WIP commit. Or park them there as a stash with `devcmd stash --to`. [More](docs/handoff.md) |
| 🧠 **Skill sync** | `devcmd skills sync` links the agent skills you linked from git repositories (`~/.claude/skills/x -> ~/Projects/skills/x`) the same way on your other devices – finds or clones the repository there, repairs broken links. [More](docs/skills.md) |
| 🏠 **Dotfiles** | `devcmd dotfiles add ~/.gitconfig ~/.config/nvim` keeps shell, git and editor settings the same on your devices – merged like notes, versions per OS or device, keys and tokens never leave. [More](docs/dotfiles.md) |
| 🔑 **`.env` sync** | `devcmd env sync on` keeps the secrets of a project in sync with the same project on your other devices – encrypted, never through git. [More](docs/env-sync.md) |
| 💻 **Remote shell** | A terminal on another device without SSH – colours, `vim`, window size. [More](docs/shell.md) |
| 🔌 **Port forwarding** | Reach services of another device as `localhost` – `--auto` follows its dev servers. [More](docs/remote-docker.md#port-forwarding) |
| 📤 **Files & clipboard** | `devcmd send` like AirDrop between macOS and Linux, browse and fetch another device's files (`devcmd ls`/`fetch`, TUI), `devcmd clip` with text and images and an optional shared clipboard. [More](docs/files-clipboard.md) |
| 🌍 **Beyond the LAN** | Reach devices over Tailscale or a VPN, wake them with Wake-on-LAN, see CPU/RAM/disk with `devcmd status`. [More](docs/network.md) |
| 🗄️ **Mirrors** | Backup copies of another device's repositories – with unpushed branches, stashes and uncommitted changes – kept up to date in the background; `mirror restore` brings them back. `mirror push` puts one on every device. [More](docs/mirror.md) |
| ⚡ **Remote dev servers** | `devcmd dev --on workstation` runs `next dev`, Vite & co. there with hot reload – changes are mirrored at once, the ports appear on `localhost`; the background service keeps them running and brings them back after restarts on the same ports; a memory guard restarts `next dev` & co. when they grow too big (also `--here`). [More](docs/remote-builds.md#dev-servers-with-hot-reload-devcmd-dev) |
| 🧹 **Cleaning up** | `devcmd space` shows what fills the disk – caches, simulators, Xcode archives, Docker, AI models, VMs – and deletes what is safe; `devcmd clean` frees `target/`, `node_modules`, venvs and tool caches, also automatically. [More](docs/clean.md) |
| 📡 **Dev servers** | `devcmd ports` shows which dev servers run where – Vite, Django, Docker … – and how to reach them. [More](docs/ports.md) |
| 📜 **Logs** | `devcmd logs --on workstation docker:db -f` – service, container and user service logs of other devices. [More](docs/logs.md) |
| 🐞 **Remote debugging** | `devcmd debug --on workstation` runs the project under dlv, debugpy, node, gdbserver/lldb or JDWP there and attaches VS Code from here. [More](docs/remote-debugging.md) |
| 🧪 **Development tools** | `devcmd up` starts a project's environment from `.devcmd.toml` (compose, ports, logs), `devcmd hooks install` tests on every push, `devcmd test --split` divides tests between devices, `bench` compares them side by side, `release` builds for every platform at once, `profile` brings a flamegraph back, `devcontainer up --on workstation`. [More](docs/dev-tools.md) |
| 🗃️ **Data & services** | Move Docker images and database snapshots (Postgres, MySQL, MongoDB) between devices; `devcmd expose 5173` shows a QR code for the phone. [More](docs/data-services.md) |
| 📊 **Overview** | `devcmd dashboard` (terminal or web) with load history and warnings, `devcmd tasks` (a task manager for builds and tests on every device), `devcmd top --on mac`, scheduled jobs, battery-aware `--on auto`, and tmux sessions handed over with their scrollback. [More](docs/overview.md) |
| 🧵 **T3 Code** | Move a [T3 Code](https://github.com/pingdotgg/t3code) agent session to another device – context, repository, uncommitted changes – and it continues there; `t3 pull` fetches one from another device, `--project` takes a whole project; T3 Code over HTTPS for your other devices, and T3 Code linked across them in one command; `t3 chat` works with T3 Code from the terminal – threads, live conversations, messages, approvals – here or on another device, `t3 send` from scripts. [More](docs/t3.md) |
| 🤖 **MCP server** | `devcmd mcp` gives AI agents your devices as tools – builds, tests, shell, clipboard, handoff. [More](docs/mcp.md) |
| 🔒 **Encrypted** | TLS with pinned certificates, pairing via SPAKE2 – the code never crosses the network. `devcmd revoke` locks out a lost device everywhere, `devcmd rotate` replaces keys. [More](docs/security.md) |
| 🍏 **macOS app** | A native SwiftUI app with every feature in one window – dashboard, builds, Docker, ports, logs, vaults, sharing – plus a menu bar extra, notifications, widgets and one-click updates; attached to every release. [More](apps/macos/README.md) |
| 🖥️ **Git TUI** | A start screen with recent repositories, one lazygit-style Git view – files, branches, commits, stash and worktrees as panels next to the diff – with line and hunk staging, commit editor, log graph and search, interactive rebase, 3-way conflicts, reflog undo, fixup/autosquash, range cherry-pick, bisect, blame, tags, pull requests, devices, sync, Docker (containers with live stats, images, volumes, networks, compose, prune – local and remote engines), ports, builds/tests/debugging, logs and cleanup across all devices; a dotfiles editor, T3 Code threads (move, pull, doctor) and a T3 Code chat with live conversations, mirror backups with restore, build cache and updates – and every other devcmd command as a form that runs with live output – keyboard and mouse, a lualine-like statusline and a layout that adapts to the terminal (stacked or tabbed panes when narrow, a keys column when very wide, `<C-w>` window keys to resize, maximise and zen), Neovim-style leader sequences with a which-key popup, every key remappable and an `init.lua` for keymaps, commands, autocommands and tools of your own, plugins with a lazy.nvim-style manager and Plugin Explorer, a toolbar with a `/` tool launcher, Neovim-style colour schemes (Catppuccin, Tokyo Night, Gruvbox, Nord, Rosé Pine, Kanagawa …) with a live-preview picker. [More](docs/tui.md) |

## Installation

```sh
curl -fsSL https://raw.githubusercontent.com/bbenouarets/devcmd/main/scripts/install.sh | bash
```

The script installs the prebuilt binary for macOS or Linux (checksum-verified, no `sudo`) and puts it on your `PATH`. Or with Homebrew:

```sh
brew tap bbenouarets/devcmd https://github.com/bbenouarets/devcmd && brew install bbenouarets/devcmd/devcmd
```

Update with `devcmd update` – `devcmd update --all` updates your paired devices too. Building from source and other options: [Installation](docs/installation.md).

## Quick start

```sh
# Device A                              # Device B
devcmd pair                             devcmd pair 483120
#   Pairing code: 483 120               #   ✓ Paired with device-a
```

Then:

```sh
devcmd share                            # publish the current repository
devcmd clone device-a/project           # … and clone it on the other device

devcmd vault add ~/Obsidian/Notes       # on both devices: keep a vault in sync

devcmd build --on workstation -r        # release build there, binaries land in .devcmd/out/
devcmd docker connect workstation       # docker --context workstation ps
devcmd forward --on workstation 5432    # Postgres there as localhost:5432
devcmd shell --on workstation           # a terminal there, no SSH

devcmd handoff macbook                  # continue this work on the MacBook …
devcmd pickup                           # … there, inside the repository

devcmd                                  # git TUI in the current repository
```

A device shares builds, Docker, ports, its shell and clipboard only after you explicitly allow it (`devcmd allow builds|docker|ports|shell|clipboard|dotfiles`), for all paired devices or only some (`--for macbook`), optionally for a limited time (`--for-time 1h`). `devcmd audit` shows which device used what, and when.

## Skill for AI agents

So that Claude Code, Codex, Cursor and others use devcmd correctly:

```sh
npx skills add bbenouarets/devcmd
```

The skill explains the commands and the safety rules – for example, never grant access without consent and never print tokens. [More](docs/agent-skill.md)

Or as an MCP server: `claude mcp add devcmd -- devcmd mcp`. [More](docs/mcp.md)

## Documentation

| Topic | Contents |
| --- | --- |
| [Installation](docs/installation.md) | Install, update, background service, firewall |
| [Devices & pairing](docs/pairing.md) | Link, list and unlink devices |
| [Security](docs/security.md) | TLS, pinning, SPAKE2, sharing |
| [Git](docs/git.md) · [Vault sync](docs/vault-sync.md) · [Dotfiles](docs/dotfiles.md) · [Skill sync](docs/skills.md) | Repositories, folders, settings and agent skills across devices |
| [Remote builds](docs/remote-builds.md) · [Remote Docker](docs/remote-docker.md) | Use the compute and Docker engine of other devices |
| [Handoff](docs/handoff.md) · [T3 Code](docs/t3.md) · [Remote shell](docs/shell.md) | Move work between devices, work on another device |
| [Files & clipboard](docs/files-clipboard.md) · [Network](docs/network.md) | `send`, `ls`/`fetch`, `clip`, Tailscale/VPN, Wake-on-LAN, `status` |
| [Mirrors](docs/mirror.md) · [MCP server](docs/mcp.md) | Backups of other devices' repositories, devices as AI tools |
| [Development tools](docs/dev-tools.md) · [Data & services](docs/data-services.md) · [Overview](docs/overview.md) | Project environments, tests on push, tests, benchmarks, releases, profiling, dev containers, images, databases, dashboard, schedules |
| [Cleaning up](docs/clean.md) · [Dev servers & ports](docs/ports.md) | Free disk space, see running dev servers |
| [TUI](docs/tui.md) · [Keymaps & init.lua](docs/lua.md) · [Plugins](docs/plugins.md) · [Configuration](docs/configuration.md) | Interface, keymaps and Lua configuration, plugins, `config.toml`, paths |
| [Troubleshooting](docs/troubleshooting.md) · [Development](docs/development.md) | Help and contributing |

## Roadmap

Ideas for what comes next: [ROADMAP.md](ROADMAP.md).

## License

[MIT](LICENSE) © Björn Benouarets
