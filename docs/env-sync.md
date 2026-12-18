# `.env` files in sync

Project secrets live in `.env` files that git must never see. `devcmd env` keeps them in sync with the same project on your paired devices – encrypted over the pinned connection between them, never through git and never through a server.

```sh
# Inside the project, on the device that has the files
devcmd env sync on                 # with all paired devices
devcmd env sync on --with macbook  # only with one (repeatable)
devcmd env status                  # files, devices, last sync
devcmd env sync off                # stop (the files stay)

# Once, without keeping it in sync
devcmd env push --to macbook       # ours replace theirs
devcmd env pull --from macbook     # theirs replace ours
```

The other device has to agree once: **`devcmd allow env`** there (optionally `--for <device>`). It holds secrets, so it is off by default.

## Which files

`.env`, `.env.*` (`.env.local`, `.env.production` …) and `.envrc` anywhere in the project (up to four folders deep, not in `node_modules`, `target`, `vendor`, `dist`, `build`) – but not templates (`.env.example`, `.env.sample`, `.env.template`, `.env.dist`, `.env.defaults`) and **never a file git tracks**. Files arrive with mode `0600`.

## Finding the project on the other device

devcmd looks for the same repository there by its git remotes: `git@github.com:me/app.git` and `https://github.com/me/app` are the same, and a repository hosted on a devcmd device is recognised by that device's id (so `devcmd://mac/app.git` here matches `http://127.0.0.1:9420/app.git` on the Mac). Without remotes, the folder name decides – if it is unique. It searches the projects that have `env sync` on and the usual project folders below home (`~/Projects`, `~/code`, `~/src`, `~/Developer` …, and `[clean] paths`), never Documents or Desktop.

## Changes on both sides

- Changed on one device only: the change goes to the other.
- Changed on both since the last sync: the newer one wins; the other version stays next to it as `.env.conflict-<device>-<date>-<time>`. Conflict copies are added to `.git/info/exclude`, so git never picks them up, and they are not synced.
- `push` and `pull` replace the other side on purpose – a differing version is kept as a conflict copy as well.
- Deleting a file is not synced: a secret is never removed on another device.

The background service syncs every 2 minutes while the other device is reachable; `devcmd env sync on` syncs right away.

For a one-time move together with the uncommitted changes, `devcmd handoff <device> --env` takes `.env` files along as well ([Handoff](handoff.md#secrets-env-files)).
