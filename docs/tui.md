# TUI

A git interface in the terminal – built for the keyboard, fully usable with the mouse.

```sh
devcmd                     # start inside a repository
devcmd tui ~/code/project
```

## Tabs

| Tab | Contents | Main keys |
| --- | --- | --- |
| `1` Status | changed files (staged / changes / untracked / conflicts) + diff | `␣` stage/unstage · `a` all · `c` commit · `A` amend · `d` discard · `e` open in editor · `s` stash · `v` stage hunks or single lines · `b` blame · `H` file history · `m` merge conflicts |
| `2` Log | commit graph + details | `a` all branches · `b` branch here · `c` checkout · `r` revert · `y` copy hash · `/` search (esc clears) · `i` interactive rebase from here · `C` cherry-pick · `t` tags · `z` reflog / undo · `o` pull requests (`gh`) · `F` history of a file |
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
| `@` Security | what each paired device may use here (shares with all devices first, then per device), time-limited shares with the time left; the audit log of the selected device on the right | `x` revoke the share (`devcmd deny`) · `+` extend a time-limited share by an hour · `/` filter the log by text (`⏎` keeps, `esc` clears) · `w` only one kind (shell, docker, builds …) · `a` log of the selected / all devices · `r` reload |
| `#` Repos | every git repository below your project folders (`[clean] paths`, else `~/Projects`, `~/code`, …, up to three folders deep) with branch, local changes, ahead/behind and last commit; the right side shows changed files and recent commits | `⏎` switch the TUI to the repository · `␣` mark · `a` mark all · `f` fetch · `p` pull `--ff-only` – both for the marked repositories, else all (pull skips repositories with local changes or without upstream) · `y` copy path · `r` rescan |

`!`, `@` and `#` are shift+1/2/3 on a US layout; on a German layout `"` and `§` work too. When the terminal is too narrow for all tab names, the tab bar shows only the keys of the inactive tabs.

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
| `1`–`9`, `0`, `-`, `!`, `@`, `#` | switch tab (`[`/`]`: previous/next) |
| `j`/`k`, arrows | move |
| `g`/`G` | top/bottom |
| `Tab`, `h`/`l` | switch pane |
| `J`/`K` | scroll the diff / logs |
| `f` / `p` / `P` | fetch / pull / push |
| `R` | refresh |
| `:` or `ctrl+p` | command palette |
| `N` | notification center |
| `?` | help |
| `q` | quit |

## Command palette

`:` or `ctrl+p` opens a search over all tabs and actions: type a few letters in order (`go dock`, `psh`, `cl del`), `⏎` runs the best match, `↑`/`↓` (or `ctrl+n`/`ctrl+p`) choose another one, `esc` closes. It finds every tab, fetch/pull/push, refresh, the notification center, the themes and every action a tab shows in its footer – the palette switches to that tab and presses the key there, so the action behaves exactly as if you had pressed it.

## Notification center

`N` lists the notices of this session (finished jobs, errors) and the desktop notifications devcmd showed – low disk space, high load, sync problems, scheduled jobs – also those of the last day from before the TUI started, newest first. Errors and new desktop notifications are counted in the footer (`● 2`, clickable) until you open it. Desktop notifications are kept in `<data dir>/devcmd/notifications.jsonl` (the newest ~500).

## Themes and key bindings

In `config.toml`:

```toml
[tui]
theme = "light"            # default · light · high-contrast · terminal

[tui.colors]               # optional, on top of the theme
accent = "#ff8800"
text = "white"

[tui.keys]                 # extra keys for actions and tabs
palette = "ctrl+k"
quit = "ctrl+q"
docker = "D"
```

- **Themes:** `default` (pastel colours for dark terminals), `light` (for light terminal backgrounds), `high-contrast`, `terminal` (the terminal's own ANSI colours, so its colour scheme decides). The palette (`Theme: …`) switches the theme for the running session to try them.
- **Colours:** `accent`, `green`, `red`, `yellow`, `mauve`, `teal`, `peach`, `text`, `subtle`, `border`, `selection`, `dark` (text on coloured pills), `mantle` (title and footer bars), `overlay`, `add_bg`, `del_bg` (diff lines); values as `#rrggbb` or colour names (`blue`, `lightred`, `darkgray`, `reset` = terminal default).
- **Keys:** actions `quit`, `help`, `palette`, `notifications`, `next-tab`, `prev-tab`, `refresh`, `fetch`, `pull`, `push`, `scroll-down`, `scroll-up`, `switch-pane`, and every tab by its title (`status`, `log`, `devices`, `docker`, `clean`, …). Keys are written as `x`, `X`, `ctrl+k`, `alt+1`, `f5`, `enter`, `space`, `pgdn` …. A bound key wins over the keys of the tabs; the built-in keys keep working. Unknown names or keys are reported in a notice when the TUI starts.

## Commit dialog

- `ctrl+s` (or `alt+⏎`) commits, `ctrl+a` toggles amend, `esc` closes and keeps the draft.
- The length of the subject line is shown (red above 72).
- With `commit.gpgsign` enabled, the commit runs in the real terminal so that pinentry works.

## Mouse

Click tabs, list entries and the key hints in the footer; double-click = `⏎`; the wheel scrolls lists and diffs; buttons in dialogs are clickable.

## Server

When no background service is running, the TUI runs this device's server while it is open.
