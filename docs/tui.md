# TUI

A git interface in the terminal – built for the keyboard, fully usable with the mouse.

```sh
devcmd                     # start inside a repository
devcmd tui ~/code/project
```

## Tabs

| Tab | Contents | Main keys |
| --- | --- | --- |
| `1` Status | changed files (staged / changes / untracked / conflicts) + diff | `␣` stage/unstage · `a` all · `c` commit · `A` amend · `d` discard · `e` open in editor · `s` stash |
| `2` Log | commit graph + details | `a` all branches · `b` branch here · `c` checkout · `r` revert · `y` copy hash |
| `3` Branches | local & remote branches | `⏎` switch · `n` new · `w` as worktree · `m` merge · `r` rebase · `D`/`X` delete |
| `4` Worktrees | all worktrees incl. status | `⏎` open a shell in the worktree · `n` new · `D`/`X` remove · `p` prune |
| `5` Stash | stashes + contents | `⏎` apply · `o` pop · `n` new · `D` drop |
| `6` Devices | this device, paired and nearby devices, their repositories | `p` show pairing code · `j` enter code · `S` share repo · `c` clone · `H` hand off · `O` pick up · `s` send files · `v`/`V` clipboard from/to the device (text or image) · `b` browse its files (⏎ open or fetch, ⌫ up, `d` fetch into Downloads; needs `allow browse` there) · `C` shared clipboard on/off · `x` shell there · `w` wake · `m`/`M` mirror its repositories / update mirrors · `a` what the device may use here (shares) · `u` unpair · `r` rescan; CPU, memory and disk of the selected device and its CPU over the last hour in the title |
| `7` Sync | vaults (last sync, errors) and open conflicts with word diff | `c` keep current · `o` take other · `b` keep both · `e`/`⏎` merge in the editor · `s` sync now · `v` jobs view: scheduled jobs and repository mirrors (`⏎`/`r` run now · `p` pause/resume a job · `D` remove · `u` update all mirrors; the detail shows the last output or the mirrored repositories) |
| `8` Docker | containers of this device and of connected engines ([`devcmd docker connect`](remote-docker.md)) with their logs | `⏎`/`l` logs · `s` start/stop · `r` restart · `e` shell in the container · `D` remove · `y` copy id; compose projects are grouped: `S` stop/start the project · `U` up (compose files on this device) · `X` down |
| `9` Ports | development servers here and on paired devices that share their ports | `⏎`/`o` open in the browser (remote ports are forwarded first) · `f` forward / stop · `y` copy URL · `a` all ports · `r` refresh |
| `0` Run | builds, tests, debug sessions, logs and `devcmd up` started here, with live output; the title shows the last result of the tests on push | `b` build · `t` test · `d` debug (writes `.vscode/launch.json`) – each on a device you pick, build/test also on `all` · `L` logs of the devcmd service, a container or a user service, here or on a device · `u` `devcmd up` for the project's `.devcmd.toml` · `v` [`devcmd dev`](remote-builds.md) on a device (forwarded URLs and synced changes above the output, `o` opens the URL) · `a` project actions: pre-push hooks (status, install, remove), `.env` sync (status, keep in sync, send/fetch once), stash to/from a device, build cache status – each runs as an entry with its output · `x` stop (again: kill) · `r` run again · `D` remove |
| `-` Clean | build output below your project folders (`[clean] paths`, else `~/Projects`, `~/code`, …) and tool caches, with disk space | `␣` mark · `a` mark all · `D` delete · `o` only older than 30/90/180 days · `c` tool caches · `A` automatic cleanup on/off · `p` add a folder · `s` Storage view: what fills the disk ([`devcmd space`](clean.md)) – items safe to delete, items to check first, largest folders, disk bar; `␣` mark · `a` mark all safe · `D` free · `d` another device (read-only) · `r` measure again |

The Docker and Ports tabs refresh every 5 seconds; forwardings started there end when the TUI closes or the port disappears. Runs of the Run tab (builds, debug sessions, logs) are stopped when the TUI closes.

Open sync conflicts are shown in the top right of every tab (`▲ 2 sync conflicts`, clickable). New conflicts also appear as a notice.

## Global keys

| Key | Action |
| --- | --- |
| `1`–`9`, `0`, `-` | switch tab (`[`/`]`: previous/next) |
| `j`/`k`, arrows | move |
| `g`/`G` | top/bottom |
| `Tab`, `h`/`l` | switch pane |
| `J`/`K` | scroll the diff / logs |
| `f` / `p` / `P` | fetch / pull / push |
| `R` | refresh |
| `?` | help |
| `q` | quit |

## Commit dialog

- `ctrl+s` (or `alt+⏎`) commits, `ctrl+a` toggles amend, `esc` closes and keeps the draft.
- The length of the subject line is shown (red above 72).
- With `commit.gpgsign` enabled, the commit runs in the real terminal so that pinentry works.

## Mouse

Click tabs, list entries and the key hints in the footer; double-click = `⏎`; the wheel scrolls lists and diffs; buttons in dialogs are clickable.

## Server

When no background service is running, the TUI runs this device's server while it is open.
