# Roadmap

Ideas for devcmd that are not built yet, roughly by value. Suggestions and pull requests are welcome.

## Next

- **Send files and the clipboard** – `devcmd send <file> <device>` like AirDrop between macOS and Linux (lands in Downloads, with a notification); `devcmd clip` or an optional shared clipboard.
- **Sharing per device** – `devcmd allow docker --for macbook` instead of one switch for all paired devices; important as soon as more than two devices are paired.
- **More remote builds**
  - Swift/Xcode on a Mac: build iOS and macOS apps from Linux.
  - Node/Bun, Python, Java/Kotlin (Gradle).
  - `--watch`: build or test on the other device on every save.
  - Desktop notification when a long build finishes.

## Later

- **Outside the LAN** – reach paired devices over Tailscale/WireGuard or fixed addresses (e.g. MacBook in a café → workstation at home): stable addresses per device and finding devices without mDNS. Encryption with pinned certificates is already in place.
- **MCP server** – `devcmd mcp` exposes builds, tests, repositories, devices and Docker as real tools for AI agents, next to the agent skill.
- **Exit codes for `devcmd shell`** – pass the remote command's exit status on.

## Small ideas

- `devcmd wake <device>` – Wake-on-LAN, e.g. automatically before a remote build.
- `devcmd status` – CPU, RAM and disk of all devices, also as a TUI tab.
- Share `.env` files and secrets encrypted between devices.
- Mirror selected repositories to all devices automatically, as a backup.
- Handoff from and to the TUI.
