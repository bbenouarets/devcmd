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
| `6` Devices | this device, paired and nearby devices, their repositories | `p` show pairing code · `j` enter code · `S` share repo · `c` clone · `H` hand off · `O` pick up · `u` unpair · `r` rescan; CPU, memory and disk of the selected device in the title |
| `7` Sync | vaults (last sync, errors) and open conflicts with word diff | `c` keep current · `o` take other · `b` keep both · `e`/`⏎` merge in the editor · `s` sync now |
| `8` Docker | containers of this device and of connected engines ([`devcmd docker connect`](remote-docker.md)) with their logs | `⏎`/`l` logs · `s` start/stop · `r` restart · `e` shell in the container · `D` remove · `y` copy id |
| `9` Ports | development servers here and on paired devices that share their ports | `⏎`/`o` open in the browser (remote ports are forwarded first) · `f` forward / stop · `y` copy URL · `a` all ports · `r` refresh |

The Docker and Ports tabs refresh every 5 seconds; forwardings started there end when the TUI closes or the port disappears.

Open sync conflicts are shown in the top right of every tab (`▲ 2 sync conflicts`, clickable). New conflicts also appear as a notice.

## Global keys

| Key | Action |
| --- | --- |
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
