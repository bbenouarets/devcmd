# Dotfiles

`devcmd dotfiles` keeps shell, git and editor settings below your home directory the same on your paired devices – `~/.gitconfig`, `~/.zshrc`, `~/.config/nvim/` … No cloud and no dotfiles repository to maintain, with a full history, automatic merging and machine-specific versions.

```sh
# Both devices, once: they may sync dotfiles with each other
devcmd allow dotfiles

# Device A: start syncing
devcmd dotfiles add ~/.gitconfig ~/.zshrc ~/.config/nvim

# Device B: take part (or add paths there too)
devcmd dotfiles sync
```

The first device that adds something keeps the dotfiles; the others find it and join it. From then on the background service keeps every device in sync: a change is sent a few seconds after the file was saved, changes from other devices arrive within half a minute.

## Commands

| Command | Purpose |
| --- | --- |
| `devcmd dotfiles add <path…> [--os\|--host] [--from D]` | Sync files or folders below home |
| `devcmd dotfiles remove <path…>` | Stop syncing (the files stay on every device) |
| `devcmd dotfiles list` (or `status`) | Synced paths, the state of every file, sharing |
| `devcmd dotfiles sync` | Sync now – on a new device: join |
| `devcmd dotfiles diff [path\|id]` | What differs between the synced and the local files, or a conflict |
| `devcmd dotfiles conflicts` / `resolve [id] [--current\|--other\|--both]` | Conflicts that need a decision |

Paths are files or folders inside the home directory (`~/.gitconfig`, `~/.config/nvim/`). A folder brings everything in it, also files added later – but no `.git` folders, caches, `node_modules`, swap files or files over 1 MB, and at most 1000 files.

## In the TUI

The **Dotfiles** tool (`/` → *Dotfiles*) shows who keeps the dotfiles, the last sync and sharing, then every synced file with its versions – `[os.linux]` is the one this device uses, `+2` means more versions in the store – and its state (synced, changed here, incoming, conflict), and the paths inside synced folders that are refused, with the reason.

- `e` (or `⏎`) opens the file in the built-in editor; `ctrl+s` writes it to the home directory (atomically, with the never-synced rules), the dotfiles service sends it with its next round – `s` syncs right away.
- `E` edits a version in the store instead (`##os.…`, `##host.…` or the plain one); devices that use it get it with the next round.
- `v` keeps the file here as the version for this operating system or for this device (`dotfiles add --os` / `--host`).
- `a` syncs another path, `D` stops syncing one – checked by the same rules as the commands.
- Conflicts show the word diff of both versions: `c` keep the synced one, `o` take the other one (on a first sync: your local file), `b` keep both.

## Taking part on another device

Every device that takes part shares one set of dotfiles. When a device joins:

- files it does not have yet are written,
- files that are the same are recognised as synced,
- **a file that differs is never overwritten**: it stays as it is and becomes a conflict. `devcmd dotfiles sync` (or `add`) asks right away on a terminal; otherwise `devcmd dotfiles resolve` – `[c]` takes the synced version, `[o]` keeps the local file (and sends it to the others), `[e]` merges both in the editor.

## Changes on two devices

Like in a [vault](vault-sync.md#conflicts):

- changes in different places of a file, the same change on both, lines added on both sides – merged automatically,
- deleted on one device and edited on the other – the edit stays,
- the same lines changed differently – both versions are kept as a conflict; until it is resolved, every device keeps the version it has.

Every device gets a notification; `devcmd dotfiles conflicts` lists them (`devcmd vault conflicts` shows them as well). Every change is in the history of the store with the device name.

## Machine-specific versions

Some files differ by design – `~/.zshenv` with Homebrew paths on the Mac, other ones on Linux. Keep a version for one kind of device or for one device:

```sh
# On the Mac
devcmd dotfiles add ~/.zshenv --os        # this version only for macOS devices
# On the Linux box
devcmd dotfiles add ~/.zshenv --os        # this version only for Linux devices
# Only for this one device
devcmd dotfiles add ~/.ssh/config --host
```

In the store, versions are files next to each other (like yadm's alternates):

| Store file | Used by |
| --- | --- |
| `.zshenv##host.<device>` | that device (name as in `devcmd devices`) |
| `.zshenv##os.macos` / `##os.linux` | devices with that operating system |
| `.zshenv` | every other device |

The most specific one wins, and a device's edits go back to the version it uses. A device without its own version and without a plain one keeps its own file – and sends it as the plain version for others. `--os` and `--host` are for single files.

To share most of a shell config and keep the rest local, source a local file from the synced one: `[ -f ~/.zshrc.local ] && . ~/.zshrc.local` – and do not sync `~/.zshrc.local`.

## What is never synced

- devcmd's own configuration, keys and tokens (`~/.config/devcmd`, its data folder) – except the TUI's `init.lua` and `lua/*.lua`, which you may add yourself ([they are code that runs in your TUI](security.md#tui-configuration-initlua))
- SSH and GPG keys: `~/.ssh` (except `~/.ssh/config`), `~/.gnupg`, the macOS keychains, `id_*` without `.pub`, `*.pem`, `*.key`, `*.p12`, `*.pfx`, `*.kdbx`, `*.gpg`
- files known to hold credentials: `~/.aws`, `~/.azure`, `~/.kube`, `~/.docker`, `~/.config/gh`, `~/.config/gcloud`, `~/.password-store`, `.netrc`, `.git-credentials`, `.npmrc`, `.pypirc`, `.pgpass`, `.my.cnf`, `credentials*`, `.env*` (those have [`devcmd env`](env-sync.md))
- shell and tool histories (`.zsh_history`, `.bash_history`, `.viminfo` …)
- any file that contains a private key (`-----BEGIN … PRIVATE KEY-----`)
- symlinks that lead out of the home directory, and links to folders

`add` refuses these; inside a synced folder they are skipped (shown in `list`). A device also refuses to write such a path when another device sends one. A symlink inside home (e.g. `~/.zshrc` → `~/dotfiles/zshrc`) is followed: the file it points to is synced and updated.

## Sharing

Dotfiles go only to paired devices that allow it, **on both sides**: the device that keeps the store answers only devices it shares `dotfiles` with, and a device only sends its dotfiles to a device it shares them with.

```sh
devcmd allow dotfiles                  # all paired devices
devcmd allow dotfiles --for macbook    # only one
devcmd deny dotfiles                   # stop
```

Allow it only for your own devices: a synced `~/.zshrc` runs on every device that takes part, so a device you share dotfiles with can run code as you on this one. With more than two devices, every device that takes part sees the dotfiles of all others (they share one store). Each time a paired device sends changes, it is noted in the [audit log](security.md#audit-log).

## How it works

The dotfiles are an internal [vault](vault-sync.md): `<data>/devcmd/dotfiles` (`~/.local/share/devcmd/dotfiles` on Linux, `~/Library/Application Support/devcmd/dotfiles` on macOS) holds `paths.txt` (what is synced) and `home/` (the files, as they are below home). One device hosts it as `devcmd/dotfiles.git`; it is not listed in `devcmd repos` and not mirrored. A round on every device copies changed files from home into the store, syncs the store like a vault (commit, merge, push) and writes what changed on other devices back into home – a file only when this device did not change it meanwhile. Files are written atomically and keep their permissions.

`devcmd dotfiles remove` takes the paths out of the store; the files stay where they are on every device. To stop taking part on a device, remove `[dotfiles] remote` from its [configuration](configuration.md).
