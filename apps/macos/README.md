# devcmd for macOS

A native SwiftUI app for devcmd: every device, build, container, port, log, vault, schedule and share in one window – laid out like Xcode, with a source-list sidebar, run and destination controls in the toolbar, tabs with a jump bar and an output area for the commands it runs. It follows the system appearance (light or dark) and accent colour.

It drives the `devcmd` binary (version 0.4 or newer): data comes from `devcmd app <query>` as JSON, actions run the normal devcmd commands, interactive ones (shell, TUI, `docker exec`) open in Terminal.

## Build

```sh
cd apps/macos
swift run                     # start it from the source
scripts/bundle.sh             # build/Devcmd.app (universal, ad-hoc signed)
scripts/bundle.sh --install   # and copy it to /Applications
```

Needs macOS 14 and Xcode (or the Swift toolchain). devcmd is found in your login shell's `PATH` (Homebrew, `~/.cargo/bin`, `~/.local/bin`); another binary can be set in Settings (⌘,).

## Layout

| Area | Contents |
| --- | --- |
| Sidebar | Source list with collapsible sections: devices (dashboard, this device, paired devices), the open project and its tools, services, sync, automation, security; the folder button next to the window controls opens a project (⌘O) |
| Toolbar | Run (⌘R) and Stop (⌘.), the project and the destination device (`--on`), an activity view with the last command's status |
| Tabs | Every opened page stays as a tab with a jump bar (device › group › page) and its actions; ⌘1–⌘6 jump to the main pages |
| Output area | One tab per command with live, coloured output; stop, run again, copy (⇧⌘Y shows and hides it) |
| Product menu | Run ⌘R, Build ⌘B, Test ⌘U, Stop ⌘. on the chosen destination |

## Pages

- **Dashboard** – load, memory, disk, battery, build jobs, containers, dev servers and vaults of every device.
- **Device** – connection, certificate, send files, clipboard both ways, tmux handover, repositories (clone, mirror), unpair, revoke.
- **Project** – Build & Test (`--on` a device, `auto` or `all`, release, watch, split tests, any command, debugging), Benchmarks, Release, Profiling, Dev Container, Handoff.
- **Services** – Docker (engines of other devices, containers, compose, images), Databases (dump, restore, copy), Ports (open, forward, share with a QR code), Logs (follow logs of any device).
- **Sync** – Vaults with conflict resolution, Mirrors, Files & Clipboard (drop files to send them).
- **Automation** – Schedules, Cleanup (moves build output to the Trash).
- **Security** – Sharing per device and project, pairing with a code, revoking, key rotation.

## Development

```sh
DEVCMD_BIN=/path/to/devcmd swift run                    # another devcmd binary
DEVCMD_FIXTURES=dir .build/debug/Devcmd --selftest      # decode saved `devcmd app` JSON (dir/<query>.json)
DEVCMD_FIXTURES=dir .build/debug/Devcmd --snapshot out  # render pages to PNG without a window
```
