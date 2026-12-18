# Remote debugging

`devcmd debug` runs the project on another device under its debugger, forwards the debugger port to this device and prints the attach configuration – the editor stays here, the program runs there.

```sh
devcmd debug --on workstation                  # detects the language
devcmd debug --on workstation --vscode         # also writes .vscode/launch.json
devcmd debug --on workstation -- server.py --port 8000   # Python/Node: script and arguments
devcmd debug --on workstation --port 2400      # another debugger port
```

```
▶ Go debug on workstation (linux/amd64)
● debugger: 127.0.0.1:2345 → workstation port 2345
  attach: dlv connect 127.0.0.1:2345
  VS Code: “devcmd: workstation” in .vscode/launch.json – start it in Run and Debug
```

The project files are transferred like for [remote builds](remote-builds.md); the program waits for the debugger before it starts. Ctrl-C ends the program and the forwarding.

| Language | Debugger there | Port | Attach from here |
| --- | --- | --- | --- |
| Go | `dlv debug --headless` | 2345 | VS Code (Go), `dlv connect` |
| Python | `debugpy --wait-for-client` (installed into the project's venv when missing) | 5678 | VS Code (Python Debugger) |
| Node.js | `node --inspect-brk` | 9229 | VS Code, `chrome://inspect` |
| Rust, Swift | builds, then `gdbserver` (Linux) or `lldb-server` / `debugserver` (macOS) | 1234 | VS Code (CodeLLDB), `lldb`, `gdb` |
| Java/Kotlin (Gradle) | `gradle run --debug-jvm` | 5005 | VS Code (Java), IntelliJ remote JVM, `jdb` |

Not supported: .NET (the debugger `vsdbg` may not be redistributed) and Xcode projects (debug in Xcode on the Mac). For Maven, the error message shows the JDWP flags to start it via `devcmd remote`.

## Path mapping

The generated configuration maps the project folder here to its workspace on the other device, so breakpoints set in your editor hit. `--vscode` merges it into `.vscode/launch.json` (by name; files with comments are left alone and the configuration is printed instead).

## Requirements

- On the other device: `devcmd allow builds` and `devcmd allow ports` (the debugger port is forwarded through it).
- The debugger installed there: `dlv`, `gdbserver`/`lldb`, a JDK; `debugpy` is installed automatically.
- The debugger only listens on the other device's `127.0.0.1` – nothing is opened to the network.
