# Handoff

Stop on one device, continue on the other – mid-change, without a WIP commit.

```sh
# Linux workstation, inside the repository
devcmd handoff macbook
#   ✓ Handed off app (branch feature/login, 4 changed files) to macbook.

# MacBook – a notification says a handoff is waiting
cd ~/code/app
devcmd pickup
#   ✓ Picked up app from workstation (on branch feature/login, 4 changed file(s))
```

## What is carried over

| | |
| --- | --- |
| Branch | checked out at the sender's commit (created, or fast-forwarded) |
| Staged changes | staged again |
| Unstaged changes | in the working tree |
| New (untracked) files | as untracked files |
| Deleted files | deleted |
| Ignored files (`.gitignore`) | not carried over – except with `--env` / `--include` |
| Stashes, other branches | not carried over |

The sender's working tree is not touched. Throw your copy away there afterwards if you like (`git stash -u` or `git checkout . && git clean -fd`).

## Secrets: `.env` files

`.env` files are usually ignored. To take them along:

```sh
devcmd handoff macbook --env                      # .env, .env.*, .envrc (not .env.example)
devcmd handoff macbook --include config/local.yml # any ignored file or folder (repeatable)
```

They travel like the rest – encrypted, only to the paired device – and arrive with mode `0600`. As soon as the other device has picked up the handoff, the sender deletes its copy (`handoff/<repo>.git`), and the receiver drops the fetched snapshot objects.

## Stash to another device

A lighter handoff: park the uncommitted changes in the same repository on another device, without switching anything there.

```sh
devcmd stash --to macbook -m "try the new parser"   # here: nothing changes
devcmd stash --to macbook --move                    # here: changes removed (kept as a local stash entry)
devcmd stash --from macbook                         # the newest parked changes from there → stash@{0} here
```

- Staged and unstaged changes and new files are sent (like `git stash -u`); ignored files such as `.env` stay home ([`.env` sync](env-sync.md) handles those).
- On the other device they become a regular stash entry `devcmd: <message> (from <device>)` in the same repository – its working tree and branch stay as they are. Use them with `git stash apply`, or `git stash branch <name>` if that device is on another commit (devcmd says so).
- The repository is found there by its git remotes (or its folder name), like for [`.env` sync](env-sync.md#finding-the-project-on-the-other-device). The commits the changes are based on travel along if the other device does not have them yet.
- `--from` only fetches entries devcmd parked there (their message starts with `devcmd:`), never your other stashes.

## In the TUI

In the **Devices** tab, with devcmd opened inside the repository: select a paired device and press **H** to hand off to it. **O** picks up a handoff waiting for this repository.

## Picking up

```sh
devcmd pickup --list            # what is waiting
devcmd pickup                   # inside the repository: the handoff for it
devcmd pickup app               # by repository (or device) name
devcmd pickup --dir ~/code/app  # not cloned here yet: clone it, then restore
devcmd pickup --as feature/x-2  # into a different branch
```

- **Finding the repository:** inside a repository, `pickup` takes the handoff with the same directory name or the same remote URL. Outside one, it clones the repository into `./<name>` (or `--dir`) and points `origin` to the same remote as on the sender – a GitHub URL stays a GitHub URL, a `devcmd://` remote is translated for this device.
- **Clean working tree needed:** commit or stash local changes first. Untracked files that would be overwritten stop the pickup.
- **Branch has moved on here:** if the local branch has commits the handoff does not have, `pickup` stops. Use `--as <new-branch>`.
- A newer handoff of the same repository from the same device replaces the waiting one.

## How it works

1. The sender writes two commits on top of `HEAD` without touching the working tree: the index, and the full working tree (via a temporary index, respecting `.gitignore`).
2. It pushes them, together with the branch, into `handoff/<repo>.git` on its **own** devcmd server and tells the other device (`POST /api/handoff`). That device shows a desktop notification.
3. `pickup` fetches them through the local devcmd service – encrypted, with the pinned certificate – checks out the branch, restores the index (`git read-tree`) and applies the working tree diff.

The sender has to stay reachable until the pickup (the background service takes care of that). After the pickup the receiver tells the sender (`POST /api/handoff/done`), which deletes the handoff repository – only the device it was meant for can do that. Handoff repositories do not show up in `devcmd repos`.
