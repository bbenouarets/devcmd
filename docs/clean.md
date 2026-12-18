# Cleaning up

Development builds eat disk space: `target/` folders of Rust projects reach gigabytes, every Node project has its own `node_modules`, and tool caches grow forever. `devcmd clean` finds and removes it – everything it deletes is rebuilt or reinstalled the next time you build.

```sh
devcmd clean ~/code                    # list build output below ~/code, ask, delete
devcmd clean ~/code --older-than 30    # only projects untouched for 30 days (also 4w, 6m)
devcmd clean ~/code --dry-run          # only show
devcmd clean --caches                  # also tool caches
devcmd clean --remote                  # also this device's build workspaces on other devices
devcmd clean ~/code --all --yes        # everything, without asking
```

```
      SIZE     AGE  KIND         FOLDER
    3.1 GB      0d  Rust         devcmd/target
    1.7 GB     41d  Rust         flowkvm/target
    612 MB     95d  Node.js      web/node_modules
    4.9 GB  in 3 folder(s) – rebuilt or reinstalled when needed
```

## Automatically

```sh
devcmd clean --auto on ~/code                    # projects untouched for 30 days
devcmd clean --auto on ~/code --older-than 2w    # another age
devcmd clean --auto off
```

The background service then deletes build output of projects untouched for that long, every 6 hours, and sends a notification with the space it freed. Tool caches only with `--caches`, see below. Several folders: run the command once per folder (`[clean] paths` in the [configuration](configuration.md)).

Independently of that, the service warns once a day when less than **10 GB** of disk space are free and says how much `devcmd clean` could free (`[clean] warn_free_gb`, 0: never). Below that limit it also removes old build workspaces of other devices right away, least recently used first, until enough space is free – not only after their usual age.

## What is removed

Only folders that belong to a recognised project – a `target/` without `Cargo.toml` or `pom.xml` next to it stays.

| Kind | Folders | Recognised by |
| --- | --- | --- |
| Rust | `target/` | `Cargo.toml` |
| Node.js | `node_modules/`, `.next/`, `.nuxt/`, `.turbo/`, `.parcel-cache/`, `.svelte-kit/`, `.angular/` | `package.json` |
| Swift | `.build/` | `Package.swift` |
| .NET | `bin/`, `obj/` | `*.csproj`, `*.fsproj`, `*.vbproj` |
| Gradle / Maven | `build/`, `.gradle/` / `target/` | `build.gradle(.kts)`, `settings.gradle(.kts)` / `pom.xml` |
| Python | virtualenvs (`.venv/`, `venv/`, `env/` with `pyvenv.cfg`), `__pycache__/`, `.pytest_cache/`, `.mypy_cache/`, `.ruff_cache/`, `.tox/` | – |
| Zig, Elixir, Haskell | `zig-cache/`, `zig-out/` · `_build/` · `dist-newstyle/` | `build.zig` · `mix.exs` · `*.cabal` |
| devcmd | `.devcmd/out/` (binaries of remote builds), `.devcmd-xcode/` | – |

The age is the newest change in the project folder (sources, manifests), so `--older-than` keeps everything you are working on. `.git`, hidden folders and large system folders in the home directory (`Library`, `.cache`, …) are not searched, symlinks are never followed.

## Tool caches (`--caches`)

Dependencies and build caches of development tools live outside the projects, mostly in the home directory – often more than all `target/` and `node_modules` folders together. `--caches` lists and clears them; everything is downloaded or rebuilt when needed. Only caches that exist are listed, with their size.

| Area | Caches |
| --- | --- |
| Apple | Xcode DerivedData, device support files (symbols of connected iPhones, watches …), Xcode Previews, simulator caches, simulators whose runtime is gone (`xcrun simctl delete unavailable`), Xcode and SwiftPM caches, CocoaPods, Carthage |
| JavaScript | npm, Yarn (classic and Berry), pnpm store, Bun, Deno, node-gyp headers, Playwright and Puppeteer browsers, Electron downloads |
| Python | pip, uv, Poetry |
| JVM, .NET, Android | Gradle caches and distributions, Maven repository, NuGet packages, Android SDK cache |
| Go, Rust, C/C++ | Go build cache, Go module cache (`go clean -modcache`), Cargo downloads, sources and git checkouts, sccache, ccache, Bazel |
| Other | Homebrew downloads and old versions (`brew cleanup --prune=all`), Composer, JetBrains IDE caches, Docker build cache (`docker builder prune`) and dangling images (`docker image prune`) |

```sh
devcmd clean --auto on --caches   # also clear them whenever the disk runs low
```

With that, the background service clears the tool caches as soon as less than `[clean] warn_free_gb` (10 GB) are free – at most every 6 hours. Without `--caches`, tool caches are never deleted automatically.

## Workspaces on other devices (`--remote`)

Remote builds keep a copy of each project on the build device so that later builds are incremental. `--remote` asks every paired device to delete the workspaces of **this** device (it works even after that device stopped accepting builds) and removes the workspaces of builds this device ran on itself.

On the build device, the background service deletes workspaces automatically once nobody used them for **14 days** – `[build] keep_days` in the [configuration](configuration.md) (0: keep). `devcmd builder clean` there deletes all workspaces at once.
