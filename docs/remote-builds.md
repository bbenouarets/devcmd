# Remote builds

Build, test or run the project in the current directory on a paired device – say on the more powerful workstation, or to get native binaries for its operating system. **Go**, **Rust** and **C#** are supported.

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
devcmd test -- -v               # arguments after -- go to go/cargo/dotnet
devcmd run -- --port 8080       # for run they go to the program
devcmd remote --on workstation -- 'make all && ./check.sh'   # any command
```

| Option | Effect |
| --- | --- |
| `--on <device>` | Choose the build device. Without it: the only reachable device that accepts builds and has the toolchain |
| `-r`, `--release` | Release build |
| `--lang go\|rust\|csharp` | Force the language |

## Languages

| Language | Detected by | `build` | `test` | `run` | Binaries |
|---|---|---|---|---|---|
| Go | `go.mod` | `go build ./...` (`-r`: `-trimpath -ldflags=-s -w`) | `go test ./...` | `go run .` | all `main` packages |
| Rust | `Cargo.toml` | `cargo build` (`-r`: `--release`) | `cargo test` | `cargo run` | programs and libraries from `target/<profile>` (also `--target`) |
| C# | `*.csproj`, `*.sln` | `dotnet build` (`-r`: `-c Release`) | `dotnet test` | `dotnet run` | `bin/<configuration>/` per project |

The nearest project file above the current directory decides.

## How it works

- **Transfer:** all files git does not ignore – including unsaved changes, no commit needed. The build device keeps one workspace per device and project; only changed files are sent, so incremental builds stay fast.
- **Output:** live, with colours. The exit code is passed through – `devcmd test` works in scripts like a local call.
- **Result:** after a successful `build` the binaries are in `.devcmd/out/<device>/`, built natively for the build device (e.g. `linux/x86_64`). `.devcmd/` is kept out of git via `.git/info/exclude`.
- **Cancelling:** Ctrl-C stops the job on the other device, including every process it started.
- **Toolchains:** the service finds `go`, `cargo` and `dotnet` through the login shell's `PATH` and the usual install locations. `devcmd devices` shows platform and toolchains for each device.

## Cleaning up and turning it off

```sh
devcmd builder clean     # delete the workspaces
devcmd builder off       # stop accepting builds (= devcmd deny builds)
```

## Limits

- `run` does not forward input (stdin).
- There is no automatic cross-compilation for your own operating system. The target is the build device's platform, or explicitly `--target` (Rust) or `GOOS`/`GOARCH` via `devcmd remote`.
