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
| `7` Sync | vaults (last sync, errors) and open conflicts with word diff | `c` keep current · `o` take other · `b` keep both · `e`/`⏎` merge in the editor · `s` sync now |
| `8` Docker | containers of this device and of connected engines ([`devcmd docker connect`](remote-docker.md)) with their logs | `⏎`/`l` logs · `s` start/stop · `r` restart · `e` shell in the container · `D` remove · `y` copy id; compose projects are grouped: `S` stop/start the project · `U` up (compose files on this device) · `X` down |
| `9` Ports | development servers here and on paired devices that share their ports | `⏎`/`o` open in the browser (remote ports are forwarded first) · `f` forward / stop · `y` copy URL · `a` all ports · `r` refresh |
| `0` Run | builds, tests, debug sessions, logs and `devcmd up` started here, with live output; the title shows the last result of the tests on push | `b` build · `t` test · `d` debug (writes `.vscode/launch.json`) – each on a device you pick, build/test also on `all` · `L` logs of the devcmd service, a container or a user service, here or on a device · `u` `devcmd up` for the project's `.devcmd.toml` · `x` stop (again: kill) · `r` run again · `D` remove |
| `-` Clean | build output below your project folders (`[clean] paths`, else `~/Projects`, `~/code`, …) and tool caches, with disk space | `␣` mark · `a` mark all · `D` delete · `o` only older than 30/90/180 days · `c` tool caches · `A` automatic cleanup on/off · `p` add a folder |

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
