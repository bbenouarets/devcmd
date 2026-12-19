# Remote builds

Build, test or run the project in the current directory on a paired device – say on the more powerful workstation, or to get native binaries for its operating system. **Go**, **Rust**, **C#**, **Swift**, **Xcode**, **Node.js/Bun**, **Python** and **Java/Kotlin** are supported.

## Enabling a build device

On the device that should build, once:

```sh
devcmd allow builds          # same as: devcmd builder on
devcmd builder status        # toolchains found, workspaces
```

> Builds run code from paired devices as your user. That is why this is off by default.

## Build, test, run

```sh
devcmd build                    # builds on the device that accepts builds
devcmd build --on workstation -r   # release build on a specific device
devcmd test -- -v               # arguments after -- go to the build tool
devcmd test --watch             # again on every save
devcmd test --on all            # on every build device at once (e.g. Linux and macOS)
devcmd run -- --port 8080       # for run they go to the program
devcmd remote --on workstation -- 'make all && ./check.sh'   # any command
```

| Option | Effect |
| --- | --- |
| `--on <device>` | Choose the build device. Without it: the only reachable device that accepts builds and has the toolchain |
| `--on all` | Every device that can run it, in parallel – see below (laptops on battery are left out unless all are) |
| `--on auto` | The least busy device – CPU, memory, running jobs, free disk space, thermal throttling; battery only as a last resort ([more](overview.md#battery-awareness-and---on-auto)) |
| `--split` | `test` only: divide the tests between the devices ([more](dev-tools.md#distributed-test-runs)) |
| `-r`, `--release` | Release build |
| `--lang <lang>` | Force the language: `go`, `rust`, `csharp`, `swift`, `xcode`, `node`, `python`, `java` |
| `-w`, `--watch` | Run again whenever a project file changes (Ctrl-C ends it) |

## Dev servers with hot reload (`devcmd dev`)

```sh
devcmd dev --on workstation              # the project's dev script (package.json: dev, start)
devcmd dev --on workstation -- npx vite  # any command
devcmd dev --on workstation -p 3000      # forward exactly this port
devcmd dev --on workstation -d           # leave it running in the background
devcmd dev ls                            # dev servers the background service keeps
devcmd dev logs [id] [-f]                # their output · devcmd dev attach [id]
devcmd dev stop [id|all]                 # stop one (default: the one of this folder) or all
devcmd dev --here                        # on this machine, kept by the service (memory guard, restarts)
devcmd dev --mem-limit 3G                # restart it above 3 GB (auto, off)
devcmd dev --turbopack                   # Next.js: next dev with Turbopack (much less memory)
```

Which dev server – the first that applies, from the current folder upwards to the repository root:

| Found | Runs there |
| --- | --- |
| `dev = "…"` in [`.devcmd.toml`](dev-tools.md#project-environment-devcmd-up) | That command (in the folder of `.devcmd.toml`); `dev = { command = "…", ports = [3000] }` also fixes the ports. Its `device` is used when `--on` is missing |
| `package.json` with a `dev`, `start` or `serve` script | `<pm> run dev` – the package manager from the lockfile (bun, pnpm, yarn, npm); dependencies are installed the first time and when `package.json` or the lockfile changed |
| `manage.py` (Django) | `manage.py runserver` – with `uv` if it is installed there and there is a `pyproject.toml`, otherwise in a `.venv` with `requirements.txt` (or `pip install -e .`) installed when it changed |
| `Gemfile` and `bin/dev` or `bin/rails` (Rails) | `bundle install` when the Gemfile changed, then `bin/dev` (or `bin/rails server`) |
| `go.mod` | [Air](https://github.com/air-verse/air) – rebuilds and restarts on every change (`air` if installed there, otherwise `go run github.com/air-verse/air@latest`) |

The command devcmd chose is shown at the start (`dev server: pnpm run dev`). Anything else: `devcmd dev --on workstation -- <command>`.

The dev server (Next.js, Vite, Nuxt, Astro, Django, Rails …) runs on the other device, and working with it feels as if it ran here:

- The project is sent once; afterwards every saved change is mirrored within a fraction of a second – new and deleted files included – so the dev server's own file watcher and hot module reload react as usual.
- The ports the dev server opens are forwarded to the **same port** on `localhost` (`http://localhost:3000`), WebSockets included, so HMR works in the browser. If the port is taken here, the next free one (`13000`, …) is used and shown.
- Node.js: dependencies are installed there with the project's package manager the first time and whenever `package.json` or the lockfile changes.
- Ctrl-C stops the dev server there.

### Kept by the background service

When the [background service](installation.md#background-service) runs, `devcmd dev` hands the dev server to it and shows its output (attached): it keeps running when the terminal closes, and **comes back by itself** after the service restarts (`devcmd update`, a reboot, a new login) – on the same local ports, with the same forwardings.

- **Ctrl-C stops it** and forgets it. Closing the terminal (or quitting the TUI) only detaches; `-d` / `--detach` does not attach at all.
- `devcmd dev` again in the same folder (same device and command) attaches to the running one instead of starting a second.
- On resume, changes made in the meantime are sent first, then the dev server starts again there. If the local port it had is taken now, devcmd says so (`localhost:3000 … is taken here – retrying`) and keeps trying instead of moving to another port.
- A device that is away (asleep, other network) is woken once and then retried until it is back; a dev server that ends by itself is restarted (after 2 s, up to a minute when it keeps failing). `devcmd dev ls` shows the state: `running`, `waiting` (device unreachable), `restarting`, `paused` (service not running).
- `devcmd dev --here` runs the dev server on this machine the same way (no sync, no forwarding – it is local): kept by the service, back after restarts, with the memory guard. The project's own `node_modules` are used as they are (no install step). Without the service it runs in the foreground.
- The device that runs a dev server owns it: it runs in its own process group, recorded next to the workspace (`job.json`; `<id>.proc` for `--here`). A service that was killed or updated ends what its predecessor left running when it starts (and before starting a dev server in the same place), so the port is free again – a recorded process whose start time differs (its pid was reused) is left alone. On Linux the dev server also gets SIGTERM when the service dies.
- Sessions live in `<data>/devcmd/dev/` (`<id>.json`, `<id>.state.json` with the local ports, `<id>.log`). Without the service (`DEVCMD_NO_SERVICE=1`, or not installed) `devcmd dev` runs in the foreground as before and ends with the terminal.

The device needs `devcmd allow builds` and `devcmd allow ports`. Files that git ignores (`node_modules`, `.next`, `.env` – see [handoff](handoff.md) for env files) stay on each side.

### Memory guard (Next.js and others)

`next dev` is known for growing memory. devcmd watches the memory of the dev server's whole process tree (every 3 s, on the device that runs it) and restarts it gracefully when it goes above a limit – the session keeps its ports and forwardings, so the browser's HMR connection simply reconnects. `devcmd dev` (attached), the log and `devcmd dev ls` show it (`restarted npm run dev at 3.2 GB (limit 3.0 GB)`, `MEMORY 1.2 GB / 3.0 GB ↻2`); the first restart of a session also sends a notification.

| Setting | Effect |
| --- | --- |
| `--mem-limit 3G` / `512M` | This dev server's limit |
| `--mem-limit auto` | A quarter of the RAM of the device that runs it, 2–8 GB |
| `--mem-limit off` | No guard |
| `[dev] memory_limit = "3G"` in the config | Default for every dev server |
| nothing | `auto` for Next.js apps (`next` in package.json, dev script `next dev`), no guard otherwise |

With a limit, devcmd also sets `NODE_OPTIONS=--max-old-space-size=…` (¾ of the limit) so V8 collects garbage harder before the guard has to step in – not when you set one yourself (in the environment or the command). After a memory restart, `.next/cache/webpack` is removed when it grew past 1 GB (a pure cache). A dev server that is over its limit twice in a row within a minute of starting needs more than that: the guard pauses for it (`(guard paused)` in `devcmd dev ls`) instead of restarting it in a loop – raise the limit.

Turbopack needs much less memory than webpack: `devcmd dev --turbopack` adds `--turbopack` (Next.js 15+) or `--turbo` (13.4–14) to `next dev` – your dev script is not changed. Without it devcmd only shows a tip; from Next.js 16 on Turbopack is the default anyway.

## On all devices at once

```sh
devcmd test --on all
devcmd build --on all -r
devcmd remote --on all -- 'make check'
```

```
▶ Rust test on 2 devices (workstation linux/x86_64, macbook macos/aarch64)
workstation │   $ cargo test
macbook     │   $ cargo test
workstation │ test result: ok. 42 passed; 0 failed
macbook     │ test result: FAILED. 41 passed; 1 failed
…
  ✓ workstation  linux/x86_64     12.4s
  ✗ macbook      macos/aarch64    exit code 101 after 18.9s
```

- **Which devices:** this device (if it has the toolchain) and every paired device that accepts builds and has the toolchain. Devices that are offline, do not accept builds or lack the toolchain are listed as skipped.
- **Output:** live, line by line, with the device name in front; a summary at the end.
- **Exit code:** 0 only if the job succeeded everywhere, otherwise the first failing exit code.
- **Binaries** of `build` land in `.devcmd/out/<device>/` per device.
- Works with `--watch`. `run --on all` is not supported.

## Languages

| Language | Detected by | `build` | `test` | `run` | Binaries |
|---|---|---|---|---|---|
| Go | `go.mod` | `go build ./...` (`-r`: `-trimpath -ldflags=-s -w`) | `go test ./...` | `go run .` | all `main` packages |
| Rust | `Cargo.toml` | `cargo build` (`-r`: `--release`) | `cargo test` | `cargo run` | programs and libraries from `target/<profile>` (also `--target`) |
| C# | `*.csproj`, `*.sln` | `dotnet build` (`-r`: `-c Release`) | `dotnet test` | `dotnet run` | `bin/<configuration>/` per project |
| Swift | `Package.swift` | `swift build` (`-r`: `-c release`) | `swift test` | `swift run` | `.build/<configuration>/` |
| Xcode | `*.xcodeproj`, `*.xcworkspace` | `xcodebuild build` (scheme from the project; `-r`: Release) | `xcodebuild test` | – | `Build/Products/` (apps, frameworks) |
| Node.js / Bun | `package.json` | `install` + `npm run build` (bun, pnpm, yarn by lock file) | `npm test` | `npm start` | `dist/`, `build/` or `out/` |
| Python | `pyproject.toml`, `requirements.txt`, `setup.py` | virtualenv (or `uv`) + install; `python -m build` | `pytest` | `python -m <package>` / `main.py` | `dist/` |
| Java / Kotlin | `build.gradle(.kts)`, `pom.xml` | `gradle build -x test` / `mvn package -DskipTests` (wrappers preferred) | `gradle test` / `mvn test` | `gradle run` / `mvn exec:java` | `build/libs/*.jar`, `target/*.jar` |

The nearest project file above the current directory decides. Dependencies (`node_modules`, `.venv`, `.build`, Gradle caches) stay in the workspace on the build device between builds.

## How it works

- **Transfer:** all files git does not ignore – including unsaved changes, no commit needed. The build device keeps one workspace per device and project; only changed files are sent, so incremental builds stay fast.
- **Output:** live, with colours. The exit code is passed through – `devcmd test` works in scripts like a local call.
- **Result:** after a successful `build` the binaries are in `.devcmd/out/<device>/`, built natively for the build device (e.g. `linux/x86_64`). `.devcmd/` is kept out of git via `.git/info/exclude`.
- **Cancelling:** Ctrl-C stops the job on the other device, including every process it started.
- **Toolchains:** the service finds `go`, `cargo`, `dotnet`, `swift`, `xcodebuild`, `node`/`bun`, `python3`/`uv`, `java`/`gradle`/`mvn` through the login shell's `PATH` and the usual install locations. `devcmd devices` shows platform and toolchains for each device.
- **Notification:** jobs that take longer than 15 seconds end with a desktop notification (success or failure).
- **Asleep?** If the build device does not answer and its MAC address is known, devcmd wakes it with Wake-on-LAN and waits up to a minute ([Network](network.md#wake-on-lan)).
- **Only some devices or projects:** `devcmd allow builds --for macbook`, `devcmd allow builds --project app` – see [Security](security.md#sharing).
- **More:** split tests, compare benchmarks, release builds for every platform, profiling and dev containers – see [Development tools](dev-tools.md).

## Shared build cache

Compiled dependencies and build outputs can be shared between devices, so switching the build device – or building on two of them – does not start from scratch.

```sh
devcmd cache host on --max 30G   # on the device that keeps the cache (default limit 20 GB)
devcmd cache use workstation     # on every other device
devcmd cache                     # status: where, how big, hits and misses
devcmd cache clear               # empty it on this device
devcmd cache use off             # stop using it
```

Every device's background service answers `http://127.0.0.1:9420/cache/…` on this machine only. On the host the requests go to its store (`<data dir>/devcmd/cache`, least recently used entries go first when the limit is reached); on the other devices devcmd forwards them encrypted to the host. If the host is not reachable, a local cache stands in for a minute at a time – a build never fails because of the cache. Build tools use a cache-only credential (`[cache] token`) that opens nothing else.

| Tool | How it is connected |
| --- | --- |
| Rust (sccache) | Builds devcmd runs (`build`, `test`, `run`, `remote` – here and as a build device) get `RUSTC_WRAPPER=sccache` and the cache's address; needs `sccache` (`cargo install sccache`, `brew install sccache`). Your own shell: `eval "$(devcmd cache env)"` |
| Go (1.24+) | Builds devcmd runs get `GOCACHEPROG="devcmd cache goprog"`: a helper that answers Go's cache protocol from a local folder (`<cache dir>/devcmd/go`, entries unused for 5 days go) and looks up misses and uploads new entries in the shared cache. Downloads are checked against their SHA-256. Your own shell: `eval "$(devcmd cache env)"` (or `go env -w GOCACHEPROG=…` with the line it prints) |
| Gradle | `devcmd cache use`/`host` writes `~/.gradle/init.d/devcmd-cache.gradle` with the remote HTTP build cache (push on); builds devcmd runs turn the build cache on, elsewhere use `--build-cache` or `org.gradle.caching=true` |
| Bazel | `devcmd cache env` prints the `--remote_cache=http://…/cache/bazel` line for your `.bazelrc` |

Good to know:

- sccache only finds an entry when the absolute paths match: dependencies from crates.io hit across projects and between devices with the same user name and OS; your own crates hit when the workspace path is the same (remote builds of the same device and project are). Incremental builds (debug builds of your own crates) are not cached by sccache.
- Only devices with the same OS and architecture share compiled Rust code; Gradle's cache entries are portable. Go's cache keys contain the Go version, GOOS/GOARCH and the build flags, so Go shares exactly what fits – also `go test` results (`(cached)`).
- With Go, GOCACHEPROG replaces Go's own cache folder. Without a running devcmd service it works as a plain local cache (one line on stderr says so).
- The sccache server for devcmd builds runs on port 4227, separate from an sccache you use yourself.
- Every paired device can read and write the host's cache, and what it writes ends up in builds of the others – the same trust as for remote builds.
- npm/pnpm/yarn are not connected: their stores are package downloads (not build results), keyed and hard-linked locally, and have no HTTP cache protocol – a registry mirror would be the tool for that. Turborepo/Nx remote caches use their own APIs.

## Cleaning up and turning it off

```sh
devcmd builder clean     # delete the workspaces (all devices' workspaces here)
devcmd clean --remote    # on the client: delete its workspaces on every build device
devcmd builder off       # stop accepting builds (= devcmd deny builds)
```

## Limits

- `run` does not forward input (stdin).
- There is no automatic cross-compilation for your own operating system. The target is the build device's platform, or explicitly `--target` (Rust) or `GOOS`/`GOARCH` via `devcmd remote`.
