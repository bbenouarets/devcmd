---
name: devcmd
description: Use devcmd, the user's own CLI, to move git repositories between their devices, sync Obsidian vaults or folders, pair devices, and build, test or run Go, Rust and C# projects on another paired device (remote builds). Use it when the user mentions devcmd, pairing a laptop/MacBook/PC, sharing or cloning a repo to or from another of their machines, vault sync or sync conflicts, building on the Linux box or Mac, or devcmd:// git remotes. Also use it when changing or testing devcmd itself.
---

# devcmd

`devcmd` is one binary. On each of the user's devices it is both a git server and a client:

- It pairs devices with a 6-digit code.
- It shares git repositories over the LAN.
- It keeps Obsidian vaults in sync.
- It runs remote builds.
- It includes a git TUI.

A background service is set up automatically the first time a command runs. That service runs the server, keeps the vaults in sync, and finds paired devices again after an IP change.

## Rules for agents

- **Never run bare `devcmd` or `devcmd tui`.** Both open an interactive full-screen TUI. Use the subcommands below instead.
- **`devcmd pair` without a code blocks for up to 5 minutes.** It waits for the other device. Start it in the background and read the code from its output. To join, run `devcmd pair <code>` on the other device.
- **Running `devcmd vault resolve` without a flag is interactive.** Pass a flag: `devcmd vault resolve <id> --current|--other|--both`.
- **The first `devcmd` command on a machine installs a user service** (systemd user unit `devcmd.service` on Linux, LaunchAgent `dev.devcmd` on macOS). That is intended on the user's own machines. In tests and sandboxes, set `DEVCMD_NO_SERVICE=1` to prevent it.
- **Do not run `devcmd builder on` without the user's say-so.** It lets paired devices run code on this machine. Builds are opt-in for that reason.
- **Do not print or copy tokens.** The tokens in the config file are secrets.

## Commands

### Devices
```sh
devcmd pair                      # show a code here, wait for the other device
devcmd pair 483120 [--host IP:9420]   # join the device showing the code
devcmd devices                   # this device, paired devices (online, repos, builds), nearby devices
devcmd unpair <device>           # remove the link on both sides
```
A device can be named by its slug (as in `devcmd://slug/...`), its display name or its id.

### Git repositories
```sh
devcmd share [--to <device>] [--remote lan] [--name NAME]   # publish the current repo
devcmd repos [<device>]                                      # list repos of a device
devcmd clone <device>/<repo> [dir]
```
Remotes use `devcmd://<device>/<repo>.git`, not an IP. Linked repos include `peers.gitconfig` in the devcmd config dir, which maps those URLs to the device's current address and adds a credential helper. Because of that, plain `git pull` and `git push` work. Do not replace these remote URLs with IP addresses.

### Vault and folder sync
```sh
devcmd vault add <folder> [--name NAME] [--from <device>]
devcmd vault list
devcmd vault sync [NAME]
devcmd vault conflicts
devcmd vault diff <id> [--lines]
devcmd vault resolve <id> --current|--other|--both
devcmd vault remove NAME          # stops syncing; files and history stay
```
- **Joining an existing vault:** when a paired device already has a vault with the same name, `vault add` joins it. Otherwise this device hosts the vault.
- **Conflicts:** most are merged automatically. Only real conflicts are listed for a decision.

### Remote builds (Go, Rust, C#)
```sh
devcmd builder on|off|status|clean   # on the build device (opt-in)
devcmd build [--on <device>] [-r] [--lang go|rust|csharp] [-- tool args]
devcmd test  [--on <device>] [-r] [-- tool args]
devcmd run   [--on <device>] [-r] [-- program args]
devcmd remote [--on <device>] -- '<shell command>'
```
- **Project detection:** the nearest `go.mod`, `Cargo.toml` or `*.csproj`/`*.sln` above the current directory decides the language. devcmd then runs `go build ./...`, `cargo build` or `dotnet build`. With `-r` it adds `-trimpath -ldflags=-s -w`, `--release` or `-c Release`.
- **What is sent:** all files git does not ignore, including uncommitted changes. Only changed files are transferred, and the build device keeps an incremental workspace.
- **Output and exit code:** output is streamed live. The exit code of the remote command becomes devcmd's exit code.
- **Binaries:** after a successful `build` they are in `.devcmd/out/<device>/`. They are built natively for the build device's OS and architecture. `.devcmd/` is git-excluded automatically.
- **Choosing a device:** without `--on`, devcmd picks the only online device that accepts builds and has the toolchain. If several qualify, pass `--on`.
- **Limits:** `run` does not forward stdin. Ctrl-C stops the remote job.

### Service
```sh
devcmd service status | install | uninstall | run
```
- **`install`** also restarts the service with the current binary. Run it after an update.
- **`uninstall`** turns off auto-install as well.

Logs:
- Linux: `journalctl --user -u devcmd -f`
- macOS: `~/Library/Logs/devcmd.log`

## Files

| | Linux | macOS |
|---|---|---|
| Config (`config.toml`, mode 0600, contains tokens) | `~/.config/devcmd/` | `~/Library/Application Support/devcmd/` |
| Data (repos, build workspaces, pairing state) | `~/.local/share/devcmd/` | `~/Library/Application Support/devcmd/` |

Config sections: `[device] name`, `[server] port (9420) / serve`, `[service] auto`, `[build] accept`, `[sync] ...`, `[[peer]]` and `[[vault]]` entries.

## Troubleshooting

- **A device is shown as "offline" or cannot be found.** Both devices must be on the same LAN. The firewall must allow TCP 9420 and UDP 5353 (mDNS). If discovery fails, pair with `--host <ip>:9420`.
- **"not paired" or "refuses access".** Pair again with `devcmd pair`.
- **"runs an older devcmd" or 404 on builds.** Update the other device, then run `devcmd service install` there.
- **"<tool> is not installed on X".** Install go, cargo or dotnet on the build device. `devcmd builder status` there shows which toolchains it found.
- **Updating devcmd from source:** run `scripts/update.sh` in the checkout. It does a git pull, builds, installs and restarts the service.

## Working on devcmd itself (Rust)

- **Checks:** `cargo test`, `cargo clippy --all-targets`. Keep both clean.
- **Never touch the real config or vaults in tests.** Isolate each simulated device with `XDG_CONFIG_HOME=<tmp>/cfg XDG_DATA_HOME=<tmp>/data DEVCMD_DEVICE=<name> DEVCMD_NO_SERVICE=1 DEVCMD_NO_NOTIFY=1`.
- **Simulating two devices:** give each its own `[server] port`, start each with `devcmd service run &`, then pair them with `--host 127.0.0.1:<port>`. `scripts/demo-sync.sh` does this for vault sync.
- **Module map:**
  - `server.rs`: HTTP, git http-backend, `/api/*`
  - `peers.rs`: pairing, `devcmd://`
  - `build.rs`: remote builds
  - `discovery.rs`: mDNS
  - `sync/`: vault sync and the service
  - `tui/`: the TUI
- **Commit messages:** plain, with no AI attribution trailers.
