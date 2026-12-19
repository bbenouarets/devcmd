# Installation

devcmd runs on **macOS** and **Linux** (x86_64 and arm64). Prebuilt binaries are published with every [release](https://github.com/bbenouarets/devcmd/releases); building from source works too.

## With the install script

```sh
curl -fsSL https://raw.githubusercontent.com/bbenouarets/devcmd/main/scripts/install.sh | bash
```

The script downloads the release binary for your platform, checks its SHA-256 checksum and installs it to `~/.local/bin` (or replaces an existing installation in place). No Rust, no Xcode needed. If there is no binary for your platform, it builds from source instead.

## With Homebrew

```sh
brew tap bbenouarets/devcmd https://github.com/bbenouarets/devcmd
brew install bbenouarets/devcmd/devcmd
```

Update with `brew upgrade devcmd`. The background service always uses the stable Homebrew link, so upgrades do not break it.

## The macOS app

Every release has `Devcmd-macos.zip` attached – the native app with menu bar extra, notifications and widgets ([more](../apps/macos/README.md)). Unpack it and move `Devcmd.app` to `/Applications`, or with Homebrew:

```sh
brew install --cask bbenouarets/devcmd/devcmd-app
```

The app needs the `devcmd` binary (the cask installs it too). If a release was built without a Developer ID certificate, the app is only ad-hoc signed: open it the first time with right-click › Open, or run `xattr -dr com.apple.quarantine /Applications/Devcmd.app`.

## From source

```sh
curl -fsSL https://raw.githubusercontent.com/bbenouarets/devcmd/main/scripts/install.sh | bash -s -- --source
```

Or from your own clone:

```sh
git clone https://github.com/bbenouarets/devcmd.git
cd devcmd
scripts/install.sh
```

For source builds the script

1. **clones** the repository to `~/.local/src/devcmd` when it is not started from a clone,
2. **installs prerequisites** if they are missing: the Xcode Command Line Tools (with git) on macOS, and Rust via rustup on both systems – for your user only, without `sudo`,
3. **builds** devcmd in release mode and installs it to `~/.cargo/bin`. If that directory is not on your `PATH`, it adds it to `~/.zshrc` or `~/.bash_profile`,
4. **restarts the background service** if it is already set up,
5. **installs the [agent skill](agent-skill.md)** to `~/.claude/skills` or `~/.codex/skills` if those directories exist.

| Option | Effect |
| --- | --- |
| `--source` | Build from source instead of downloading the release binary |
| `--no-service` | Leave the background service alone |
| `--no-skill` | Do not install the agent skill |
| `DEVCMD_BIN_DIR=<dir>` | Different target directory for the binary |
| `DEVCMD_VERSION=v0.2.0` | Install a specific release |
| `DEVCMD_SRC=<dir>` | Where to clone (default `~/.local/src/devcmd`) |
| `DEVCMD_REPO`, `DEVCMD_BRANCH` | Different repository or branch |

## By hand

```sh
cargo install --path .
```

`git` must be on the `PATH` – the server uses `git http-backend`.

## Updating

```sh
devcmd update            # this device: latest release, then restart the service
devcmd update --all      # … and every paired device that is online
devcmd update --check    # only show what is available (here and on paired devices)
```

`devcmd update` downloads the release binary for this platform, verifies its SHA-256 checksum and replaces itself atomically. With `--all`, each paired device downloads the latest official release itself and restarts its service – a paired device can trigger an update, but cannot make another device install anything else.

After `--all`, devcmd waits until each updated device answers again (up to 90 seconds) and prints a table: the version each device ran before, the one it runs now and whether its background service is up. A device that did not come back, still runs the old version or whose service is down is listed below the table with what to do there.

`devcmd devices` and `devcmd status` mark paired devices that run another version and say once what to do (`devcmd update --all`, or `devcmd update` here first when another device is newer).

If the macOS app is installed in `/Applications` (and not through Homebrew), `devcmd update` replaces it with the release's app as well. The app itself shows a new version in its dashboard and menu bar and updates with one click (`devcmd update --all`).

- **Homebrew:** `brew upgrade devcmd` (`devcmd update` points there).
- **Source checkout:** `~/.local/src/devcmd/scripts/update.sh` (or `scripts/update.sh` in your clone) runs `git pull`, builds, installs and restarts the service. It takes the same `--no-service` and `--no-skill` options.

> Paired devices should run the same version. After moving to the encrypted version, devices have to be paired once more, see [Security](security.md#upgrading-from-older-versions).

## Background service

On first use devcmd sets up a small service (~5 MB RAM):

| System | Kind | Logs |
| --- | --- | --- |
| Linux | systemd user service `devcmd.service` | `journalctl --user -u devcmd -f` |
| macOS | LaunchAgent `dev.devcmd` | `~/Library/Logs/devcmd.log` |

The service runs this device's server (git, pairing, builds, tunnels), keeps vaults in sync, provides Docker sockets for connected devices and finds paired devices again after an IP change. That makes every installation server **and** client from the start. When the service is not running, the TUI runs the server while it is open; `clone`, `share --to` and `vault add/sync` start a short-lived server when needed.

```sh
devcmd service status      # is it running?
devcmd service install     # set it up, or restart it with the current binary
devcmd service uninstall   # remove it – it is not set up automatically again afterwards
devcmd service run         # run in the foreground (for testing)
```

To never set up the service automatically, set `[service] auto = false` in the [configuration](configuration.md) or `DEVCMD_NO_SERVICE=1`.

## Firewall

Devices on the same network must be able to reach each other:

- **TCP 9420** – devcmd (configurable with `[server] port`)
- **UDP 5353** – mDNS, to find devices automatically

On macOS the system asks after the first start, or after an update, whether devcmd may accept incoming connections – confirm with "Allow".

## Uninstalling

```sh
devcmd service uninstall
rm "$(command -v devcmd)"
# optional: configuration and data (repositories, vault history, build workspaces)
rm -rf ~/.config/devcmd ~/.local/share/devcmd                     # Linux
rm -rf ~/Library/Application\ Support/devcmd ~/.devcmd           # macOS
```

Synced vault folders themselves are left untouched.
