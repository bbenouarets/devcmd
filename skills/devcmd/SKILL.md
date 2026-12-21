---
name: devcmd
description: Use devcmd (github.com/bbenouarets/devcmd), a single-binary CLI, to move git repositories between their devices, sync Obsidian vaults, folders or dotfiles, pair devices, build, test or run Go, Rust, C#, Swift/Xcode, Node.js, Python and Java/Kotlin projects on another paired device (remote builds), use the Docker engine of another device (remote Docker, compose), forward its ports, hand off work in progress, open a shell there, send files or the clipboard, wake devices, check their load and mirror their repositories. Use it when the user mentions devcmd, pairing a laptop/MacBook/PC, sharing or cloning a repo to or from another of their machines, vault or dotfile sync and sync conflicts, building on the Linux box or Mac, remote Docker or docker contexts that point to another device, reaching a service of another device as localhost, sending a file or text to another of their machines, continuing work on another device, or devcmd:// git remotes. Also use it when changing or testing devcmd itself.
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
- It sends files (`devcmd send`) and the clipboard (`devcmd clip`) between devices.
- It reaches devices outside the LAN (Tailscale/VPN addresses), wakes them (Wake-on-LAN) and shows their load (`devcmd status`).
- It mirrors other devices' repositories as backups.
- It runs as an MCP server (`devcmd mcp`).
- It updates itself from GitHub releases.
- It includes a git TUI.

A background service is set up automatically the first time a command runs. That service runs the server, keeps the vaults in sync, and finds paired devices again after an IP change.

If `devcmd` is not installed (`command -v devcmd` fails), ask the user before installing it. The installer downloads the release binary for macOS or Linux:

```sh
curl -fsSL https://raw.githubusercontent.com/bbenouarets/devcmd/main/scripts/install.sh | bash
```

Full documentation: https://github.com/bbenouarets/devcmd/tree/main/docs

## Rules for agents

