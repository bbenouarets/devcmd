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

## What fills the disk (`devcmd space`)

```sh
devcmd space                 # what takes the space here
devcmd space --on mac        # on another device (read-only)
devcmd space --clean         # delete everything marked safe (asks first)
devcmd space --clean docker-images xcode-archives   # single items by their key
devcmd space --deep          # macOS: also Desktop, Documents, Downloads, other apps' data, Trash
```

```
macbook  disk 471 GB of 494 GB used · 23 GB free · home folder 388 GB

Safe to delete – downloaded or rebuilt when needed (61 GB)
  ✓    21.4 GB  Xcode DerivedData                            xcode-deriveddata
  ✓    14.2 GB  Xcode iOS DeviceSupport (symbols of …)       xcode-ios-devicesupport-…
  ✓     9.8 GB  App caches                                   app-caches
  ✓     6.1 GB  pnpm store                                   pnpm-store
  …
Check first – data you may still need (74 GB)
  !    24.9 GB  Simulator runtime iOS 18.2 (22C150)          simulator-runtime-…
              Xcode downloads it again in Settings › Components, last used 2026-03-02
  !    12.3 GB  Xcode archives                               xcode-archives
  ·     8.0 GB  Ollama models                                ollama-models
  …
Largest folders
     96.1 GB  ~/Library/Developer
     …
```

| Mark | Meaning |
| --- | --- |
| ✓ safe | Tool caches (everything from [`--caches`](#tool-caches---caches)), app caches in `~/Library/Caches` (not Apple's own), logs, iOS software updates, macOS installers, Gradle's JDKs – downloaded or rebuilt when needed. `--clean` deletes them. |
| ! check first | Simulator runtimes and data, Xcode archives, an additional Xcode, Docker images/containers/volumes not in use, Android emulators and system images, Hugging Face models, large files in Downloads. Deleted only when you name them with `--clean <key>`. |
| · only shown | iPhone backups, Ollama and LM Studio models, virtual machines (Parallels, VirtualBox, Colima, Lima, Vagrant, Podman), toolchain versions (rustup, nvm, pyenv, SDKMAN), the Trash – the note says which tool removes them. |

Deleting frees the space at once (nothing goes to the Trash). Sizes are what the files really take on disk; other volumes and symlinks are not followed. On macOS, folders the system guards with a permission prompt are only scanned with `--deep` – never by the background service or for another device. Linux: `~/.cache` is listed as "check first", because people put build folders there too.

The [macOS app](../apps/macos/README.md) shows the same on its **Storage** page.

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
