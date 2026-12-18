# Roadmap

Ideas for devcmd that are not built yet. Suggestions and pull requests are welcome.

## Next

- **Builds on the least busy device** – `--on auto` picks the build device with the lowest load (CPU, memory, running jobs), using the stats `devcmd status` already reports.
- **Time-limited shares and an audit log** – `devcmd allow shell --for mac --for-time 1h` ends by itself; `devcmd audit` shows which device used the shell, Docker, builds, ports or logs, and when.
- **Project profiles: `devcmd up`** – a `.devcmd.toml` in the project names the ports to forward, the compose stack to start and the logs to open; one command (or one key in the TUI) sets up the whole environment on the device that runs it.

## Builds and tests

- **Tests on push** – `devcmd hooks install` adds a git hook that runs the tests on the build device; the result arrives as a notification and in the TUI's Run tab – a small CI without a server.
- **Shared build cache** – sccache, Go and Gradle caches shared between devices, so switching build devices does not mean building from scratch.
- **Notifications for long builds** – builds and tests that run longer than about 30 seconds report their result on the desktop.

## Working across devices

- **`.env` and secrets in sync** – project `.env` files kept in sync between paired devices, encrypted and only between them – not only once with a handoff.
- **Dotfiles and editor settings** – a ready-made preset for folder sync: shell configuration, VS Code and Zed settings.
- **Stash to another device** – `devcmd stash --to mac`, a lighter handoff for changes you want to park over there.
- **Remote file browser in the TUI** – browse another device's files and fetch what you need, without running `send` on the other side.
- **Images in the clipboard** – `devcmd clip` and clipboard sync carry text only so far; screenshots should travel too.
- **Mirrors to all devices** – one command that mirrors a repository to every paired device.
