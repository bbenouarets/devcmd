---
name: devcmd
description: Use devcmd (github.com/bbenouarets/devcmd), a single-binary CLI, to move git repositories between their devices, sync Obsidian vaults or folders, pair devices, build, test or run Go, Rust and C# projects on another paired device (remote builds), use the Docker engine of another device (remote Docker, compose) and forward its ports. Use it when the user mentions devcmd, pairing a laptop/MacBook/PC, sharing or cloning a repo to or from another of their machines, vault sync or sync conflicts, building on the Linux box or Mac, remote Docker or docker contexts that point to another device, reaching a service of another device as localhost, or devcmd:// git remotes. Also use it when changing or testing devcmd itself.
---

# devcmd

`devcmd` is one binary. On each of the user's devices it is both a git server and a client:

- It pairs devices with a 6-digit code.
- It shares git repositories over the LAN.
- It keeps Obsidian vaults in sync.
- It runs remote builds.
- It lets one device use another device's Docker engine and ports, while Docker itself stays private.
- It hands off work in progress (branch + uncommitted changes) to another device.
- It opens shells on another device without SSH.
- It updates itself from GitHub releases.
- It includes a git TUI.

A background service is set up automatically the first time a command runs. That service runs the server, keeps the vaults in sync, and finds paired devices again after an IP change.

If `devcmd` is not installed (`command -v devcmd` fails), ask the user before installing it. The installer builds it from source on macOS and Linux:

```sh
curl -fsSL https://raw.githubusercontent.com/bbenouarets/devcmd/main/scripts/install.sh | bash
```

Full documentation: https://github.com/bbenouarets/devcmd/tree/main/docs

## Rules for agents

- **Never run bare `devcmd` or `devcmd tui`.** Both open an interactive full-screen TUI. Use the subcommands below instead.
- **`devcmd pair` without a code blocks for up to 5 minutes.** It waits for the other device. Start it in the background and read the code from its output. To join, run `devcmd pair <code>` on the other device.
- **Running `devcmd vault resolve` without a flag is interactive.** Pass a flag: `devcmd vault resolve <id> --current|--other|--both`.
- **The first `devcmd` command on a machine installs a user service** (systemd user unit `devcmd.service` on Linux, LaunchAgent `dev.devcmd` on macOS). That is intended on the user's own machines. In tests and sandboxes, set `DEVCMD_NO_SERVICE=1` to prevent it.
- **Do not grant access without the user's say-so.** That covers `devcmd allow builds|docker|ports|shell` and `devcmd builder on`. Builds let paired devices run code here. Docker access equals root. Ports expose services that are bound to localhost. A shell can do anything the user can.
- **`devcmd shell` without a command is interactive.** Agents should pass a command: `devcmd shell --on <device> -- '<command>'` (or pipe commands in). The remote exit code is not passed on – print it yourself if needed (`cmd; echo rc=$?`).
- **`devcmd update --all` updates other devices too.** Only run it when the user asked to update their devices.
- **`devcmd forward` and `devcmd docker proxy` run until they are stopped.** Start them in the background and stop them when you are done.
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
Remotes use `devcmd://<device>/<repo>.git`, not an IP. Linked repos include `peers.gitconfig` in the devcmd config dir, which maps those URLs to `http://127.0.0.1:<port>/~peer/<device>/` and adds a credential helper. The local devcmd server forwards those requests over TLS to the device; commands like `clone`/`share --to` start a temporary server when the service is not running. Because of that, plain `git pull` and `git push` work. Do not replace these remote URLs with IP addresses.

### Handoff and remote shell
```sh
devcmd handoff <device>             # send branch + staged/unstaged/untracked changes; this tree stays unchanged
devcmd pickup --list                # on the other device: waiting handoffs
devcmd pickup [name] [--dir DIR] [--as BRANCH]   # inside the repo: restore; elsewhere: clone + restore
devcmd allow shell                  # on the device to reach (opt-in)
devcmd shell [--on <device>] [-- '<command>']
```
- **Pickup needs a clean working tree** (tracked files) and stops if the local branch has commits the handoff lacks – then use `--as <new-branch>`.
- **Handoff does not carry** ignored files, stashes or other branches.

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
devcmd allow builds                  # on the build device (opt-in; same as: devcmd builder on)
devcmd builder status|clean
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

