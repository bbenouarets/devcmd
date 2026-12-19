# Development

## Build and check

```sh
cargo build
cargo test                      # unit and flow tests (commit, branch, worktree, stash, mouse, protocols)
cargo clippy --all-targets      # must stay clean
```

Text snapshot of the TUI for a repository, optionally with a key sequence:

```sh
DEVCMD_SNAPSHOT=/path/to/repo DEVCMD_KEYS="2,3,?" cargo test render_tabs -- --ignored --nocapture
```

Text frames of every tool at 80×24, 120×40 and 200×50 (`DEVCMD_TOOLS=git,run` for some), and the draw time per frame of each tool:

```sh
DEVCMD_FRAMES=/tmp/frames DEVCMD_SNAPSHOT=/path/to/repo cargo test --release frames -- --ignored
DEVCMD_BENCH=/path/to/repo cargo test --release draw_bench -- --ignored --nocapture
```

Time to the first frame of the real binary (in a terminal): `DEVCMD_TUI_EXIT=first-frame devcmd tui <repo>` draws once, exits and prints `first frame after … ms` to stderr.

## Layout

| Module | Responsibility |
| --- | --- |
| `src/main.rs` | CLI (clap), commands |
| `src/server.rs` | HTTP server (tiny_http), `git http-backend` via CGI, `/api/*`, `/~peer/` proxy |
| `src/tls.rs` | Certificate, TLS front (tokio-rustls) in front of the server, clients with pinned certificates |
| `src/peers.rs` | SPAKE2 pairing, paired devices, `devcmd://` remotes, `peers.gitconfig` |
| `src/discovery.rs` | mDNS (`_devcmd._tcp`) |
| `src/build.rs` | Remote builds: file sync, jobs, output stream, artifacts |
| `src/tunnel.rs` | Tunnels for remote Docker, port forwarding and the remote shell (PTY) |
| `src/handoff.rs` | `handoff` / `pickup`: snapshot commits, `handoff/<repo>.git`, restore, cleanup (`/api/handoff/done`) |
| `src/transfer.rs` | `send` (`/api/send`, archive stream into Downloads), `clip` and clipboard sync (`/api/clip`) |
| `src/sysinfo.rs` | Load, memory, disk, interfaces, MAC address, Wake-on-LAN packets |
| `src/mirror.rs` | Repository mirrors and their background refresh; `mirror push` (`/api/mirror/request`) |
| `src/envsync.rs` | `.env` sync: project identity by portable remote URLs, file selection, newest-wins sync with conflict copies (`/api/env/files`, `/api/env/put`) |
| `src/stash.rs` | `stash --to/--from`: stash commits like `git stash -u`, sent as git bundles (`/api/stash/have`, `/put`, `/get`) |
| `src/presets.rs` | `vault add --preset`: paths per OS, whitelist `.gitignore`, shell snippet |
| `src/clean.rs` | `devcmd clean`: finding build output, tool caches, remote workspaces; `--auto` in the service |
| `src/ports.rs` | `devcmd ports` and `/api/ports`: listening sockets, processes, containers |
| `src/logs.rs` | `devcmd logs` and `/api/logs`: service, container and user service logs, streamed with a keepalive |
| `src/debug.rs` | `devcmd debug`: debugger start scripts per language, port forwarding, VS Code attach configurations |
| `src/testsplit.rs` | `test --split`: test units per language, distribution over devices |
| `src/bench.rs` | `devcmd bench`: benchmark commands, output parsers, comparison table, `--time` |
| `src/release.rs` | `devcmd release`: one device per platform, collect into `dist/` |
| `src/profile.rs` | `devcmd profile`: profiler scripts per language, perf → flamegraph SVG |
| `src/devcontainer.rs` | `devcmd devcontainer`: `devcontainer.json` on another device's Docker engine |
| `src/dockerx.rs` | Docker engines of other devices for one command; `image push/pull`, `db dump/restore/copy` |
| `src/dockerm.rs` | Docker management on this and the connected engines: listings and parsers for the TUI's Docker tool (images, volumes, networks, stats, df, inspect facts with masked secrets), `docker stats/df/prune/volume` |
| `src/expose.rs` | `devcmd expose`: time-limited LAN forward with a QR code |
| `src/dashboard.rs` | `devcmd dashboard` and `/api/overview`, terminal and web view |
| `src/schedule.rs` | `devcmd schedule` and the scheduler in the service |
| `src/session.rs` | `devcmd session`: tmux/zellij session handover via the remote shell |
| `src/security.rs` | `devcmd revoke` / `rotate`, `/api/revoke`, `/api/rotate`, retrying revocations |
| `src/appjson.rs` | `devcmd app <query>`: JSON for the macOS app (`apps/macos`) |
| `src/mcp.rs` | MCP server on stdio (JSON-RPC; tools run the devcmd binary) |
| `src/update.rs` | Self-update from GitHub releases, remote update of paired devices |
| `src/sync/` | Vault sync: `mod.rs` engine & service, `merge.rs` conflict resolution, `conflicts.rs` conflict CLI, `service.rs` background service |
| `src/git.rs` | git CLI wrapper |
| `src/config.rs` | `config.toml` |
| `src/notify.rs` | Desktop notifications |
| `src/tui/` | TUI: `app.rs` state & input, `ui.rs` rendering (tabline, statusline, key hints, pane frames, built-in views), `layout.rs` the shared adaptive layout and window keys, `tools.rs` tool registry, `launcher.rs` (`/`), `palette.rs` (`:`), `picker.rs` (Themes tool), `theme.rs` colour schemes and style helpers, `keymap.rs` keymap engine + `keydefs.rs` default actions + `input.rs` keys → actions, `lua.rs` init.lua, `keys.rs` key helpers, `editor.rs`, `highlight.rs`, `docker.rs` (Docker tool: sections, one keymap mode each, detail views, actions), `devtabs.rs` (container listing, Ports, Run), `gitview.rs` (the Git tool: panels, layout, the extra git actions), `start.rs` (start screen, recent repositories) |

