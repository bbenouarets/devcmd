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

- Mirrors are bare repositories below `<repos>/mirrors/<device>/` (see [configuration](configuration.md) for the repository folder). All branches and tags are mirrored; branches deleted there are deleted here too.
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

## Restoring

```sh
devcmd mirror list     # shows the path
git clone ~/.local/share/devcmd/repos/mirrors/workstation/app.git
```

Set the remote back to where it belongs afterwards (`git remote set-url origin …`).