### Remote Docker, compose and port forwarding
```sh
devcmd allow [builds|docker|ports]   # on the device that shares; no argument: show what is shared
devcmd deny builds|docker|ports
devcmd docker connect [<device>]     # creates docker context "<device>" -> local socket -> devcmd -> its engine
docker --context <device> ps         # then use docker as usual (or: docker context use <device>)
devcmd docker status | disconnect <device> | proxy <device>
devcmd compose [--on <device>] up -d       # sends the project (like builds), runs `docker compose -p <folder>` there
devcmd forward [--on <device>] 5432 8080:80   # localhost:LOCAL -> that device's localhost:REMOTE
```
- **Docker connections:** the background service serves the local socket (macOS: `~/.devcmd/run/docker-<device>.sock`, Linux: `$XDG_RUNTIME_DIR/devcmd/`). Every Docker connection is tunnelled through devcmd's port 9420. `exec -it`, `attach`, `logs -f`, `build` and `save` all work.
- **Bind mounts with plain `docker -v $(pwd):…`** refer to paths on the other device. For project files, use `devcmd compose`: it syncs the folder first, so relative bind mounts work. It needs `allow builds` on the other device. Ctrl-C on `compose up` stops the containers cleanly.
- **Port forwarding** only reaches services on the other device's localhost, never further into the network. Publish container ports on `127.0.0.1:…` there and forward them here.
- **Tunnel errors:** they show up as Docker errors that start with `devcmd:`, for example "does not share Docker", "no Docker engine is running there" or "not paired".
- **Encryption:** all traffic between devices uses TLS on port 9420. Each device pins the certificate fingerprint of its peers at pairing; the pairing code is checked with SPAKE2 and never sent. A "presented a different certificate" error means interception or a reinstall on the other side: ask the user before pairing again. Devices shown as "paired before encryption – pair again" need the new version on both sides and a new `devcmd pair`.

### Updates
```sh
devcmd update [--check] [--all]     # latest GitHub release; --all also paired devices (they fetch it themselves)
```
Homebrew installs: `brew upgrade devcmd`. Source checkouts: `scripts/update.sh`.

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

Config sections: `[device] name`, `[server] port (9420) / serve`, `[service] auto`, `[build] accept`, `[docker] accept / connect`, `[ports] accept`, `[sync] ...`, `[[peer]]` and `[[vault]]` entries.

## Troubleshooting

- **A device is shown as "offline" or cannot be found.** Both devices must be on the same LAN. The firewall must allow TCP 9420 and UDP 5353 (mDNS). If discovery fails, pair with `--host <ip>:9420`.
- **"not paired" or "refuses access".** Pair again with `devcmd pair`.
- **"runs an older devcmd" or 404 on builds.** Update the other device, then run `devcmd service install` there.
- **"<tool> is not installed on X".** Install go, cargo or dotnet on the build device. `devcmd builder status` there shows which toolchains it found.
- **Updating devcmd:** `devcmd update` (release binary), `brew upgrade devcmd`, or `scripts/update.sh` in a source checkout.
- **"too old to update remotely"** on `update --all`: that device runs a version before 0.2.0; it has to be updated there once.

## Working on devcmd itself (Rust)

- **Checks:** `cargo test`, `cargo clippy --all-targets`. Keep both clean.
- **Never touch the real config or vaults in tests.** Isolate each simulated device with `XDG_CONFIG_HOME=<tmp>/cfg XDG_DATA_HOME=<tmp>/data DEVCMD_DEVICE=<name> DEVCMD_NO_SERVICE=1 DEVCMD_NO_NOTIFY=1`.
- **Isolating Docker in tests:** set `DOCKER_CONFIG=<tmp>/docker`, so docker contexts do not touch `~/.docker`, and `DEVCMD_RUNTIME_DIR=/run/user/$UID/<short>` (unix socket paths are limited to about 100 bytes).
- **Simulating two devices:** give each its own `[server] port`, start each with `devcmd service run &`, then pair them with `--host 127.0.0.1:<port>`. `scripts/demo-sync.sh` does this for vault sync.
- **Module map:**
  - `server.rs`: HTTP, git http-backend, `/api/*`
  - `tls.rs`: certificate, TLS front, pinned client connections
  - `peers.rs`: SPAKE2 pairing, `devcmd://`
  - `build.rs`: remote builds
  - `tunnel.rs`: remote Docker, port forwarding and the remote shell (two-connection tunnel: `/api/tunnel/open` + `/api/tunnel/up`)
  - `handoff.rs`: handoff/pickup
  - `update.rs`: self-update and `/api/update`
  - `discovery.rs`: mDNS
  - `sync/`: vault sync and the service
  - `tui/`: the TUI
- **Commit messages:** plain, with no AI attribution trailers.
