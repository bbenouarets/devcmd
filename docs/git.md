# Git between devices

Every devcmd installation is a git server. Repositories move directly from device to device – encrypted, with no GitHub in between.

## Publishing a repository

```sh
cd ~/code/project
devcmd share
#   ✓ Remote 'lan' → http://127.0.0.1:9420/project.git
#     Other devices:  devcmd clone laptop/project
```

`share` creates the repository on this device, sets the remote `lan` and pushes all branches and tags.

| Option | Effect |
| --- | --- |
| `--to <device>` | Put the repository on a paired device instead (the remote points to `devcmd://<device>/…`) |
| `--name <name>` | Different repository name (default: directory name) |
| `--remote <name>` | Different remote name (default: `lan`) |

## Finding and cloning repositories

```sh
devcmd repos                 # repositories on this device
devcmd repos workstation     # repositories on a paired device
devcmd clone workstation/project [dir]
```

From there it is plain git: `git pull`, `git push`, branches, tags, shallow clones. Repositories are created automatically on the first push.

## `devcmd://` remotes

Remotes on other devices look like this:

```
origin  devcmd://workstation/project.git
```

Linked repositories include the file `peers.gitconfig` from the config directory via `include.path`. For every paired device it holds an `insteadOf` rule pointing to the local devcmd service, plus a credential helper:

```
devcmd://workstation/  →  http://127.0.0.1:9420/~peer/workstation/
```

The local service forwards the request over the pinned TLS connection to the device ([why](security.md#git-through-the-local-service)). When the device's IP changes, devcmd only updates its configuration – remotes stay the same.

> Do not replace `devcmd://` URLs with IP addresses: you would lose encryption, the token and automatic address updates.

## Under the hood

- Protocol: git smart HTTP via the official `git http-backend` – full compatibility (protocol v2, shallow clones, large pushes).
- Storage: `~/.local/share/devcmd/repos` (Linux) or `~/Library/Application Support/devcmd/repos` (macOS).
- Without a background service, `clone` and `share --to` start a short-lived server for the duration of the command; later `git pull`/`push` needs the service or the TUI to be running.
