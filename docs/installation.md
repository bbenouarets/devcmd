# Installation

devcmd runs on **macOS** and **Linux**. It is built from source; the install script sets up everything it needs.

## With the install script

```sh
curl -fsSL https://raw.githubusercontent.com/bbenouarets/devcmd/main/scripts/install.sh | bash
```

Or from your own clone:

```sh
git clone https://github.com/bbenouarets/devcmd.git
cd devcmd
scripts/install.sh
```

The script

1. **clones** the repository to `~/.local/src/devcmd` when it is not started from a clone,
2. **installs prerequisites** if they are missing: the Xcode Command Line Tools (with git) on macOS, and Rust via rustup on both systems – for your user only, without `sudo`,
3. **builds** devcmd in release mode and installs it to `~/.cargo/bin`. If that directory is not on your `PATH`, it adds it to `~/.zshrc` or `~/.bash_profile`,
4. **restarts the background service** if it is already set up,
5. **installs the [agent skill](agent-skill.md)** to `~/.claude/skills` or `~/.codex/skills` if those directories exist.

| Option | Effect |
| --- | --- |
| `--no-service` | Leave the background service alone |
| `--no-skill` | Do not install the agent skill |
| `DEVCMD_BIN_DIR=<dir>` | Different target directory for the binary |
| `DEVCMD_SRC=<dir>` | Where to clone (default `~/.local/src/devcmd`) |
| `DEVCMD_REPO`, `DEVCMD_BRANCH` | Different repository or branch |

## By hand

```sh
cargo install --path .
```

`git` must be on the `PATH` – the server uses `git http-backend`.

## Updating

```sh
~/.local/src/devcmd/scripts/update.sh      # or scripts/update.sh in your own clone
```

`update.sh` runs `git pull`, builds, installs and restarts the background service with the new binary. It takes the same `--no-service` and `--no-skill` options.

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