## Adding a TUI tool

Every view of the TUI is a tool in `src/tui/tools.rs` (`TOOLS`): id (for `[tui] toolbar`, `tool.open:<id>` and the tool's keymap mode), title, Nerd Font and Unicode icon, a one-line description for the launcher, whether it needs a repository, and notes for the launcher preview. The toolbar, the launcher (`/`), the command palette and the keymaps all read the registry, so a new tool needs:

1. a variant in `Tab` (`src/tui/app.rs`) – the view's identity;
2. a module, e.g. `src/tui/dotfiles.rs`, with its state (a field on `App`), and
   - `draw(f, app, area)` – use `ui::pane_block`, `ui::render_list` (with `ListId::Tool(Tab::…)`), `ui::draw_detail`, and the `theme` helpers (`pane_frame`, `icon`, `selected`, colour constants) instead of literal borders or glyphs, so schemes and styling options apply;
   - `key(app, key)` – the tool's keys (`j`/`k`/`g`/`G` move the tool's `pane`; they are global actions);
   - `hints(app)` – footer hints; the palette offers them as actions automatically;
   - `open(app)` – load data when the tool becomes active; `detail(app, force)` – reload the right pane;
3. one `Tool { … kind: Kind::View(Tab::…, View { draw, key, hints, open, detail, pane: Some(|a| &mut a.….pane), refresh: None, capture: None }) }` entry in `TOOLS` (`capture`: keys before the global ones, for typing modes or an editor – also add the typing state to `App::key_chain` in `src/tui/input.rs` as an overlay mode);
4. its keys as named actions: one row per action in `src/tui/keydefs.rs` (`d(mode, lhs, "<tool>.<action>", desc)`; `k(…, key)` when the default key differs from the key the handler matches, e.g. because space is the leader), and its leader sequence (`<leader>…` → `tool.open:<id>`) in `GLOBAL_DEFS` in `src/tui/keymap.rs`.

### Layout and look

