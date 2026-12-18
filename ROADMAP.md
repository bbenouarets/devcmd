# Roadmap

Ideas for devcmd that are not built yet. Suggestions and pull requests are welcome.

## Next

- **Time-limited shares and an audit log** – `devcmd allow shell --for mac --for-time 1h` ends by itself; `devcmd audit` shows which device used the shell, Docker, builds, ports or logs, and when.
- **The macOS app in every release** – a macOS CI job builds `Devcmd.app`, signs and notarizes it and attaches it to the release; `brew install --cask devcmd` installs it instead of building it yourself.
- **Warnings** – low disk space, a CPU at full load for a long time, a background service that is not running: devcmd reports it (desktop notification, dashboard, TUI) and suggests what `devcmd clean` can free.
- **Project profiles: `devcmd up`** – a `.devcmd.toml` in the project names the ports to forward, the compose stack to start and the logs to open; one command (or one key in the TUI) sets up the whole environment on the device that runs it.

## Builds and tests

- **Tests on push** – `devcmd hooks install` adds a git hook that runs the tests on the build device; the result arrives as a notification and in the TUI's Run tab – a small CI without a server.
- **Shared build cache** – sccache, Go and Gradle caches shared between devices, so switching build devices does not mean building from scratch.
- **Notifications for long builds** – builds and tests that run longer than about 30 seconds report their result on the desktop.
- **Smarter `--on auto`** – besides CPU utilisation, memory and running jobs, also free disk space and thermal throttling of laptops.
- **Clean build workspaces when space runs low** – the build device removes old workspaces as soon as its disk fills up, not only after a fixed time or with `devcmd clean --remote`.

## macOS app

- **Updates from the app** – the app shows when a new version is out and updates devcmd and itself with one click, on every paired device too.
- **Menu bar extra** – devices and whether they are online, running builds, send the clipboard, open a shell, forward ports – without the main window.
- **Notifications** – finished builds and tests, sync conflicts, a device going offline, as native macOS notifications with actions (open the output, resolve the conflict).
- **Widgets** – load of the devices and running builds on the desktop and in Notification Center.

## Monitoring

- **Load history** – CPU, memory and disk of every device as a small chart over the last hour in the dashboard, the app and the TUI, not only the current value.
- **Top processes of other devices** – `devcmd top --on mac` shows what causes the load over there.

## Reliability

- **Reachability under load** – a device whose service answers slowly (seconds, on a busy machine) counts as offline today; the check should adapt to its response time instead of giving up after a fixed timeout.

## Working across devices

- **`.env` and secrets in sync** – project `.env` files kept in sync between paired devices, encrypted and only between them – not only once with a handoff.
- **Dotfiles and editor settings** – a ready-made preset for folder sync: shell configuration, VS Code and Zed settings.
- **Stash to another device** – `devcmd stash --to mac`, a lighter handoff for changes you want to park over there.
- **Remote file browser in the TUI** – browse another device's files and fetch what you need, without running `send` on the other side.
- **Images in the clipboard** – `devcmd clip` and clipboard sync carry text only so far; screenshots should travel too.
- **Mirrors to all devices** – one command that mirrors a repository to every paired device.