- **Never run bare `devcmd` or `devcmd tui`.** Both open an interactive full-screen TUI. Use the subcommands below instead. (`devcmd tui --init` is fine: it only writes a starter `init.lua` for the TUI and never overwrites one.)
- **`devcmd pair` without a code blocks for up to 5 minutes.** It waits for the other device. Start it in the background and read the code from its output. To join, run `devcmd pair <code>` on the other device.
- **Running `devcmd vault resolve` or `devcmd dotfiles resolve` without a flag is interactive** (so is `dotfiles add|sync` on a terminal when a local file differs). Pass a flag: `devcmd vault resolve <id> --current|--other|--both`, and run `dotfiles add|sync` with stdin not a terminal (`</dev/null`).
- **The first `devcmd` command on a machine installs a user service** (systemd user unit `devcmd.service` on Linux, LaunchAgent `dev.devcmd` on macOS). That is intended on the user's own machines. In tests and sandboxes, set `DEVCMD_NO_SERVICE=1` to prevent it.
- **Do not grant access without the user's say-so.** That covers `devcmd allow builds|docker|ports|logs|shell|clipboard|browse|dotfiles`, `devcmd builder on` and `devcmd clip --sync on`. Builds let paired devices run code here. Docker access equals root. Ports expose services that are bound to localhost. A shell can do anything the user can. Prefer `--for <device>` when the user only wants one device to have access, and `--for-time 1h` when it is only needed for a while.
- **`devcmd shell` without a command is interactive.** Agents should pass a command: `devcmd shell --on <device> -- '<command>'` (or pipe commands in). The remote exit code becomes devcmd's exit code.
- **`devcmd handoff --env` sends secrets** (ignored `.env` files) to the other device. Only use it when the user asked for it. The same goes for `devcmd env sync on|push|pull` and `devcmd allow env`.
- **`devcmd dotfiles add` changes the user's real dotfiles on every device that takes part** (a synced `~/.zshrc` runs code there). Only add or sync the paths the user named, and only after they asked. In tests, isolate `HOME` as well.
- **`devcmd build|test --watch` runs until stopped.** Do not use it in agent runs.
- **`devcmd update --all` updates other devices too.** Only run it when the user asked to update their devices.
- **`devcmd forward` and `devcmd docker proxy` run until they are stopped.** Start them in the background and stop them when you are done.
- **Do not print or copy tokens.** The tokens in the config file are secrets.
- **`devcmd revoke` and `devcmd rotate` change pairings on every device.** Only run them when the user asks. `rotate --force` makes offline devices pair again.
- **`devcmd db restore|copy` overwrite databases.** Never pass `-y` unless the user asked for exactly that target.
- **`devcmd docker prune` and `devcmd docker volume restore` delete or overwrite Docker data** (also on other devices with `--on`). Never pass `-y` unless the user asked for exactly that; when testing, limit prunes with `--filter label=…` to resources you created. `docker stats -w` runs until stopped.
- **`devcmd expose` opens a port to the whole LAN; `dashboard --watch|--web`, `profile` (until `--seconds`), `session` (attaches), `up` (with ports or logs) and `devcontainer shell` without a command run or block.** Use `session --no-attach`, `devcontainer shell -- <cmd>`, and start the others in the background.
- **`devcmd schedule add` creates a recurring job** in the user's background service – only on request.
- **`devcmd plugins install|update|sync` download and later run third-party Lua code in the user's TUI**, and `clean` deletes plugin directories. Only on request, and never with `--yes` for plugins the user did not name. `devcmd plugins` (list) and `check` change nothing.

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
devcmd stash --to <device> [-m msg] [--move]   # park uncommitted changes there as a git stash entry (its tree stays untouched)
devcmd stash --from <device>        # newest changes devcmd parked there -> stash@{0} here
devcmd env sync on|off [--with <device>] | push --to <device> | pull --from <device> | status   # .env files of this project, needs `allow env` there
devcmd pickup [name] [--dir DIR] [--as BRANCH]   # inside the repo: restore; elsewhere: clone + restore
devcmd t3 list [--on <device>]      # T3 Code threads
devcmd t3 move [thread] --to <device> [--full]   # T3 Code thread (default: the one this agent runs in) + transcript + repo state; continues there
devcmd t3 move --project [<project>] --to <device>   # all threads of a T3 project (default: this thread's); repo once, summary at the end
devcmd t3 pull <thread> --from <device> [--project [<p>]] [--full] [--keep] [--env]   # the reverse: fetch a thread (or project) from there; archived there afterwards
devcmd t3 proxy on                  # T3 Code here over HTTPS: https://0.0.0.0:13773 → http://127.0.0.1:3773
devcmd t3 proxy trust <device>      # trust that device's proxy certificate here (keychain / NSS)
devcmd t3 link <device> [--access approval-required]   # link T3 Code here with T3 Code there (proxy + trust on both, pairing code)
devcmd t3 restart [--when-idle]     # restart T3 Code here so it loads new certificates (refused while an agent works)
devcmd t3 doctor [--on <device>]    # ✓/!/✗ overview of the T3 setup here and on paired devices, with the fixing command
devcmd t3 chat [thread] [--on <device>]   # T3 Code in the TUI: threads, live conversation, send, stop, approvals (interactive – for the user)
devcmd t3 send <thread> "<msg>" [--wait] [--on <device>]   # message to a T3 thread; --wait prints the agent's answer
devcmd allow shell                  # on the device to reach (opt-in)
devcmd shell [--on <device>] [-- '<command>']
```
- **Pickup needs a clean working tree** (tracked files) and stops if the local branch has commits the handoff lacks – then use `--as <new-branch>`.
- **T3 not working across devices** (move refused, link fails, certificate errors): run `devcmd t3 doctor` first and follow its `→` lines.
- **`t3 move`** only when the user asks to move the session; it needs `devcmd allow t3` on the target. By default T3 Code imports the agent's own session there (full context, history shown as text); `--full` copies the thread 1:1. The thread is archived here once moved (after the agent's current answer); `--keep` leaves it. After a move, tell the user to continue on the target and stop working here. **`t3 pull`** needs `devcmd allow t3` on the device it fetches from (and `allow env` there for `--env`); nothing here. With `--project`, one failing thread doesn't stop the others; the exit code reports failures.
- **`t3 send`** starts work in another agent thread: only when the user asks, never to the thread you run in. `t3 chat` is interactive (a TUI) – suggest it to the user rather than running it.
- **`t3 restart`** restarts the T3 Code you may be running in: only when the user asks. Inside T3 Code use `--when-idle` (it waits for your answer to end); `t3 link` asks before restarting, and without a terminal it only says a restart is needed.
- **Handoff does not carry** ignored files (unless `--env` / `--include <path>`), stashes or other branches. The sender's copy is deleted after the pickup.

### Files, clipboard, network
```sh
devcmd send <paths…> [--to <device>]    # into the device's Downloads (never overwrites: "name (2)")
devcmd clip --to <device>               # this clipboard (or stdin) -> its clipboard; needs `allow clipboard` there
devcmd clip --from <device>             # its clipboard -> here (stdout when piped); text and PNG images
devcmd clip --to <device> --file x.png  # a file (text or PNG) -> its clipboard; --from <d> --out x.png saves it; --text: text only
devcmd ls <device>:<path>               # list a folder of its home directory; needs `allow browse` there
devcmd fetch <device>:<path> [dest]     # copy a file or folder from there (default: Downloads; never overwrites)
devcmd status [<device>]                # CPU load, memory, free disk, uptime
devcmd tasks [--on <device>] [-w] [--all] [--json]  # builds, tests, dev servers running on every device: load, status (any tool, whoever started it)
devcmd tasks stop <id> [--on <device>]  # end one with everything it started; devcmd tasks log <id>: output of devcmd jobs
devcmd top [--on <device>] [-n 15] [-w] [-m]  # processes with the highest CPU/memory there (-m: % of the whole device, not per core)
devcmd wake <device> [--no-wait]        # Wake-on-LAN (MAC learned while it was online)
devcmd address <device> [host[:port]] [--remove]   # extra addresses: Tailscale name/IP, VPN, fixed IP
devcmd mirror add <device> [repo] | list | update | remove <device> [repo] [--delete]
devcmd mirror restore <device> <repo> [dir] [--wip]   # working repo from a mirror: all branches local, remotes, stashes (+ uncommitted changes)
devcmd mirror push [repo|--all] [--to all|<device>,…]   # every paired device keeps a backup of this device's repository
devcmd ports [--on <device>|all] [--all]   # running dev servers: port, program, project, container, how to reach
devcmd space [--on <device>] [--deep]                 # what fills the disk: caches, simulators, archives, Docker, models, VMs, largest folders
devcmd space --clean [KEY...] [--dry-run] [--yes]      # delete the safe items (or the named ones)
devcmd clean [path] [--older-than 30] [--caches] [--remote] [--dry-run] [--yes]   # free disk: target/, node_modules, venvs, caches
devcmd clean --auto on|off [path] [--older-than 30] [--caches]   # service deletes old build output every 6 hours; --caches: also tool caches when the disk runs low
devcmd logs [devcmd|docker:<name>|unit:<name>] [--on <device>] [-n 100] [-f] [--list]   # logs here or there
devcmd debug [--on <device>] [--vscode] [--port P] [-- args]   # run under the debugger there, port forwarded here
devcmd forward --on <device> --auto [ports…]   # forward the device's dev servers as they start and stop
```
- **`devcmd space --clean` deletes for good** (not into the Trash); without keys it deletes all safe items. Show `devcmd space` first and only clean what the user agreed to; never name "check first" items without asking.
- **`devcmd hooks install` changes the repository's git hooks** – only when the user asks for tests on push.
- **`devcmd clean` deletes.** Run it with `--dry-run` first and only delete (`--yes`) when the user asked for it. Without `--yes` and without a terminal it only lists.
- **`devcmd clean --auto on` deletes in the background** – only enable it when the user asks for it.
- **`devcmd logs --on <device>`** needs `allow logs` there. Do not use `-f` in an agent (it never ends); read with `-n`.
- **`devcmd dev -d`** starts a dev server that keeps running in the background service (also after restarts) – prefer it in an agent, read with `devcmd dev logs <id>` (no `-f`), end it with `devcmd dev stop <id>` when done.
- **`devcmd dev`, `devcmd debug` and `forward --auto` run until stopped** and wait for a debugger/forever – start them in the background, or leave them to the user. `debug` needs `allow builds` and `allow ports` there.
- **`devcmd ports --on <device>`** needs `allow ports` there; localhost-only servers are reached with `devcmd forward --on <device> <port>`.
- **Outside the LAN:** devcmd tries the last address, mDNS, `devcmd address` entries and the addresses the device reported (e.g. its Tailscale IP). The pinned certificate is checked on every address.
- **Mirrors** are bare repos under `<data>/devcmd/repos/mirrors/<device>/`, updated by the service every 15 minutes. Before each update the source device copies its working copy's local branches/tags (`refs/devcmd/backup/heads|tags/*`), stash entries (`refs/devcmd/backup/stash/<n>`), remotes (`refs/devcmd/backup/meta`) and a snapshot of uncommitted changes (`refs/devcmd/wip/<unix time>`, newest 10, untracked files ≤ 5 MB, built with a temporary index) into its served bare repo (`backup.rs`, `POST /api/mirror/snapshot`; off with `[server] mirror_wip = false`). Restore with `devcmd mirror restore <device> <repo> [dir] [--wip]`.

### MCP
`devcmd mcp` is an MCP server on stdio (`claude mcp add devcmd -- devcmd mcp`) with tools like `devcmd_build`, `devcmd_test`, `devcmd_shell`, `devcmd_send`, `devcmd_clipboard_get`, `devcmd_handoff`.

### Vault and folder sync
```sh
devcmd vault add <folder> [--name NAME] [--from <device>]
devcmd vault add --preset vscode|zed|shell [--install]   # editor settings / shared shell snippet, right path per OS
devcmd vault list
devcmd vault sync [NAME]
devcmd vault conflicts
devcmd vault diff <id> [--lines]
devcmd vault resolve <id> --current|--other|--both
devcmd vault remove NAME          # stops syncing; files and history stay
```
- **Joining an existing vault:** when a paired device already has a vault with the same name, `vault add` joins it. Otherwise this device hosts the vault.
- **Conflicts:** most are merged automatically. Only real conflicts are listed for a decision.

### Dotfiles
```sh
devcmd allow dotfiles                                  # on every device that takes part (both sides are checked)
devcmd dotfiles add ~/.gitconfig ~/.config/nvim [--os|--host] [--from <device>]   # files/folders below home
devcmd dotfiles sync                                   # sync now; on another device: join
devcmd dotfiles list|status                            # paths and per-file state
devcmd dotfiles diff [path|id]                         # synced vs. local, or a conflict
devcmd dotfiles conflicts
devcmd dotfiles resolve <id> --current|--other|--both  # --current: synced version, --other: the other one (first sync: the local file)
devcmd dotfiles remove <path>                          # stop syncing; the files stay everywhere
```

### Skill sync
Agent skills that are symlinks into a git repository (`~/.claude/skills/x -> ~/Projects/repo/x`) are linked the same way on paired devices.
```sh
devcmd skills                                  # linked skills here and on the devices, state here
devcmd skills sync [--from <device>] [--dry-run]   # link missing ones to the same repository here; repairs broken links, never overwrites
devcmd skills sync --clone                     # also clone missing repositories (only when the user asked)
devcmd skills auto on|off                      # the service links new skills every 10 minutes
```
- **Built on vault sync:** an internal vault `<data>/devcmd/dotfiles` (`paths.txt` + `home/`) hosted as `devcmd/dotfiles.git` (unlisted, gated by `allow dotfiles`). The service syncs it like a vault.
- **First sync on a device never overwrites** a differing local file: it becomes a conflict and the file stays until resolved.
- **Versions:** `--os` stores `<file>##os.macos|linux`, `--host` `<file>##host.<device>`; the most specific matching one wins, the plain file is the default.
- **Never synced:** devcmd's config/keys, `~/.ssh` (except `config`), `~/.gnupg`, credential files (`.netrc`, `.npmrc`, `~/.aws` …), histories, private keys by content, symlinks out of home.

### Remote builds (Go, Rust, C#, Swift/Xcode, Node.js, Python, Java/Kotlin)
```sh
devcmd allow builds                  # on the build device (opt-in; same as: devcmd builder on)
devcmd builder status|clean
devcmd build [--on <device>] [-r] [--lang go|rust|csharp|swift|xcode|node|python|java] [-- tool args]
devcmd test  [--on <device>] [-r] [-- tool args]
devcmd run   [--on <device>] [-r] [-- program args]
devcmd remote [--on <device>] -- '<shell command>'
devcmd dev [--on <device>] [-p PORT] [-- <command>]   # dev server there with live file sync for hot reload, ports on localhost; default: dev = "…" in .devcmd.toml, package.json dev/start/serve, Django, Rails, Go (Air)
devcmd dev -d [--on <device>] …   # kept by the background service (survives restarts, same local ports); Ctrl-C while attached stops it, closing the terminal detaches
devcmd dev ls | logs [id] [-f] | attach [id] | stop [id|all]   # dev servers the service keeps
devcmd dev --here [-d]            # dev server on this machine, kept by the service (memory guard, back after restarts)
devcmd dev --mem-limit 3G|auto|off [--turbopack]   # memory guard: restart above the limit (default auto for Next.js; [dev] memory_limit); Turbopack for next dev
devcmd cache host on [--max 20G]     # this device keeps the shared build cache (sccache, Go, Gradle, Bazel)
devcmd cache use <device>|off        # builds here use it; devcmd cache [status|clear|env]
eval "$(devcmd cache env)"           # own shell: sccache env + GOCACHEPROG="devcmd cache goprog" (Go 1.24+)
```
- **Project detection:** the nearest project file above the current directory decides the language: `go.mod`, `Cargo.toml`, `*.csproj`/`*.sln`, `Package.swift`, `*.xcodeproj`/`*.xcworkspace`, `package.json`, `pyproject.toml`/`requirements.txt`, `build.gradle(.kts)`/`pom.xml`. devcmd runs the usual tool (`go build ./...`, `cargo build`, `dotnet build`, `swift build`, `xcodebuild`, npm/bun/pnpm/yarn, a venv + pip/uv, gradle/maven). `-r` selects the release configuration.
- **Sleeping build device:** if it has a known MAC, devcmd wakes it and waits up to a minute.
- **What is sent:** all files git does not ignore, including uncommitted changes. Only changed files are transferred, and the build device keeps an incremental workspace.
- **Output and exit code:** output is streamed live. The exit code of the remote command becomes devcmd's exit code.
- **Binaries:** after a successful `build` they are in `.devcmd/out/<device>/`. They are built natively for the build device's OS and architecture. `.devcmd/` is git-excluded automatically.
- **Choosing a device:** without `--on`, devcmd picks the only online device that accepts builds and has the toolchain. If several qualify, pass `--on`.
- **`--on all`** (build, test, remote): runs on this device and every build device with the toolchain in parallel, output prefixed with the device name, a summary at the end; exit code 0 only if all succeeded. Use it to test on Linux and macOS at once.
- **`--on auto`**: the least busy build device (CPU, memory, running jobs, free disk space, thermal throttling; laptops on battery only as a last resort). `--on all` skips laptops on battery unless all are.
- **Limits:** `run` does not forward stdin. Ctrl-C stops the remote job.
- **Only some projects:** `devcmd allow builds --project <repo folder name>` on the build device (repeatable); other projects get a 403 with that hint.

### Development tools
```sh
devcmd up [--on <device>] [--no-logs]     # .devcmd.toml: compose stack, forwarded ports, followed logs (blocks; --init writes the file)
devcmd down [--on <device>]               # stop that compose stack
devcmd hooks install [--on <device>]      # git pre-push hook: tests in the background on every push, notification with the result
devcmd hooks status | uninstall
devcmd test --split [--on a,b]            # divide tests (Go packages, Rust targets, test files, Java classes) between devices
devcmd bench [--on a,b] [-- args]         # benchmarks (go/cargo/pytest-benchmark/npm run bench/jmh) side by side
devcmd bench --time [--runs 3] -- <cmd>   # wall time of any command per device
devcmd release [--archive] [--out dir]    # one release build per platform in parallel -> dist/<os>-<arch>/
devcmd profile [--on d] [--seconds 30] [--no-open] [-- args]   # perf/xctrace/py-spy/--cpu-prof -> .devcmd/profile/
devcmd devcontainer up|shell|sync|down [--on d]   # devcontainer.json on another device's Docker (needs builds + docker shares)
```

### TUI plugins (init.lua: `devcmd.plugins({ "user/repo", … })`, docs/plugins.md)
```sh
devcmd plugins                         # list: state, commit, locked commit, URL (changes nothing)
devcmd plugins check [name]            # are updates available (fetches, changes nothing)
devcmd plugins install [name] [-y]     # clone missing plugins (lists URLs, asks; -y without a terminal)
devcmd plugins update [name] | sync [-y] | clean [-y] | restore [name]   # lockfile: ~/.config/devcmd/plugins-lock.json
```

### Data, overview, sessions
```sh
devcmd image push <img…> --to d | image pull <img…> --from d   # docker save | load between engines
devcmd db dump [d:]container [-o file] [--db name]              # Postgres/MySQL/MongoDB in containers
devcmd db restore [d:]container file [--db name] [-y]
devcmd db copy [d:]from [d:]to [--db name] [-y]
devcmd expose <port> [--minutes 30] [--path /x]                 # LAN forward + QR code, ends by itself
devcmd dashboard [--watch|--web]                                # all devices: load + last hour, warnings, battery, jobs, containers, dev servers, vaults
devcmd schedule add <name> --every 30m|6h|1d|1w [--at 03:00] [--dir d] -- <devcmd args>
devcmd schedule list | run <name> | log <name> | remove <name>
devcmd session --to d [--session s] [--no-attach] [--kill]      # tmux session (windows, folders, scrollback) to another device
devcmd revoke <device>                                          # lock a lost device out here and on all other devices
devcmd rotate [--force]                                         # new certificate + tokens with all paired devices
```

### Remote Docker, compose and port forwarding
```sh
devcmd allow [builds|docker|ports|logs|shell|files|clipboard|browse|env|dotfiles] [--for <device>] [--project <name>] [--for-time 1h]   # on the device that shares; no argument: show; --for-time: ends by itself
devcmd deny builds|docker|ports|logs|shell|files|clipboard|browse|env|dotfiles [--for <device>]
devcmd audit [--since 1d] [--device <name>] [--what shell] [--json]   # which paired device used what here, and when
devcmd docker connect [<device>]     # creates docker context "<device>" -> local socket -> devcmd -> its engine
docker --context <device> ps         # then use docker as usual (or: docker context use <device>)
devcmd docker status | disconnect <device> | proxy <device>
devcmd docker stats [--on <device>|all] [-w]  # CPU/memory/net/IO of running containers there (no context needed)
devcmd docker df [--on <device>|all]          # disk usage per engine
devcmd docker prune [containers|images|volumes|networks|cache|all…] [--unused] [--filter label=x] [--on <device>] [-y]   # asks first; never volumes unless named
devcmd docker volume backup <vol> [-o f.tar.gz] [--on <device>] | restore <vol> <f.tar.gz> [--replace] [--on <device>] [-y]   # alpine helper container, archive on this device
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

Config sections: `[device] name`, `[server] port (9420) / serve`, `[service] auto`, `[build]`/`[docker]`/`[ports]`/`[logs]`/`[shell]`/`[files]`/`[clipboard]`/`[browse]`/`[env]`/`[dotfiles]` with `accept` and `devices` (peer ids; empty = all), `[docker] connect`, `[files] dir`, `[clipboard] sync`, `[browse] hidden/guarded`, `[clean] auto/paths/older_than_days/warn_free_gb/caches`, `[cache] host/max_gb/use/token`, `[env] project`, `[dotfiles] remote`, `[sync] ...`, `[[peer]]`, `[[vault]]` and `[[mirror]]` entries.

## Troubleshooting

- **A device is shown as "offline" or cannot be found.** In the same LAN, the firewall must allow TCP 9420 and UDP 5353 (mDNS); if discovery fails, pair with `--host <ip>:9420`. In other networks, add a route: `devcmd address <device> <tailscale-name-or-ip>`. Asleep: `devcmd wake <device>`.
- **"not paired" or "refuses access".** Pair again with `devcmd pair`.
- **"runs an older devcmd" or 404 on builds.** Update the other device, then run `devcmd service install` there.
- **"<tool> is not installed on X".** Install the toolchain on the build device. `devcmd builder status` there shows which toolchains it found.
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
  - `transfer.rs`: `send`, `clip` (text and PNG images), clipboard sync (`/api/send`, `/api/clip`)
  - `browse.rs`: `ls`, `fetch`, the TUI's file browser (`/api/files/list`, `/api/files/get`)
  - `sysinfo.rs`: stats, interfaces, MAC, Wake-on-LAN
  - `mirror.rs`: repository mirrors (also `mirror push` to all devices, `mirror restore`); `backup.rs`: the source side (branches, stashes, WIP snapshots into `refs/devcmd/`)
  - `dotfiles.rs`: dotfiles sync (an internal vault mapped to `$HOME`, variants, deny list)
  - `envsync.rs`: `.env` sync; `stash.rs`: stash to/from devices; `presets.rs`: vault presets
  - `mcp.rs`: the MCP server
  - `clean.rs`: `devcmd clean`
  - `ports.rs`: `devcmd ports`, `/api/ports`
  - `logs.rs`: `devcmd logs`, `/api/logs` (streamed, NUL keepalive every 5s)
  - `debug.rs`: `devcmd debug` (debugger scripts per language, VS Code configs)
  - `devserver.rs`: `devcmd dev` (live sync via `/api/build/patch`, dev server ports forwarded)
  - `devsession.rs`: dev servers kept by the service (`<data>/devcmd/dev/`, resumed on start with the same local ports; `devcmd dev ls|stop|logs|attach`)
  - `procguard.rs`: process groups of jobs/dev servers recorded and reaped after a service restart; memory guard (group RSS, limits, NODE_OPTIONS)
  - `space.rs`: `devcmd space` (disk usage by consumer, safe/check-first classification, `/api/space`)
  - `update.rs`: self-update and `/api/update`
  - `discovery.rs`: mDNS
  - `sync/`: vault sync and the service
  - `tui/`: the TUI (`tools.rs`: tool registry – a new view is a `Tab` variant, a module, one `TOOLS` entry and its actions in `keydefs.rs`; `keymap.rs`: keymap engine – vim-notation sequences, leader, modes, which-key, `[tui.keys]` translation; `input.rs`: keys → actions; `lua.rs`: `~/.config/devcmd/init.lua` (mlua, Lua 5.4) – keymaps, options, user commands, autocmds, custom tools; `plugins.rs`: `devcmd.plugins` – loading, lazy stubs, ownership, the Plugin Explorer (git operations and lockfile: `src/plugins.rs`); `commands.rs` + `form.rs`: every CLI subcommand as a form from clap's command tree; `dotfiles.rs`, `t3.rs`, `t3chat.rs` (T3 Code chat on `t3client.rs`: T3's WebSocket RPC in a background thread), `backups.rs`, `panels.rs` (build cache, updates): their tools; `launcher.rs`: `/`; `picker.rs`/`theme.rs`: colour schemes and `[tui]` styling; `docker.rs`: the Docker tool – sections, detail views, actions; `devtabs.rs`: container listing and Ports; `gitview.rs`: the Git tool – one tool `git` whose panels Files/Branches/Commits/Stash/Worktrees are `Tab::Status/Branches/Log/Stash/Worktrees` and keep the modes `status`/`branches`/`log`/`stash`/`worktrees` with mode `git` for panel switching; `start.rs`: start screen, recent repositories in `<state>/devcmd/recent-repos`)
- **Commit messages:** plain, with no AI attribution trailers.
