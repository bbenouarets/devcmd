# Configuration

## Files and directories

| | Linux | macOS |
| --- | --- | --- |
| Configuration (`config.toml`, `peers.gitconfig`, certificate) | `~/.config/devcmd/` | `~/Library/Application Support/devcmd/` |
| Data (repositories, vault repositories, build workspaces, waiting handoffs) | `~/.local/share/devcmd/` | `~/Library/Application Support/devcmd/` |
| Docker sockets | `$XDG_RUNTIME_DIR/devcmd/` | `~/.devcmd/run/` |
| Service logs | `journalctl --user -u devcmd` | `~/Library/Logs/devcmd.log` |

`config.toml` and `tls-key.der` have mode `0600` – they hold tokens and the private key.

## `config.toml`

devcmd writes the file itself; values can be changed by hand. The service reloads changes automatically.

```toml
[device]
name = "Laptop"    # device name on the network, for peers and in the vault history (default: hostname)

[server]
serve = true       # run the server in the service
port = 9420

[service]
auto = true        # set up the service automatically on first use

[sync]
check_secs = 5     # how often to look for local changes
quiet_secs = 4     # how long the vault has to be quiet
fetch_secs = 30    # how often to ask other devices
notify = true      # desktop notifications

[build]
accept = false     # accept builds from paired devices (devcmd allow builds)

[docker]
accept = false     # share the Docker engine (devcmd allow docker)
connect = []       # connected engines of paired devices (devcmd docker connect)

[ports]
accept = false     # localhost services for paired devices (devcmd allow ports)

[shell]
accept = false     # shells for paired devices (devcmd allow shell)
```

On top of that come `[[peer]]` entries (paired devices with address, tokens and certificate fingerprint `fp`) and `[[vault]]` entries. devcmd manages them through `pair`/`unpair` and `vault add`/`remove`.

## Environment variables

| Variable | Effect |
| --- | --- |
| `DEVCMD_NO_SERVICE=1` | Do not set up the background service automatically |
| `DEVCMD_NO_NOTIFY=1` | No desktop notifications |
| `DEVCMD_DEVICE=<name>` | Override the device name |
| `DEVCMD_RUNTIME_DIR=<dir>` | Directory for Docker sockets |
| `XDG_CONFIG_HOME`, `XDG_DATA_HOME` | Config and data directories (Linux; handy to simulate devices in isolation) |
