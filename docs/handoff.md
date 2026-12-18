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
| Ignored files (`.gitignore`) | **not** carried over |
| Stashes, other branches | not carried over |

The sender's working tree is not touched. Throw your copy away there afterwards if you like (`git stash -u` or `git checkout . && git clean -fd`).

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

The sender has to stay reachable until the pickup (the background service takes care of that). Handoff repositories do not show up in `devcmd repos`.
