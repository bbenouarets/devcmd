# TUI

A git interface in the terminal – built for the keyboard, fully usable with the mouse.

```sh
devcmd                     # start inside a repository
devcmd tui ~/code/project
```

## Tools, toolbar and launcher

Every view is a *tool*. Tools open with **leader sequences** – space, then a mnemonic: `␣g` Git, `␣d` Devices, `␣r` Run … ([all of them](lua.md#leader-sequences-and-which-key)). After the leader a **which-key** popup lists what can follow (`g → +git`); `esc` cancels. The toolbar under the title bar shows only the pinned tools – by default Git, Devices, Run, Ports and Docker – each with its sequence (without the leader, e.g. `g`) and icon. `/` opens the **tool launcher** with all of them:

- type to filter (fuzzy on the name, words of the description also match), `↑`/`↓` (or `ctrl+n`/`ctrl+p`, `tab`) choose, `⏎` opens, `esc` closes;
- recently used tools come first; the preview on the right shows the description, the key sequence, whether the tool is pinned and its keys;
- click a result to open it; `/ more` at the right end of the toolbar opens the launcher too.

A tool that is not pinned opens in a **temporary slot** at the end of the toolbar (after `│`, in italics) – like a preview tab: the next unpinned tool you open replaces it. Pin tools with `[tui] toolbar` or the palette's *Toolbar: pin …* / *unpin …* (saved to the config). Leader sequences work whether a tool is pinned or not; `[`/`]` move through the toolbar. Every key is a mapping you can change – see [Keymaps](#keymaps).

```toml
[tui]
toolbar = ["git", "devices", "run", "ports", "docker"]
startscreen = true   # the start screen when the TUI opens
```

Tool ids: `git` (its panels `status`, `branches`, `log`, `stash`, `worktrees` are accepted too and open that panel), `start`, `devices`, `sync`, `docker`, `ports`, `run`, `clean`, `monitor`, `security`, `repos`, `themes`, `dotfiles`, `t3`, `t3chat`, `backups`, `cache`, `updates`, `commands`, and the shortcuts `db`, `image`, `expose`, `devcontainer`, `bench`, `release`, `profile`, `schedule` (they open *Commands* on that command).

| Tool | Contents | Main keys |
| --- | --- | --- |
| `␣g` Git | everything git in one view, see [Git](#git) | `tab`/`shift+tab`, `1`–`5` panels · `0` main pane |
| `␣d` Devices | this device, paired and nearby devices, their repositories | `p` show pairing code · `e` enter code · `S` share repo · `c` clone · `H` hand off · `O` pick up · `s` send files · `v`/`V` clipboard from/to the device (text or image) · `b` browse its files (⏎ open or fetch, ⌫ up, `d` fetch into Downloads; needs `allow browse` there) · `C` shared clipboard on/off · `x` shell there · `w` wake · `m`/`M` mirror its repositories / update mirrors · `a` what the device may use here (shares) · `u` unpair · `r` rescan; CPU, memory and disk of the selected device and its CPU over the last hour in the title |
| `␣v` Sync | vaults (last sync, errors) and open conflicts with word diff | `c` keep current · `o` take other · `b` keep both · `e`/`⏎` merge in the editor · `s` sync now · `v` jobs view: scheduled jobs and repository mirrors (`⏎`/`r` run now · `p` pause/resume a job · `D` remove · `u` update all mirrors; the detail shows the last output or the mirrored repositories) |
| `␣k` Docker | this device's engine and every connected one ([`devcmd docker connect`](remote-docker.md)), in six sections (`1`–`6`, `<`/`>`): **Containers** (compose projects grouped, live CPU/memory), **Images**, **Volumes** (sizes, users), **Networks** (subnet, connected containers), **Compose** projects with their services, **System** (disk usage, `docker info`); `v`/`V` switch the detail view, `ctrl+f` filters it. See [Docker tool](#docker-tool) | Containers: `s` start/stop · `r` restart · `p` pause · `x` kill (signal) · `e` shell (bash/sh/zsh/ash, root, one command) · `a` attach · `L` follow logs (Run entry) · `F`/`T`/`S` follow · timestamps · since · `o` open a published port (forwarded from remote engines) · `c` copy files in/out · `n` rename · `u` restart policy · `C` commit · `D` remove · `X` prune · `y` copy id. Images: `p` pull · `r` run · `t` tag · `P` push · `s` send to a device · `D` remove · `X` prune. Volumes: `f` files · `b`/`B` backup/restore · `a` create · `D` · `X`. Networks: `a` create · `c`/`d` connect/disconnect · `D` · `X`. Compose: `u` up · `s` stop/start · `r` restart · `D` down · `L` logs · `p` pull · `b` build · `n` scale · `e` edit the compose file. System: `X` prune |
| `␣p` Ports | development servers here and on paired devices that share their ports | `⏎`/`o` open in the browser (remote ports are forwarded first) · `f` forward / stop · `y` copy URL · `a` all ports · `r` refresh |
| `␣r` Run | builds, tests, debug sessions, logs and `devcmd up` started here, with live output; the title shows the last result of the tests on push | `b` build · `t` test · `d` debug (writes `.vscode/launch.json`) – each on a device you pick, build/test also on `all` · `L` logs of the devcmd service, a container or a user service, here or on a device · `u` `devcmd up` for the project's `.devcmd.toml` · `v` [`devcmd dev`](remote-builds.md) on a device (forwarded URLs and synced changes above the output, `o` opens the URL); with the background service it is [kept there](remote-builds.md#kept-by-the-background-service): dev servers it runs (also resumed ones) appear here at start, `x` stops one, quitting the TUI only detaches · `a` project actions: pre-push hooks (status, install, remove), `.env` sync (status, keep in sync, send/fetch once), stash to/from a device, build cache status – each runs as an entry with its output · `x` stop (again: kill) · `r` run again · `D` remove |
| `␣c` Clean | build output below your project folders (`[clean] paths`, else `~/Projects`, `~/code`, …) and tool caches, with disk space | `x` mark · `a` mark all · `D` delete · `o` only older than 30/90/180 days · `c` tool caches · `A` automatic cleanup on/off · `p` add a folder · `s` Storage view: what fills the disk ([`devcmd space`](clean.md)) – items safe to delete, items to check first, largest folders, disk bar; `x` mark · `a` mark all safe · `D` free · `d` another device (read-only) · `r` measure again |
| `␣j` Tasks | a [task manager for builds and tests](tasks.md): builds, tests, linters and dev servers on every device – whoever started them – with the load of their process tree, status, processes and output | `x` stop · `a` all that ended · `%` CPU per core ↔ share of the device · `R` refresh (also every 2 s while open) |
| `␣m` Monitor | CPU, memory and disk of this and every paired device, their CPU over the last hour as a sparkline, warnings (low disk, sustained full load, throttling, service not running) and the processes using the most CPU (`devcmd top`); the first row, *All devices*, lists the warnings and top processes of all devices together | `⏎` details · `r` refresh (also every 10 s while open) · `%` process CPU per core ↔ share of the whole device |
| `␣s` Security | what each paired device may use here (shares with all devices first, then per device), time-limited shares with the time left; the audit log of the selected device on the right | `x` revoke the share (`devcmd deny`) · `+` extend a time-limited share by an hour · `ctrl+f` filter the log by text (`⏎` keeps, `esc` clears; `/` types a slash there) · `w` only one kind (shell, docker, builds …) · `a` log of the selected / all devices · `r` reload |
| `␣T` Themes | colour schemes and styling with live preview, see [Themes and styling](#themes-and-styling) | `j`/`k` choose · `tab` schemes ⇄ style · `←`/`→` change an option · `⏎` save · `esc` revert |
| `␣R` Repos | every git repository below your project folders (`[clean] paths`, else `~/Projects`, `~/code`, …, up to three folders deep) with branch, local changes, ahead/behind and last commit; the right side shows changed files and recent commits | `⏎` switch the TUI to the repository · `x` mark · `a` mark all · `f` fetch · `p` pull `--ff-only` – both for the marked repositories, else all (pull skips repositories with local changes or without upstream) · `y` copy path · `r` rescan |

More tools (`/`, the palette, or their sequence):

| Tool | Contents | Main keys |
| --- | --- | --- |
| `␣.` Dotfiles | the [synced dotfiles](dotfiles.md): who keeps them, last sync, sharing; every file with its machine-specific versions (`[os.linux]` = the one used here, `+2` = more in the store) and its state; conflicts; paths inside synced folders that are refused, with the reason | `e`/`⏎` edit the file in home in the built-in editor (`ctrl+s` saves, `esc` closes; the dotfiles service sends it with its next round) · `E` edit a version in the store · `v` new version for this OS or this device from the file here · `a` sync a path (checked like `dotfiles add`) · `D` stop syncing · `s` sync now · on a conflict: word diff, `c` keep synced · `o` take other · `b` keep both |
| `␣t` T3 Code | T3 Code threads here or on a device (`d`), by project, `◐` = an agent is working | `⏎` opens the thread in *T3 chat* · `m` move the thread to a device · `M` its whole project · on a device: `p`/`P` pull · both open a form with `--keep`, `--full`, `--env`, `--no-restart`, `--dry-run` and ask before running · `c` doctor: every check (✓ ! ✗) of this and the paired devices, `⏎` runs a fix that is a devcmd command here · `L` link with a device (access level) · `r` restart T3 Code when idle · `x` proxy: status, on, off, trust a device, CA |
| `␣a` T3 chat | T3 Code from the TUI ([details](t3.md#chatting-with-t3-code)): threads by project (`◐` works, `?` waits for you, `●` unread, `✓` settled), the conversation live with collapsible tool calls, diffs and plans, a message box; also `devcmd t3 chat [thread]` | `⏎` open the thread / expand an entry · `i` write (`ctrl+s` sends, `⏎` new line; `[tui] t3_send = "enter"` swaps them) · `n` new thread (project, model, title) · `a` answer an approval or question · `x` stop · `s` settle · `A` archive / restore · `r` rename · `M` model · `p` runtime mode · `y` copy the last answer · `w` worktree in the Git tools · `m` move / pull · `v` archived threads · `d` another device · `esc` back to the threads |
| `␣b` Backups | repository mirrors of paired devices (`devcmd mirror`): last update, newest WIP snapshot, errors | `u` update all · `⏎` update this mirror · `r` restore a working repository (target folder, then with or without the WIP snapshot) · `a` mirror a device · `p` let devices back up this one · `D` stop mirroring · `X` stop and delete the copy |
| `␣C` Build cache | `devcmd cache status` (sccache, Go, Gradle, Bazel) next to the actions | `h` host it here · `H` stop hosting · `u` use a device's cache (or off) · `c` clear · `e` shell lines · `s` status |
| `␣u` Updates | `devcmd update --check`: the version of this and every paired device | `c` check · `u` update this device · `U` update all devices (Run entry with the result table) |
| `␣x` Commands | every devcmd command from the CLI's own command tree, with its help | `f` filter · `⏎` opens its form: flags are switches (`␣`), choices cycle (`←`/`→`), device fields pick a paired device (`⏎`), the command line is shown below; `ctrl+s` asks, then runs it as a Run entry with live output (interactive ones like `shell` in the terminal, `ctrl+t` switches) |

Every CLI feature is reachable: views of their own (above and in the table before), the project actions of the Run tab (`a`: hooks, `.env` sync, stash, cache) – and *Commands* for the rest (`db`, `image`, `expose`, `devcontainer`, `bench`, `release`, `profile`, `schedule add`, `vault add`, `allow`/`deny`, `address`, `rotate` …). Long operations run in the background or as Run entries; destructive ones ask first.

The shortcuts `db`, `image`, `expose`, `devcontainer`, `bench`, `release`, `profile` and `schedule` are under `␣e` (+extra). When the terminal is too narrow for all names, the toolbar shows only the sequences and icons of the inactive tools.

The Ports tab refreshes every 5 seconds, the Docker tool while it is shown (see below); forwardings started there end when the TUI closes or the port disappears. Runs of the Run tab (builds, debug sessions, logs) are stopped when the TUI closes.

Open sync conflicts are shown in the top right of every tab (`▲ 2 sync conflicts`, clickable). New conflicts also appear as a notice.

## Screen and layout

From top to bottom: the **tabline** (logo, pinned tools, the temporary slot, `/ more`), the **sidebar** at the left with the tool next to it, the **statusline** and the **key hints**.

- **Sidebar** (like a file tree in Neovim): every tool by group – Workspace, Devices, T3 Code, System, Customize and More (pickers and tools of init.lua, folded) – with badges (changed files, running processes, sync conflicts) or the leader key, and Git's five panels below Git while it is open. Three shapes: **expanded** (the tree; the tabline then shows where you are, `Workspace › ± Git › Files`), **icons** (a narrow rail) and **hidden**. `auto` picks by width: the tree from 150 columns, icons from 100, nothing below. A click on a tool opens it, on a group folds it, `« collapse` at the bottom folds the tree to icons; drag its right edge to make the tree wider or narrower (below 12 columns it becomes icons). With the sidebar hidden, `☰` at the top left opens it.

- **Statusline** (like lualine, drawn in the `statusline` style): the mode (`NORMAL`, `INSERT`, `COMMAND`, `PENDING` …) and the tool with its panel (`GIT FILES`, `› DETAIL` when the right pane has the focus, `⤢` when it is maximised); then the repository and branch with ahead/behind or `✓`, the number of changed files and running jobs; on the right sync conflicts (click → Sync), the port while devcmd serves, unread notifications (click → `N`), the device name and the time.
- **Key hints:** the tool's most important keys; `? help` and `^c quit` at the right.
- **Panes:** the name on the left of the frame (`▸` and the accent colour when focused), counts or state on the right (`0/3 running`, `+12 −4`), a scrollbar on the right border of long lists, the selected row as a cursorline. Empty lists say what to do (`No runs yet` · `b build · t test …`), loading lists show a spinner, errors start with `✗`.
- **States** look the same in every tool: `●` running/online, `✓` done/in sync, `■` stopped, `○` off/never, `▲` needs attention, `✗` failed, `◐` busy, `◉` marked – Nerd Font or ASCII glyphs with `icons`.

### Adaptive layout

Tools with a list and a detail (or Git's panel column and diff) share one layout that follows the terminal:

| Width | Layout |
| --- | --- |
| from 100 columns | side by side; the focused pane grows a little (`focus_grow`) |
| below 100 columns | stacked; when the panes would get lower than 24 rows, one pane at a time with a strip (`list` · `detail`) – `tab` switches |
| from 170 columns of body | a **Keys** column at the right lists the tool's keys and the window keys |

### Window keys

| Key | Action |
| --- | --- |
| `<C-w>h` / `<C-w>l` | focus the list / the detail (`<C-w>w`, `<C-w><C-w>`: the other one) |
| `<C-w>j` / `<C-w>k` | the pane below / above when stacked; in Git the next / previous panel |
| `<C-w>>` / `<C-w>+`, `<C-w><` / `<C-w>-` | the focused pane 5 % larger / smaller |
| `<C-w>=` | the tool's default sizes |
| `<C-w>o` | maximise the focused pane (again: back) |
| `<C-w>z` | zen: hide tabline, sidebar, statusline and hints (again: back) |
| `<C-b>` | sidebar: tree ↔ icons |
| `<C-w>b` | sidebar: tree → icons → hidden |
| `<C-w>e` | the keyboard into the sidebar (shown as a tree while it has the focus; mode `TOOLS`): `j`/`k` move, `⏎`/`l` open, `space` folds a group, `h` goes to the group, `esc` back |
| `<C-w>a` | the Keys column on / off (on: from 102 columns; `×` in its title hides it) |
| `<C-w>c` | Git: fold the focused panel to its title (focus moves to the next one; again on it: unfold); the `▾`/`▸` in a panel's title does the same |

Sizes, maximised panes, folded panels and groups and the sidebar shape are kept in `<state dir>/devcmd/layout.json` (`~/.local/state/devcmd/`); `<C-w>=` resets the tool and returns the sidebar to the option. The actions are `win.left`, `win.right`, `win.up`, `win.down`, `win.next`, `win.grow`, `win.shrink`, `win.equal`, `win.only`, `win.zen`, `win.sidebar`, `win.sidebar_cycle`, `win.explorer`, `win.fold`, `win.aside` – map them like any other ([Keymaps](#keymaps)).

```toml
[tui.layout]
focus_grow = 10      # percent points the focused pane grows (0: fixed)
narrow = 100         # below this many columns panes stack
stack = "auto"       # auto · split (always stacked) · tabs (always one pane)
tabs_below = 24      # auto: one pane at a time below this many rows
aside = true         # the Keys column on very wide terminals
aside_min = 170      # … from this many columns of body
sidebar = "auto"     # auto · expanded · rail (icons) · hidden
sidebar_width = 26   # columns of the tree
sidebar_min = 150    # auto: the tree from this many columns …
rail_min = 100       # … icons from this many, nothing below

[tui.layout.tools.git]
ratio = 40           # share of the list / panel column in percent
[tui.layout.tools.run]
aside = false
```

The same options are `devcmd.o.layout` in [init.lua](lua.md#init.lua); a size set with the window keys wins over `ratio` until `<C-w>=`.

## Git

`␣g` opens Git in the style of lazygit: five panels stacked on the left, the main pane on the right showing the diff of the selected file, the selected commit, the stash entry or the worktree. `tab`/`shift+tab` cycle the panels, `1`–`5` jump to one, `0` focuses the main pane (`J`/`K` scroll it; `h`/`l` switch too), a click on a panel's title or entry focuses it. The focused panel gets the most rows; with Commits focused the left column widens for the graph. Below 100 columns the panels become a strip of titles above a list/main split. Git reopens on the panel you used last; `␣gs` `␣gb` `␣gl` `␣gz` `␣gw` jump straight to Files, Branches, Commits, Stash or Worktrees.

| Panel | Contents | Keys |
| --- | --- | --- |
| `1` Files (`␣gs`) | changed files (staged / changes / untracked / conflicts); title: branch, ahead/behind, counts | `⏎` stage/unstage · `a` all · `c` commit · `A` amend · `d` discard · `e` open in editor · `s` stash · `v` stage hunks or single lines (`d` there discards a hunk) · `b` blame · `H` file history · `m` merge conflicts · `U` `submodule update --init --recursive` · `F` push `--force-with-lease` (asks) |
| `2` Branches (`␣gb`) | local & remote branches | `⏎` switch · `n` new · `w` as worktree · `m` merge · `r` rebase · `D`/`X` delete (on a remote branch: `push --delete`, asks) · `e` rename (local `branch -m`; remote: push under the new name, delete the old) · `u` set upstream · `t` tags · `F` push `--force-with-lease` (asks) |
| `3` Commits (`␣gl`) | commit graph + details | `a` all branches · `b` branch here · `c` checkout · `r` revert · `y` copy hash · `ctrl+f` search (esc clears) · `i` interactive rebase from here · `C` cherry-pick · `v` mark the start of a range, then `C` on the end cherry-picks the range (asks; `esc` clears the mark) · `A` amend the last commit's message · `x` fixup commit for the selected commit from the staged changes · `X` autosquash the fixups (asks) · `B` bisect: start (good = selected commit), good, bad, skip, reset · `t` tags · `z` reflog / undo · `o` pull requests (`gh`) · `F` history of a file |
| `4` Stash (`␣gz`) | stashes + contents | `⏎` apply · `o` pop · `n` new · `D` drop |
| `5` Worktrees (`␣gw`) | all worktrees incl. status | `⏎` open a shell in the worktree · `n` new · `D`/`X` remove · `p` prune |

`f` / `p` / `P` fetch (`--prune`) / pull / push in every panel. The old tool ids and action names (`status.commit`, `tool.open:log` …) keep working.

## Start screen

When the TUI starts it shows a start screen like alpha-nvim or dashboard-nvim: the devcmd logo in the colours of the theme, the repository and branch you are in, quick actions, your recent repositories, a line about your devices (paired / online / serving) and the version with the startup time.

| Key | Action |
| --- | --- |
| `f` | find a repository (Repos) |
| `r` | pick a recent repository |
| `g` / `⏎` on it | Git (selected by default inside a repository) |
| `d` / `t` | Devices / T3 Code |
| `p` | plugins (when the plugin manager is there) |
| `c` | your `init.lua` in the built-in editor (created from the starter if missing; saving reloads it) |
| `1`–`9` | open a recent repository |
| `q` | quit |

`j`/`k` and the mouse choose, `⏎` runs. Recent repositories are the last ten you opened in the TUI (kept in `~/.local/state/devcmd/recent-repos`, on macOS in `~/Library/Application Support/devcmd/`). `␣h` brings the screen back; `[tui] startscreen = false` or `devcmd.o.startscreen = false` turns it off. Header, buttons and footer can be changed from [init.lua](lua.md#start-screen).

### Docker tool

Every section shows the objects of this device's engine and of every engine connected with [`devcmd docker connect`](remote-docker.md) (a device column appears once one is connected); every action works on the engine of the selected row. Each section has its own keymap mode – `docker` (containers), `docker_images`, `docker_volumes`, `docker_networks`, `docker_compose`, `docker_system` – so keys can be remapped per section (`:Keymaps` lists them).

| Section | Detail views (`v`) | Notes |
| --- | --- | --- |
| Containers | logs · stats · info · top · json | Logs follow every 2 s while shown (`F` pauses), stdout and stderr in time order, `T` timestamps, `S` since (`10m`, `2h`, a date). Stats: `docker stats --no-stream` every 2 s only while the section is shown – CPU, memory and network as sparklines, block I/O, processes; CPU and memory also in the list. Info: image, state, health, restart policy, ports, mounts, networks, environment – values of variables named like secrets (`*PASSWORD*`, `*TOKEN*`, `*KEY*` …) are masked, also in json. `e` opens a shell in the terminal (back with `exit`); *one command …* runs it as a Run entry. `o` opens `http://localhost:<port>`; for remote engines the port is forwarded first (like the Ports tool). |
| Images | info · history · json | Dangling images `◌`, used ones `●` with their containers. `r` asks for a name, ports (`8080:80 5432`) and environment (`KEY=value …`) and runs `docker run -d`. `s` copies the image to a paired device ([`devcmd image push`](data-services.md)), or – on a remote engine – to this device. Pull and push run as Run entries. |
| Volumes | info · files · json | Sizes and users from `docker system df -v`. `f` lists the files and `b`/`B` back up and restore through a short-lived `alpine` helper container on the volume's engine ([`devcmd docker volume`](remote-docker.md#managing-engines)); the tar.gz is always on this device. |
| Networks | info · json | `bridge`, `host` and `none` cannot be removed; `a` creates a bridge or an internal bridge. |
| Compose | status · logs · config | Projects from the containers' compose labels; select the project or one service. `s`, `r`, `D`, logs work everywhere; `u`, `p`, `b`, `n`, `config` and `e` need the compose files on this device – for projects on other devices run [`devcmd compose --on`](remote-docker.md#compose-with-project-files) in the project. `e` opens the file in the built-in editor (`ctrl+s` saves, `esc` closes). |
| System | usage · info | `X` picks what to prune (stopped containers, dangling or all unused images, networks, anonymous volumes, build cache, everything except volumes) and asks before it runs. |

Quick actions run in the background and reload the list; long ones (pull, push, build, compose up, file copies, backups, image transfers) become Run entries; everything that removes something asks first.

## Git overlays

These open over the body; `esc` closes them (or goes back one step), `?` shows their keys.

| Tool | Opens with | Keys |
| --- | --- | --- |
| Stage lines | `v` on a file in Files | `j`/`k` changed lines · `n`/`N` next/previous hunk · `␣` stage the hunk · `d` discard the hunk (unstaged side, asks) · `s`/`⏎` stage the line · `v` select a range of lines, then `s` · `tab` switch between unstaged and staged (there the same keys unstage). Untracked files are added with `--intent-to-add` first. |
| Interactive rebase | `i` on a commit in Commits (rebases from that commit up to `HEAD`, oldest first) | `p` pick · `r` reword · `e` edit · `s` squash · `f` fixup · `d` drop · `J`/`K` move the commit · `⏎` start (`git rebase -i --autostash` in the terminal, so reword and edit open your editor). Ranges with merge commits are refused. |
| Merge conflicts | `m` in Files, `v` on a conflicted file, or automatically when a rebase or cherry-pick from here stops | per file: ours, base and theirs side by side for every conflict · `o` take ours · `t` take theirs · `a` mark resolved · `e` edit · `C` continue the merge, rebase, cherry-pick or revert · `X` abort it |
| Reflog | `z` in Commits | `⏎`/`u` undo: move the branch back there (`reset --keep`, uncommitted changes stay) · `U` hard reset · `c` check out |
| Tags | `t` in Commits or Branches | `n` new tag at the selected commit (with a message it is annotated) · `p` push · `P` push all · `d` delete · `D` delete here and on the remote · `c` check out |
| Blame / history | `b` / `H` in Files, `F` in Commits, `b` in a file history | `j`/`k` line · `⏎` show the commit · `J`/`K` page |
| Pull requests | `o` in Commits (needs the [GitHub CLI](https://cli.github.com)) | `⏎` view with comments · `d` diff · `c` check out · `w` open in the browser · `a` open / all states · `r` reload |

Cherry-pick (`C` in Commits) applies the selected commit (or the marked range) on the current branch; on conflicts the conflict view opens.

## Global keys

| Key | Action |
| --- | --- |
| `␣` (leader) | tool sequences with the which-key popup: `␣g`, `␣d` … · `␣h` start screen · `␣␣` launcher · `␣?` all keymaps · `␣gf`/`␣gp`/`␣gP` fetch/pull/push anywhere |
| `/` | tool launcher |
| `[` / `]` | previous / next tool on the toolbar |
| `j`/`k`, arrows | move |
| `g`/`G` | top/bottom |
| `Tab`, `h`/`l` | switch pane |
| `<C-w>…` | [window keys](#window-keys): focus, size, maximise, zen |
| `J`/`K` | scroll the diff / logs |
| `f` / `p` / `P` | fetch / pull / push (in Git) |
| `R` | refresh |
| `:` or `ctrl+p` | command palette |
| `ctrl+f` | search the commits / filter the Security audit log |
| `N` | notification center |
| `?` | the keys in effect here, with their source |
| `q` | quit |

## Command palette

`:` or `ctrl+p` opens a search over actions: type a few letters in order (`go dock`, `psh`, `cl del`), `⏎` runs the best match, `↑`/`↓` (or `ctrl+n`/`ctrl+p`) choose another one, `esc` closes. It finds every tool (`Go to …`), pinning the current tool to the toolbar, fetch/pull/push, refresh, the notification center, the themes, *Keymaps* (every mapping of every mode with its action, description and source – like `:map`), *Reload init.lua*, the user commands of your init.lua, and every action a tool shows in its key hints – the palette switches to that tool and presses the key there, so the action behaves exactly as if you had pressed it. The launcher (`/`) is for tools, the palette for actions.

## Notification center

`N` lists the notices of this session (finished jobs, errors) and the desktop notifications devcmd showed – low disk space, high load, sync problems, scheduled jobs – also those of the last day from before the TUI started, newest first. Errors and new desktop notifications are counted in the statusline (`● 2`, clickable) until you open it. Desktop notifications are kept in `<data dir>/devcmd/notifications.jsonl` (the newest ~500).

## Themes and styling

Open the **Themes** tool (`/` → *Themes*, or the palette's *Theme: pick with preview …*): a list of colour schemes and the style options at the right. Moving through the schemes re-themes the whole interface at once; `tab` jumps to the style options, `←`/`→` (or `space`, a click) change one, also live. `⏎` saves the choice to `[tui]` in `config.toml` – only the `[tui]` keys change, the rest of the file is read again and kept – and `esc` reverts to what was saved.

```toml
[tui]
theme = "tokyonight-storm"
border = "rounded"         # rounded · plain · double · thick · none
statusline = "powerline"   # blocks · powerline · plain
icons = "nerd"             # unicode · nerd · ascii
transparent = true         # false: paint the scheme's background
density = "compact"        # comfortable · compact
cursorline = true          # false: mark the selected row only with ▌ and bold

[tui.colors]               # optional, on top of the scheme
accent = "#ff8800"
text = "white"
```

- **Colour schemes** (their published colours): `catppuccin-mocha` (the default; `default` is an alias), `catppuccin-macchiato`, `catppuccin-frappe`, `catppuccin-latte`, `tokyonight-night` (`tokyonight`), `tokyonight-storm`, `tokyonight-day`, `gruvbox-dark` (`gruvbox`), `gruvbox-light`, `nord`, `rose-pine`, `rose-pine-moon`, `rose-pine-dawn`, `kanagawa`, `onedark`, `everforest`, `dracula`, `solarized-dark` (`solarized`), `solarized-light`, and `light` (for light terminals), `high-contrast`, `terminal` (the terminal's own ANSI colours, so its colour scheme decides). The palette's `Theme: …` entries switch for the running session only.
- **border:** the frame of panes; `none` drops the frames (dialogs keep a plain one).
- **statusline:** the tabline and the statusline – `blocks` (coloured pills), `powerline` (segments joined by arrows like lualine; needs a [Nerd Font](https://www.nerdfonts.com)), `plain` (coloured text, no backgrounds).
- **icons:** tool icons, the branch and status glyphs – `unicode` (any font), `nerd` (Nerd Font icons), `ascii` (no icons).
- **transparent:** `true` keeps the terminal's background (default); `false` paints the scheme's background (`terminal` always keeps it).
- **density:** `compact` drops the blank rows around the toolbar and the padding inside panes.
- **Colours:** `accent`, `green`, `red`, `yellow`, `mauve`, `teal`, `peach`, `text`, `subtle`, `border`, `selection`, `dark` (text on coloured pills), `mantle` (tabline and statusline), `overlay`, `add_bg`, `del_bg` (diff lines), `base` (background with `transparent = false`); values as `#rrggbb` or colour names (`blue`, `lightred`, `darkgray`, `reset` = terminal default).

## Keymaps

Every key runs a named action (`status.stage`, `git.push`, `tool.open:devices` …) and every mapping can be changed: keys are sequences in vim notation (`gg`, `<leader>gs`, `<C-w>l`, `<A-1>`), with a leader (space) and modes – `normal` everywhere in a tool, one per tool (its id), and overlays like the palette or dialogs where you type. `?` shows the keys in effect with their source, `:Keymaps` (or `␣?`) every mode.

Change them in `~/.config/devcmd/init.lua` – the TUI's Lua configuration, modelled on Neovim (`devcmd tui --init` writes a commented starter file, `:reload` applies changes, `devcmd tui --clean` starts without it):

```lua
devcmd.g.mapleader = " "
devcmd.keymap.set("normal", "<C-s>", "git.push", { desc = "push" })
devcmd.keymap.set("status", "S", "status.stage_all")
devcmd.keymap.del("normal", "q")
devcmd.api.create_user_command("Wip", function() devcmd.api.shell("git commit -am wip") end, { desc = "wip commit" })
```

The same file sets options (`devcmd.o.theme`, `timeoutlen` …), adds commands to the palette, autocommands (`ToolEnter`, `RunFinished` …) and simple tools of your own. Everything – modes, notation, the API and the full default table – is in [Keymaps and init.lua](lua.md).

## Plugins

`devcmd.plugins({ "user/repo", … })` in init.lua adds plugins – git repositories with Lua code (tools, keymaps, commands) – managed like lazy.nvim. The **Plugin Explorer** (`␣P`, `:Plugins`) lists them by state (errors, updates available, not installed, loaded, lazy, disabled, not in the spec) with load time and live progress per plugin; the details show URL, commit, locked commit, errors with `file:line`, what the plugin registered and its README. `I` install (shows the URLs, asks), `U`/`u` update all/this, `S` sync, `X` clean, `C` check, `R` restore the lockfile, `L` update log, `p` startup profile, `r` reload a plugin, `a` add one by URL. Git work runs in the background. Nothing is installed or updated without you asking. [Plugins](plugins.md)

`[tui.keys]` in `config.toml` keeps working (mode `normal`; mappings from init.lua win):

```toml
[tui]
leader = " "               # default
timeoutlen = 1000          # ms: d vs. dd – after this the shorter mapping runs
whichkey_delay = 300       # ms before the which-key popup

[tui.keys]
palette = "ctrl+k"
quit = "<C-q>"
docker = "<leader>D"       # a tool, by its id or title
"status.stage" = "S"       # any action
```

Old action names keep working: `quit`, `help`, `palette`, `tools` (launcher), `search`, `notifications`, `next-tab`, `prev-tab`, `refresh`, `fetch`, `pull`, `push`, `scroll-down`, `scroll-up`, `switch-pane` and every tool by id or title; keys as `x`, `X`, `ctrl+k`, `alt+1`, `f5`, `enter`, `space`, `pgdn` or vim notation. A mapping of yours wins over the built-in key of a tool. Unknown names, keys or option values are reported in a notice when the TUI starts.

## Commit dialog

- `ctrl+s` (or `alt+⏎`) commits, `ctrl+a` toggles amend, `esc` closes and keeps the draft.
- The length of the subject line is shown (red above 72).
- With `commit.gpgsign` enabled, the commit runs in the real terminal so that pinentry works.

## Mouse

Drag the line between list and detail (or Git's panel column and diff, or stacked panes) to resize them – kept per tool like `<C-w><`/`>`; drag the sidebar's edge to resize it. Click toolbar entries (`/ more` opens the launcher), launcher results, theme picker rows, list entries and the key hints, the panes (focus), the notification and conflict counts in the statusline; double-click = `⏎`; the wheel scrolls lists, diffs, the launcher and the theme picker; buttons in dialogs are clickable.

## Server

When no background service is running, the TUI runs this device's server while it is open.
