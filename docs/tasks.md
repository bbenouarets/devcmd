# Tasks: a task manager for builds and tests

`devcmd tasks` shows which builds, tests, benchmarks, linters, installs and dev servers run on this and every paired device, with the load of everything they started, and how the last ones ended.

```sh
devcmd tasks                    # every device
devcmd tasks --on mac -w        # one device, refreshed every 2 seconds
devcmd tasks --all              # everything that ended lately (up to 60 per device)
devcmd tasks stop 12345         # end a task with everything it started (--on mac: there)
devcmd tasks log 12345          # output of a job devcmd runs or ran
devcmd tasks --json             # for scripts
```

In the TUI: `␣j` (**Tasks**, sidebar group System). `x` stops the selected task (asks first), `a` shows everything that ended, `%` switches CPU per core ⇄ share of the device. The right side shows CPU and memory over time with their peaks, the busiest processes, the command and – for devcmd's own jobs – the output.

## What counts as a task

A known tool with its whole process tree, whoever started it: devcmd, a terminal, an IDE, an agent (*started by*). Recognised are among others cargo, go, dotnet, swift, xcodebuild, npm/pnpm/yarn/bun scripts, next, vite, vitest, jest, playwright, pytest, tsc, eslint, gradle, maven, make, ninja, cmake, bazel, docker build and flutter. What a tool calls belongs to it: `npm run build` with `next build` is one task. The Gradle, Xcode and .NET background helpers are counted with a running client of theirs. Language servers are not tasks. The inside of `docker build` runs in the Docker engine and is not included in its load.

## Status

| Status | Meaning |
| --- | --- |
| running | with live load |
| ok / exit *n* | jobs devcmd runs (`build`, `test`, `run`, `remote`, `bench`, `dev`): the exit code is known |
| stopped | ended with `x` / `devcmd tasks stop`, or the client left |
| ended | not started by devcmd: the system tells the exit code only to the program that started it |

Run a build through devcmd (`devcmd test --on <device>`, also `--on` this device) to get its result and output here.

The background service scans every 10 seconds, every 2 while someone looks or a devcmd job runs; tasks of others that are shorter can be missed. Without the service the command shows what runs right now.

## What other devices may do

Paired devices see the list (the command with values that look like secrets masked). Output and stopping are limited to the device that started the job, or need shell access (`devcmd allow shell`). Dev servers of `devcmd dev` are started again by their session, so end them with `devcmd dev stop`.
