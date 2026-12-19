# TUI

A git interface in the terminal – built for the keyboard, fully usable with the mouse.

```sh
devcmd                     # start inside a repository
devcmd tui ~/code/project
```

## Tools, toolbar and launcher

Every view is a *tool*. The toolbar under the title bar shows only the pinned tools – by default Status, Log, Branches, Devices, Run and Ports – each with its key and icon. `/` opens the **tool launcher** with all of them:

- type to filter (fuzzy on the name, words of the description also match), `↑`/`↓` (or `ctrl+n`/`ctrl+p`, `tab`) choose, `⏎` opens, `esc` closes;
- recently used tools come first; the preview on the right shows the description, the key, whether the tool is pinned and its keys;
- click a result to open it; `/ more` at the right end of the toolbar opens the launcher too.

A tool that is not pinned opens in a **temporary slot** at the end of the toolbar (after `│`, in italics) – like a preview tab: the next unpinned tool you open replaces it. Pin tools with `[tui] toolbar` or the palette's *Toolbar: pin …* / *unpin …* (saved to the config). Every tool keeps its direct key (`1`–`9`, `0`, `-`, `!`, `@`, `#`) and works whether it is pinned or not; `[`/`]` move through the toolbar.

```toml
[tui]
toolbar = ["status", "log", "branches", "devices", "run", "ports", "docker"]
```

Tool ids: `status`, `log`, `branches`, `worktrees`, `stash`, `devices`, `sync`, `docker`, `ports`, `run`, `clean`, `monitor`, `security`, `repos`, `themes`, `dotfiles`, `t3`, `backups`, `cache`, `updates`, `commands`, and the shortcuts `db`, `image`, `expose`, `devcontainer`, `bench`, `release`, `profile`, `schedule` (they open *Commands* on that command).

