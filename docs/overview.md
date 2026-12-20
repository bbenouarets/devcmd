# Overview and everyday use

## Dashboard

```sh
devcmd dashboard            # all devices at a glance
devcmd dashboard --watch    # refreshes every few seconds
devcmd dashboard --web      # as a local web page in the browser
```

```
workstation  linux/x86_64 · devcmd 0.4.0
  CPU  ███░░░░░░░░░   24% ×16   MEM ███░░░░░░░ 12 GB   DISK ████░░░░░░ 530 GB free  ⚡ 100%
  ⚙ 1 build job(s) running for other devices
  🐳 3/4 running  db  redis  api
  📡 :5173 vite  :8000 django
  📝 notes  ● synced 09:12

macbook  macos/aarch64 · devcmd 0.4.0
  CPU  █░░░░░░░░░░░    6% ×10   MEM ████░░░░░░ 9 GB    DISK ██████░░░░ 210 GB free  🔋 64% on battery
  CPU last hour ▁▁▂▂▃▅▇█▇▅▃▂▁▁▁▂▂▁▁▁
  ▲ Only 8 GB free on the disk – devcmd clean ~/code shows what can go
```

Per device: CPU utilisation, memory, disk, battery, running build jobs, containers (if Docker is shared), dev servers (if ports are shared) and the sync state of the vaults. `--web` serves the page on `127.0.0.1` only.

## Load history and warnings

The background service samples CPU, memory and free disk space once a minute and keeps the last hour. The dashboard (terminal and web), the TUI (next to the repositories of a device) and the macOS app show it as a small chart – for paired devices too.

From these samples devcmd derives warnings, shown in the dashboard, the TUI and the app, each with a suggestion:

| Warning | When | Notification |
| --- | --- | --- |
| Low disk space | Less than `[clean] warn_free_gb` free (default 10 GB) | Once a day, with what `devcmd clean` could free |
| CPU at full load | At least 90 % for ten minutes | At most every 6 hours |
| Thermal throttling | The CPU runs slower because it is too hot (macOS) | At most every 6 hours |
| Service not running | This device's background service is stopped | – (`devcmd service start`) |

When the disk runs low, the service also removes the build workspaces other devices left here, least recently used first (not those used within the last hour), until enough space is free again.

## Top processes

```sh
devcmd top                  # this device
devcmd top --on mac         # what causes the load over there
devcmd top --on mac -n 30 -w   # 30 processes, refreshed every 2 seconds
devcmd top -m               # %CPU as the share of the whole device, like a task manager
```

How the numbers compare with a task manager: CPU is measured over the last
second (the service samples once a second). `%CPU` of a process is per core
like `top` – 100 % is one full core, so 20 cores go up to 2000 %; `-m` (`%` in
the Monitor tool) divides by the cores, as GNOME's System Monitor does. The
load average is a queue length, not a share: `load 1.47 (≈ 7 % of 20 cores)`.
Memory counts as used what Linux does not report as available
(`MemTotal − MemAvailable`).

Shows the processes with the highest CPU usage (then memory), with user and command. Another device answers only to paired devices; it needs devcmd 0.5 or newer.

## Scheduled jobs

```sh
devcmd schedule add nightly-tests --every 1d --at 03:00 -- test --on all
devcmd schedule add mirrors --every 6h -- mirror update
devcmd schedule add cleanup --every 1w --dir ~/src -- clean --older-than 14
devcmd schedule list
devcmd schedule run nightly-tests   # now
devcmd schedule log nightly-tests   # output of the last run
devcmd schedule pause nightly-tests # keep it, but skip it (resume: devcmd schedule resume)
devcmd schedule remove cleanup
```

In the TUI, the Sync tab's jobs view (`v`) lists the jobs and mirrors and runs, pauses or removes them.

The background service runs the devcmd command after `--` in the folder (`--dir`, default: the current one). Intervals: `30m`, `6h`, `1d`, `1w` (at least 5 minutes); `--at` fixes the local time for daily and longer intervals. A run that was missed while the device was off is caught up within six hours. Failures arrive as a desktop notification; the output is in `schedule log`. Interactive commands (`shell`, `tui`, `forward` …) cannot be scheduled.

## Battery awareness and `--on auto`

`devcmd status` shows the power source (`⚡` plugged in, `🔋 64%` on battery) and the running build jobs of every device.

- `--on all` (build, test, bench, `test --split` …) leaves out laptops on battery – unless all of them are.
- `--on auto` picks the least busy build device: CPU utilisation, memory, running jobs and the number of cores count; less than 5 GB of free disk space and a thermally throttled CPU (macOS) count against a device; a device on battery is only chosen if nothing else is available.

```sh
devcmd build --on auto
devcmd test --on auto --watch
```

## Handing over terminal sessions

```sh
devcmd session --to macbook                # inside tmux: this session
devcmd session --to macbook --session work # a named session
devcmd session --to macbook --kill         # and end it here
```

The tmux session is rebuilt on the other device: same windows and names, same split layout, each pane in the same folder (below the home folder; others start in the home folder) and with its **scrollback** (`--lines`, default 2000). Then devcmd attaches to it there through [`devcmd shell`](shell.md) – from inside tmux it prints the command instead, to avoid nesting (`--no-attach`: never attach). Running programs are not moved; uncommitted changes in the panes' repositories are pointed out, with [`devcmd handoff`](handoff.md) as the way to take them along.

**zellij:** the layout (tabs, panes, folders) and the focused pane's screen move; open it there with the printed `zellij -s … -n …` command.

The target device needs tmux (or zellij) and has to share the shell (`devcmd allow shell`).
