# Mirrors (backups)

Keep copies of another device's repositories on this one – if a disk dies or a device gets lost, the code is still there.

```sh
devcmd mirror add workstation              # all repositories of the workstation
devcmd mirror add workstation app          # only one (app.git or group/app.git)
devcmd mirror list                         # what is mirrored, when it was updated
devcmd mirror update                       # update now
devcmd mirror remove workstation           # stop (the copy stays)
devcmd mirror remove workstation --delete  # stop and delete the copy
```

- Mirrors are bare repositories below `<repos>/mirrors/<device>/` (see [configuration](configuration.md) for the repository folder). All published branches and tags are mirrored; branches deleted there are deleted here too.
- Also what only the working copy there has (see [below](#working-copies-local-branches-stashes-uncommitted-changes)): local branches and tags that were never pushed, stash entries and the uncommitted changes.
- The background service updates them **every 15 minutes** while the device is reachable. New repositories on that device are picked up automatically when the whole device is mirrored.
- Mirrors are not shared on: they do not show up in `devcmd repos` for other devices.
- Vaults are repositories as well – mirroring a device also backs up its synced vaults.

## Mirroring to all devices

The other way round – from the device that has the repository:

```sh
devcmd mirror push                 # the current repository, to every paired device
devcmd mirror push app --to mac    # a named one, to some devices (comma-separated)
devcmd mirror push --all           # all repositories of this device
```

Each device then mirrors it like after `devcmd mirror add <this device> <repo>` and keeps it updated. The repository has to be published on this device (`devcmd share`), and the other devices accept it if they accept files from this one (`files` share, on by default).

## Working copies: local branches, stashes, uncommitted changes

Before each update the mirroring device asks the other one to back up its working copy of the repository (the folder whose remote is the repository on its devcmd server – found like for [`devcmd env`](env-sync.md)). That device copies into the repository its server publishes, below `refs/devcmd/`:

| Ref | What |
| --- | --- |
| `refs/devcmd/backup/heads/*`, `…/tags/*` | every local branch and tag of the working copy (also unpushed ones) |
| `refs/devcmd/backup/stash/<n>` | the stash entries (`0` = newest) |
| `refs/devcmd/backup/meta` | remotes, upstream branches and the checked-out branch |
| `refs/devcmd/wip/<unix time>` | snapshots of the uncommitted changes |

- A snapshot is a stash commit (like `git stash -u`): staged and unstaged changes of tracked files and untracked files that are not ignored. It is built with a temporary index – the working tree, the index and the stash list there stay untouched.
- A new snapshot only when something changed since the last one; the newest **10** are kept (history). At most one backup per minute and repository.
- **Size limits:** untracked files larger than **5 MB** are left out, and at most **50 MB** of untracked files per snapshot (`devcmd mirror list` says how many were left out). Ignored files (`.env`, `node_modules`, build output, …) are never included.
- Normal clones only get branches and tags – `refs/devcmd/` shows up nowhere else.
- Turn it off on the device that has the working copies with `mirror_wip = false` in `[server]`; its backups below `refs/devcmd/` are then removed at the next update (on the mirrors as well), and mirrors only hold the published branches and tags. Devices with an older devcmd are mirrored like that too.

`devcmd mirror list` shows the newest snapshot per repository (`WIP 5 min ago`, `(clean since)` once the changes were committed).

## Restoring

```sh
devcmd mirror restore workstation app            # → ./app
devcmd mirror restore workstation app ~/src/app --wip
```

- Creates a working repository with all branches as **local** branches – the device's local branches where it had them, the published ones otherwise – and all tags, and checks out the branch the device was on.
- Remotes and upstream branches are set as the device had them (`origin` → GitHub & co. as is; repositories on devcmd devices as `devcmd://…`). If it had none (or only ones on devices not paired here), `origin` is the repository on the device (`devcmd://workstation/app.git`). Run `git fetch` afterwards.
- The stash entries are restored (`git stash list`).
- `--wip` applies the newest snapshot of the uncommitted changes (staged changes staged again). If it was made on another commit than the checked-out one, it is kept as `stash@{0}` instead: `git stash branch <new-branch>`.
- Works without the device: even after it was unpaired (`devcmd mirror restore <its old name> <repo>`).

Plain git works as well: `git clone <path from devcmd mirror list>/<repo>` (published branches only).