| Tool | Contents | Main keys |
| --- | --- | --- |
| `1` Status | changed files (staged / changes / untracked / conflicts) + diff | `␣` stage/unstage · `a` all · `c` commit · `A` amend · `d` discard · `e` open in editor · `s` stash · `v` stage hunks or single lines · `b` blame · `H` file history · `m` merge conflicts |
| `2` Log | commit graph + details | `a` all branches · `b` branch here · `c` checkout · `r` revert · `y` copy hash · `ctrl+f` search (esc clears) · `i` interactive rebase from here · `C` cherry-pick · `t` tags · `z` reflog / undo · `o` pull requests (`gh`) · `F` history of a file |
| `3` Branches | local & remote branches | `⏎` switch · `n` new · `w` as worktree · `m` merge · `r` rebase · `D`/`X` delete |
| `4` Worktrees | all worktrees incl. status | `⏎` open a shell in the worktree · `n` new · `D`/`X` remove · `p` prune |
| `5` Stash | stashes + contents | `⏎` apply · `o` pop · `n` new · `D` drop |
| `6` Devices | this device, paired and nearby devices, their repositories | `p` show pairing code · `j` enter code · `S` share repo · `c` clone · `H` hand off · `O` pick up · `s` send files · `v`/`V` clipboard from/to the device (text or image) · `b` browse its files (⏎ open or fetch, ⌫ up, `d` fetch into Downloads; needs `allow browse` there) · `C` shared clipboard on/off · `x` shell there · `w` wake · `m`/`M` mirror its repositories / update mirrors · `a` what the device may use here (shares) · `u` unpair · `r` rescan; CPU, memory and disk of the selected device and its CPU over the last hour in the title |
| `7` Sync | vaults (last sync, errors) and open conflicts with word diff | `c` keep current · `o` take other · `b` keep both · `e`/`⏎` merge in the editor · `s` sync now · `v` jobs view: scheduled jobs and repository mirrors (`⏎`/`r` run now · `p` pause/resume a job · `D` remove · `u` update all mirrors; the detail shows the last output or the mirrored repositories) |
| `8` Docker | containers of this device and of connected engines ([`devcmd docker connect`](remote-docker.md)) with their logs | `⏎`/`l` logs · `s` start/stop · `r` restart · `e` shell in the container · `D` remove · `y` copy id; compose projects are grouped: `S` stop/start the project · `U` up (compose files on this device) · `X` down |
| `9` Ports | development servers here and on paired devices that share their ports | `⏎`/`o` open in the browser (remote ports are forwarded first) · `f` forward / stop · `y` copy URL · `a` all ports · `r` refresh |
| `0` Run | builds, tests, debug sessions, logs and `devcmd up` started here, with live output; the title shows the last result of the tests on push | `b` build · `t` test · `d` debug (writes `.vscode/launch.json`) – each on a device you pick, build/test also on `all` · `L` logs of the devcmd service, a container or a user service, here or on a device · `u` `devcmd up` for the project's `.devcmd.toml` · `v` [`devcmd dev`](remote-builds.md) on a device (forwarded URLs and synced changes above the output, `o` opens the URL); with the background service it is [kept there](remote-builds.md#kept-by-the-background-service): dev servers it runs (also resumed ones) appear here at start, `x` stops one, quitting the TUI only detaches · `a` project actions: pre-push hooks (status, install, remove), `.env` sync (status, keep in sync, send/fetch once), stash to/from a device, build cache status – each runs as an entry with its output · `x` stop (again: kill) · `r` run again · `D` remove |
| `-` Clean | build output below your project folders (`[clean] paths`, else `~/Projects`, `~/code`, …) and tool caches, with disk space | `␣` mark · `a` mark all · `D` delete · `o` only older than 30/90/180 days · `c` tool caches · `A` automatic cleanup on/off · `p` add a folder · `s` Storage view: what fills the disk ([`devcmd space`](clean.md)) – items safe to delete, items to check first, largest folders, disk bar; `␣` mark · `a` mark all safe · `D` free · `d` another device (read-only) · `r` measure again |
| `!` Monitor | CPU, memory and disk of this and every paired device, their CPU over the last hour as a sparkline, warnings (low disk, sustained full load, throttling, service not running) and the processes using the most CPU (`devcmd top`); the first row, *All devices*, lists the warnings and top processes of all devices together | `⏎` details · `r` refresh (also every 10 s while open) |
| `@` Security | what each paired device may use here (shares with all devices first, then per device), time-limited shares with the time left; the audit log of the selected device on the right | `x` revoke the share (`devcmd deny`) · `+` extend a time-limited share by an hour · `ctrl+f` filter the log by text (`⏎` keeps, `esc` clears; `/` types a slash there) · `w` only one kind (shell, docker, builds …) · `a` log of the selected / all devices · `r` reload |
| Themes (no key; `/`) | colour schemes and styling with live preview, see [Themes and styling](#themes-and-styling) | `j`/`k` choose · `tab` schemes ⇄ style · `←`/`→` change an option · `⏎` save · `esc` revert |
| `#` Repos | every git repository below your project folders (`[clean] paths`, else `~/Projects`, `~/code`, …, up to three folders deep) with branch, local changes, ahead/behind and last commit; the right side shows changed files and recent commits | `⏎` switch the TUI to the repository · `␣` mark · `a` mark all · `f` fetch · `p` pull `--ff-only` – both for the marked repositories, else all (pull skips repositories with local changes or without upstream) · `y` copy path · `r` rescan |

Tools without a key (`/`, the palette or `[tui.keys]`):

| Tool | Contents | Main keys |
| --- | --- | --- |
| Dotfiles | the [synced dotfiles](dotfiles.md): who keeps them, last sync, sharing; every file with its machine-specific versions (`[os.linux]` = the one used here, `+2` = more in the store) and its state; conflicts; paths inside synced folders that are refused, with the reason | `e`/`⏎` edit the file in home in the built-in editor (`ctrl+s` saves, `esc` closes; the dotfiles service sends it with its next round) · `E` edit a version in the store · `v` new version for this OS or this device from the file here · `a` sync a path (checked like `dotfiles add`) · `D` stop syncing · `s` sync now · on a conflict: word diff, `c` keep synced · `o` take other · `b` keep both |
| T3 Code | T3 Code threads here or on a device (`d`), by project, `◐` = an agent is working | `m` move the thread to a device · `M` its whole project · on a device: `p`/`P` pull · both open a form with `--keep`, `--full`, `--env`, `--no-restart`, `--dry-run` and ask before running · `c` doctor: every check (✓ ! ✗) of this and the paired devices, `⏎` runs a fix that is a devcmd command here · `l` link with a device (access level) · `r` restart T3 Code when idle · `x` proxy: status, on, off, trust a device, CA |
| Backups | repository mirrors of paired devices (`devcmd mirror`): last update, newest WIP snapshot, errors | `u` update all · `⏎` update this mirror · `r` restore a working repository (target folder, then with or without the WIP snapshot) · `a` mirror a device · `p` let devices back up this one · `D` stop mirroring · `X` stop and delete the copy |
| Build cache | `devcmd cache status` (sccache, Go, Gradle, Bazel) next to the actions | `h` host it here · `H` stop hosting · `u` use a device's cache (or off) · `c` clear · `e` shell lines · `s` status |
| Updates | `devcmd update --check`: the version of this and every paired device | `c` check · `u` update this device · `U` update all devices (Run entry with the result table) |
| Commands | every devcmd command from the CLI's own command tree, with its help | `f` filter · `⏎` opens its form: flags are switches (`␣`), choices cycle (`←`/`→`), device fields pick a paired device (`⏎`), the command line is shown below; `ctrl+s` asks, then runs it as a Run entry with live output (interactive ones like `shell` in the terminal, `ctrl+t` switches) |

Every CLI feature is reachable: views of their own (above and in the table before), the project actions of the Run tab (`a`: hooks, `.env` sync, stash, cache) – and *Commands* for the rest (`db`, `image`, `expose`, `devcontainer`, `bench`, `release`, `profile`, `schedule add`, `vault add`, `allow`/`deny`, `address`, `rotate` …). Long operations run in the background or as Run entries; destructive ones ask first.

`!`, `@` and `#` are shift+1/2/3 on a US layout; on a German layout `"` and `§` work too. When the terminal is too narrow for all names, the toolbar shows only the keys and icons of the inactive tools.

The Docker and Ports tabs refresh every 5 seconds; forwardings started there end when the TUI closes or the port disappears. Runs of the Run tab (builds, debug sessions, logs) are stopped when the TUI closes.

Open sync conflicts are shown in the top right of every tab (`▲ 2 sync conflicts`, clickable). New conflicts also appear as a notice.

## Git tools

These open over the body; `esc` closes them (or goes back one step), `?` shows their keys.

| Tool | Opens with | Keys |
| --- | --- | --- |
| Stage lines | `v` on a file in Status | `j`/`k` changed lines · `n`/`N` next/previous hunk · `␣` stage the hunk · `s`/`⏎` stage the line · `v` select a range of lines, then `s` · `tab` switch between unstaged and staged (there the same keys unstage). Untracked files are added with `--intent-to-add` first. |
| Interactive rebase | `i` on a commit in Log (rebases from that commit up to `HEAD`, oldest first) | `p` pick · `r` reword · `e` edit · `s` squash · `f` fixup · `d` drop · `J`/`K` move the commit · `⏎` start (`git rebase -i --autostash` in the terminal, so reword and edit open your editor). Ranges with merge commits are refused. |
| Merge conflicts | `m` in Status, `v` on a conflicted file, or automatically when a rebase or cherry-pick from here stops | per file: ours, base and theirs side by side for every conflict · `o` take ours · `t` take theirs · `a` mark resolved · `e` edit · `C` continue the merge, rebase, cherry-pick or revert · `X` abort it |
| Reflog | `z` in Log | `⏎`/`u` undo: move the branch back there (`reset --keep`, uncommitted changes stay) · `U` hard reset · `c` check out |
| Tags | `t` in Log | `n` new tag at the selected commit (with a message it is annotated) · `p` push · `P` push all · `d` delete · `D` delete here and on the remote · `c` check out |
| Blame / history | `b` / `H` in Status, `F` in Log, `b` in a file history | `j`/`k` line · `⏎` show the commit · `J`/`K` page |
| Pull requests | `o` in Log (needs the [GitHub CLI](https://cli.github.com)) | `⏎` view with comments · `d` diff · `c` check out · `w` open in the browser · `a` open / all states · `r` reload |

Cherry-pick (`C` in Log) applies the selected commit on the current branch; on conflicts the conflict view opens.

## Global keys

| Key | Action |
| --- | --- |
| `/` | tool launcher |
| `1`–`9`, `0`, `-`, `!`, `@`, `#` | open a tool (`[`/`]`: previous/next on the toolbar) |
| `j`/`k`, arrows | move |
| `g`/`G` | top/bottom |
| `Tab`, `h`/`l` | switch pane |
| `J`/`K` | scroll the diff / logs |
| `f` / `p` / `P` | fetch / pull / push |
| `R` | refresh |
| `:` or `ctrl+p` | command palette |
| `ctrl+f` | search the Log / filter the Security audit log |
| `N` | notification center |
| `?` | help |
| `q` | quit |

## Command palette

`:` or `ctrl+p` opens a search over actions: type a few letters in order (`go dock`, `psh`, `cl del`), `⏎` runs the best match, `↑`/`↓` (or `ctrl+n`/`ctrl+p`) choose another one, `esc` closes. It finds every tool (`Go to …`), pinning the current tool to the toolbar, fetch/pull/push, refresh, the notification center, the themes and every action a tool shows in its footer – the palette switches to that tool and presses the key there, so the action behaves exactly as if you had pressed it. The launcher (`/`) is for tools, the palette for actions.

## Notification center

`N` lists the notices of this session (finished jobs, errors) and the desktop notifications devcmd showed – low disk space, high load, sync problems, scheduled jobs – also those of the last day from before the TUI started, newest first. Errors and new desktop notifications are counted in the footer (`● 2`, clickable) until you open it. Desktop notifications are kept in `<data dir>/devcmd/notifications.jsonl` (the newest ~500).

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
- **statusline:** the title bar and footer – `blocks` (coloured pills), `powerline` (segments joined by arrows like lualine; needs a [Nerd Font](https://www.nerdfonts.com)), `plain` (coloured text, no backgrounds).
- **icons:** tool icons, the branch and status glyphs – `unicode` (any font), `nerd` (Nerd Font icons), `ascii` (no icons).
- **transparent:** `true` keeps the terminal's background (default); `false` paints the scheme's background (`terminal` always keeps it).
- **density:** `compact` drops the blank rows around the toolbar and the padding inside panes.
- **Colours:** `accent`, `green`, `red`, `yellow`, `mauve`, `teal`, `peach`, `text`, `subtle`, `border`, `selection`, `dark` (text on coloured pills), `mantle` (title and footer bars), `overlay`, `add_bg`, `del_bg` (diff lines), `base` (background with `transparent = false`); values as `#rrggbb` or colour names (`blue`, `lightred`, `darkgray`, `reset` = terminal default).

## Key bindings

```toml
[tui.keys]                 # extra keys for actions and tools
palette = "ctrl+k"
quit = "ctrl+q"
docker = "D"
themes = "T"
```

Actions `quit`, `help`, `palette`, `tools` (the launcher), `search` (`ctrl+f`), `notifications`, `next-tab`, `prev-tab`, `refresh`, `fetch`, `pull`, `push`, `scroll-down`, `scroll-up`, `switch-pane`, and every tool by its id or title (`status`, `log`, `devices`, `docker`, `clean`, `themes`, …) – also tools without a key of their own. Keys are written as `x`, `X`, `ctrl+k`, `alt+1`, `f5`, `enter`, `space`, `pgdn` …. A bound key wins over the keys of the tools; the built-in keys keep working. Unknown names, keys or option values are reported in a notice when the TUI starts.

## Commit dialog

- `ctrl+s` (or `alt+⏎`) commits, `ctrl+a` toggles amend, `esc` closes and keeps the draft.
- The length of the subject line is shown (red above 72).
- With `commit.gpgsign` enabled, the commit runs in the real terminal so that pinentry works.

## Mouse

Click toolbar entries (`/ more` opens the launcher), launcher results, theme picker rows, list entries and the key hints in the footer; double-click = `⏎`; the wheel scrolls lists, diffs, the launcher and the theme picker; buttons in dialogs are clickable.

## Server

When no background service is running, the TUI runs this device's server while it is open.
