# Development tools across devices

Tests split between devices, benchmarks compared side by side, release binaries for every platform, profiles with a flamegraph and dev containers on another device. They all use the build devices from [Remote builds](remote-builds.md) – the device has to accept builds (`devcmd allow builds`).

## Project environment: `devcmd up`

A `.devcmd.toml` in the project root describes what the project needs to run – the compose stack, the ports to reach and the logs to watch. One command sets it all up:

```sh
devcmd up --init        # writes a commented .devcmd.toml (ports and services taken from the compose file)
devcmd up               # compose stack up, ports forwarded, logs followed – Ctrl-C ends forwards and logs
devcmd up --on mac      # on another device than the one in the file
devcmd up --no-logs     # start and forward only
devcmd down             # stops the compose stack
```

```toml
device = "workstation"          # where it runs (default: this device)
ports = ["5432", "8080:80"]     # forwarded to localhost here: PORT or LOCAL:REMOTE
logs = ["compose:api", "docker:redis", "unit:nginx"]
dev = "pnpm dev"                # the dev server for devcmd dev (or: dev = { command = "pnpm dev", ports = [3000] })

[compose]
file = "compose.yaml"           # default: docker compose finds it
services = ["db", "api"]        # default: all
```

On another device, the stack runs like `devcmd compose` (the project is sent first, so relative bind mounts work – the device needs `devcmd allow builds`, and `allow ports` for the forwards). `compose:<service>` follows the logs of that compose service; `docker:` and `unit:` work as in [`devcmd logs`](logs.md). Without a device everything runs here and nothing needs forwarding. In the TUI's Run tab, `u` starts `devcmd up` for the open project (`x` stops it).

## Tests on push

```sh
devcmd hooks install --on workstation   # default: --on auto, the least busy build device
devcmd hooks status                     # installed? last result, device, commit
devcmd hooks uninstall
```

`install` adds a git `pre-push` hook to the repository. On every push it starts `devcmd test --on <device>` in the background – the push neither waits for the tests nor fails because of them. The result arrives as a desktop notification; the output is in `.devcmd/hooks/last-test.log`, and the TUI's Run tab shows the last result in its title. The tests run on the working tree as it is at the time of the push (including uncommitted changes, like `devcmd test`). A run still going is not started twice.

An existing `pre-push` hook is kept: devcmd adds a marked block right after its first line and `uninstall` removes only that block. If git uses a hooks folder for all repositories (`core.hooksPath` in the global git config), `install` refuses – `--shared` adds the tests there (then every repository tests on push), or give the repository its own folder with `git config core.hooksPath .git/hooks` (global hooks then no longer run in it).

## Distributed test runs

```sh
devcmd test --split               # every build device takes a part
devcmd test --split --on mac,linux
```

devcmd divides the test suite into units, distributes them by size over the devices and runs the parts in parallel. The output is prefixed with the device name; a summary follows at the end. The exit code is 0 only if every part passed.

| Language | Unit |
| --- | --- |
| Go | package (`./a`, `./b`, …) |
| Rust | workspace member (`-p`), otherwise `--lib`, `--bins`, `--doc` and every `tests/*.rs` |
| Python | test file (`test_*.py`, `*_test.py`) |
| Node.js | test file (`*.test.*`, `*.spec.*`) |
| Java / Kotlin | test class (Gradle `--tests`, Maven `-Dtest`) |
| Swift | test target (`--filter`) |

C# and Xcode cannot be split yet; with only one unit or one device the tests simply run there.

## Benchmark comparison

```sh
devcmd bench                      # the project's benchmarks on every build device
devcmd bench --on mac,linux -- -benchtime=3s
devcmd bench --time --runs 5 -- ./scripts/import.sh big.csv   # wall time of any command
```

```
BENCHMARK          linux            mac
            linux/x86_64    macos/aarch64
parse.Small     812 ns ×1.31       620 ns
parse.Large     1.2 ms ×1.08       1.1 ms
```

The fastest device per row is green; the others show the factor. Detected automatically: Go (`go test -bench`), Rust (`cargo bench`, libtest and criterion), Python (`pytest --benchmark-only`, pytest-benchmark), Node.js (`npm run bench`) and Java (Gradle `jmh`). `--time` measures the command after `--` instead and shows the best and the median run.

## Release builds for every platform

```sh
devcmd release                    # one build device per platform, in parallel
devcmd release --archive          # plus <project>-<os>-<arch>.tar.gz each
devcmd release --out ~/releases/v1.2
```

devcmd picks one device per platform (e.g. `linux/x86_64` and `macos/aarch64`), runs a release build on each at the same time and collects the binaries in `dist/<os>-<arch>/`. With a single platform available it says so.

## Remote profiling

```sh
devcmd profile --on linux                    # run the program there, 30 s
devcmd profile --on mac --seconds 10 -- --port 8080
devcmd profile --on linux -- scripts/load.py # Python/Node: the script
```

| Language | Profiler on the device | Result here |
| --- | --- | --- |
| Rust, Go, Swift | `perf` (Linux), Instruments `xctrace` (macOS) | flamegraph `.svg` (Linux), `.trace` (macOS) |
| Python | `py-spy` if installed, otherwise `cProfile` | flamegraph `.svg`, or `.prof` plus the top functions |
| Node.js | `--cpu-prof` | `.cpuprofile` (Chrome DevTools, VS Code) |

Other languages are not supported yet. The program is built first and stopped after `--seconds` (Ctrl-C ends it earlier). The result lands in `.devcmd/profile/` and is opened (`--no-open`: not). The flamegraph is drawn by devcmd itself – no extra tools here.

## Dev containers on another device

```sh
devcmd devcontainer up --on workstation   # sync the project, build the image, start
devcmd devcontainer shell                  # a shell in the container
devcmd devcontainer shell -- cargo test    # a command in it
devcmd devcontainer sync                   # send changed files again
devcmd devcontainer down
```

`up` reads `.devcontainer/devcontainer.json` (or `.devcontainer.json`, comments allowed), sends the project to the device, pulls `image` or builds `build.dockerfile` there and starts the container with the project mounted at `workspaceFolder`. `containerEnv`, `runArgs`, `forwardPorts` (on `127.0.0.1` of that device – reach them with [`devcmd forward`](remote-docker.md#port-forwarding)) and `onCreateCommand`/`postCreateCommand`/`postStartCommand` are supported. The device has to share both builds and Docker (`devcmd allow builds`, `devcmd allow docker`).

Not supported: `features`, `dockerComposeFile` (use [`devcmd compose`](remote-docker.md)).
