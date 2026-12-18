# Logs of other devices

`devcmd logs` reads logs of this or a paired device: the devcmd service, Docker containers and user services – without SSH.

```sh
devcmd logs                              # this device's devcmd service
devcmd logs --on workstation --list      # what can be read there
devcmd logs --on workstation docker:db   # a container (or just: db)
devcmd logs --on workstation unit:myapp -f   # a systemd user service, follow
devcmd logs -n 500 docker:web            # last 500 lines (default 100)
```

| Source | Reads | Platforms |
| --- | --- | --- |
| `devcmd` (default) | the devcmd background service | Linux: `journalctl --user -u devcmd`, macOS: `~/Library/Logs/devcmd.log` |
| `docker:<name>` or `<name>` | `docker logs` of a container | all with Docker |
| `unit:<name>` | `journalctl --user -u <name>` | Linux |

`-f` keeps printing new lines until Ctrl-C; the process on the other device ends as soon as you stop reading.

## Sharing

Reading logs of another device needs the `logs` share there – it is **off** by default:

```sh
devcmd allow logs                   # on the device whose logs you want to read
devcmd allow logs --for macbook     # only for one device
```

Logs may contain secrets (tokens in URLs, connection strings). Only names made of letters, digits and `_ . @ -` are accepted; no shell is involved.

In the [TUI](tui.md), the **Docker** tab shows the logs of every container – also on devices whose engine you connected with `devcmd docker connect`.