Draw functions get the tool's body and declare a structure; `src/tui/layout.rs` decides the rest from the terminal size, the focus, `[tui.layout]` and the sizes the user set with the window keys (a per-frame context set by `layout::begin`, like the theme's look):

- **list and detail:** `let (list, detail) = ui::split(area, 45)` – 45 is the list's default share. Side by side, stacked, one pane at a time (the other `Rect` is empty – skip drawing into empty rects) or maximised;
- **panel column and main pane** (Git): `layout::columns(area, 30)` – `None` on narrow terminals, where the tool shows one panel at a time;
- **one full view:** use `area` as it is.

For the look use the helpers instead of literal glyphs and colours, so schemes, `icons`, `border` and `statusline` apply: `ui::pane_block(ui::title_line(name, Some(count), focused).fit(area.width), focused)` (title left, counts right), `ui::render_list` (cursorline, scrollbar, empty state), `ui::draw_detail`, `theme::State::{Running, Ok, Stopped, Off, Warn, Err, Busy, Info, Marked}` (`.span()` as a row's first column, `.label(text)`), `theme::badge`, `theme::fit` / `fit_right` (columns with `…`), `theme::section`, `theme::icon(nerd, unicode, ascii)`. Empty texts follow one convention: the first line is the message, further lines or text after ` – ` a hint (keys like `b build · t test` are drawn as keys); a trailing `…` adds a spinner, `✗ ` marks an error, `✓ ` a good state. Long lists render only their visible rows with `ui::list_window` / `ui::render_window`. Work that can take time (git, docker, network) runs in `App::spawn` / `spawn_quiet`, never in a draw or key handler.

### Keymaps

`src/tui/keymap.rs` is the engine: key notation, the mapping store (built-in defaults, `[tui.keys]`, init.lua), lookup over a chain of modes (tool mode, then `normal`; user mappings first), sequences with `timeoutlen` and the which-key continuations. Actions are names; a tool action runs by pressing its internal `key` in the tool's handler (`App::tool_raw`), global ones in `App::global_key` or by name in `App::try_action` (`src/tui/input.rs`). Footer hints keep their internal key and show whatever the action is mapped to (`App::hint_key`). `App::on_key` is the built-in dispatch without the keymap (mouse hints, the palette, tests); the terminal's keys go through `App::on_user_key`. Tests can drive time: `App::feed_key(key, now)` and `App::keys_tick(now)`.

### Lua

`src/tui/lua.rs` embeds Lua 5.4 (`mlua`, vendored – built from C sources with `cc`, so `--target x86_64-apple-darwin` on an arm Mac needs only Xcode's clang). Lua never borrows the `App`: API functions record keymap changes and requests in `Shared`, and the app applies them after each call (`lua_apply`, `lua_drain`); `devcmd.api.current()` reads a snapshot taken before the call. Errors go through `fmt_err` into notices with `file:line`; an instruction-count hook stops calls after 5 s. Custom tools are leaked `Tool`s in a thread-local registry (`tools::register_custom`) shown through one generic view (`Tab::Lua(i)`). The tests in `lua.rs` load an init.lua from a temporary directory with `App::load_init`.

Plugins: `src/plugins.rs` has the spec type, the lockfile and the git operations (`run(op, …)`, parallel, progress in an `Arc<Mutex<…>>`, no plugin code) used by the CLI and the explorer; `src/tui/plugins.rs` has `devcmd.plugins`, loading (`load`: `package.path`, `plugin/*.lua`, `config`/`setup`), the lazy stubs and `require` searcher (Lua prelude), ownership (`MapOp`, `UserCmd`, `Autocmd`, `LuaTool` carry `plugin`, set from `PluginRt::owner` while a plugin's code runs) and the Plugin Explorer. Tests use bare repositories in a temporary directory as remotes (`plugins::tests::fake_remote`, `file://` URLs) and set `app.plugins.root` before `load_init` – the default root in tests points to a directory that does not exist.

Modules declared inside `app.rs` (`#[path = "…"] mod …`) may use its helpers: `ask_yes`, `ask_text`, `ask_pick` (dialogs with a closure), `devcmd_bg` (a devcmd command in the background), `run_devcmd` (a Run entry with live output, or the terminal) and `open_form(Form::new(&["t3", "move"]).map(|f| f.set("to", dev)))` – the command form built from clap's command tree.

Pickers that open over the current view (like *Themes*) use `Kind::Overlay(open_fn)` and need no `Tab`. `tools::tests::registry_is_consistent` checks ids and icon widths, `keydefs::tests` and `keymap::tests` the default mappings (every tool has a leader sequence, no tool-local mapping on the leader); add a render test with `ratatui::backend::TestBackend` next to the others in `src/tui/mod.rs`.

## Network

One public port (9420) per device:

```
Device B ──TLS──▶ :9420  TLS front (tokio-rustls) ──▶ 127.0.0.1:<internal>  tiny_http
                          │ plain HTTP only from loopback/own IP, otherwise 426
```

- **Pairing:** `POST /api/pair/start` (SPAKE2 message) → `POST /api/pair/finish` (HMAC confirmation over both fingerprints, tokens).
- **Git:** smart HTTP under `/<repo>.git/…`; locally under `/~peer/<slug>/…`, forwarded to the device.
- **Builds:** `/api/build/{sync,upload,run,artifacts}`. Sync via an FNV manifest, output as a frame stream (`u8 kind, u32 length, data`) with heartbeat.
- **Handoff:** `POST /api/handoff` (snapshot metadata); the snapshot itself is fetched with git from `handoff/<repo>.git` on the sender.
- **Stash:** `POST /api/stash/have` (which of these commits exist there), `/api/stash/put` (base64 git bundle → `git stash store`), `/api/stash/get` (newest `devcmd:` entry as a bundle without the commits the requester has). Paired devices only; the repository is found by `envsync::find_project`.
- **`.env` sync:** `POST /api/env/files` (list with contents), `/api/env/put` (files with the base hash the sender last synced; a different current version becomes a conflict copy). Needs the `env` share.
- **Updates:** `POST /api/update` – the device updates itself to the latest release and exits; the service manager restarts it.
- **Shell:** tunnel kind `shell`; the upload stream carries frames (`0, u32 length, input` and `1, u16 cols, u16 rows`).
- **Tunnels:** two connections – `POST /api/tunnel/open?kind=docker|tcp&port=N` (down) and `POST /api/tunnel/up?id=…` (up, `Connection: Upgrade`), with half-close.

## Testing in isolation

Never use the real configuration, real vaults or `~/.docker`. Each simulated device gets its own directories and its own port:

```sh
export DEVCMD_NO_SERVICE=1 DEVCMD_NO_NOTIFY=1 DOCKER_CONFIG=/tmp/t/docker
dev() { local d=$1; shift; XDG_CONFIG_HOME=/tmp/t/$d/cfg XDG_DATA_HOME=/tmp/t/$d/data \
        DEVCMD_DEVICE=$d DEVCMD_RUNTIME_DIR=/run/user/$UID/dt-$d devcmd "$@"; }

mkdir -p /tmp/t/{a,b}/cfg/devcmd
printf '[server]\nport = 19700\n' > /tmp/t/a/cfg/devcmd/config.toml
printf '[server]\nport = 19701\n' > /tmp/t/b/cfg/devcmd/config.toml
dev a service run &  dev b service run &
dev a pair &                       # read the code from the output
dev b pair <code> --host 127.0.0.1:19700
```

Keep `DEVCMD_RUNTIME_DIR` short – Unix socket paths are limited to about 100 bytes.

## Releases

1. Bump `version` in `Cargo.toml` (and `Cargo.lock` with `cargo build`), commit.
2. Tag and push: `git tag v0.2.0 && git push origin v0.2.0`.
3. The `Release` workflow builds macOS (arm64, x86_64) and Linux (x86_64, arm64), publishes the archives with `SHA256SUMS`, and commits the updated Homebrew formula (`Formula/devcmd.rb`) to `main`.

## Contributing

Pull requests are welcome. Please run `cargo test` and `cargo clippy --all-targets` first.
