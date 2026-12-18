# Remote shell

A terminal on another paired device – without SSH, keys or open SSH ports. It runs through devcmd's encrypted connection and only after the device allows it.

## Allowing it

On the device you want to reach, once:

```sh
devcmd allow shell        # take back: devcmd deny shell
```

> A shell can do anything your user can do on that device. Only enable it if all paired devices are your own.

## Using it

```sh
devcmd shell --on workstation                 # interactive login shell
devcmd shell --on workstation -- htop         # one program, full screen
devcmd shell --on workstation -- 'df -h /'    # one command
echo 'uname -a' | devcmd shell --on workstation   # commands from a pipe
```

Without `--on`, devcmd uses the only online device that shares a shell.

- **Real terminal:** a pseudo terminal on the other device – colours, `vim`, `htop`, Ctrl-C and tab completion work. Window size changes are passed on.
- **Your environment:** your login shell there (`$SHELL`, otherwise the one from the user database), started in your home directory with your `TERM` and `LANG`.
- **Pipes:** with input from a pipe, devcmd turns echo off, and without a command it runs `sh -s`, which ends at the end of the input.
- **Exit code:** the exit code of the remote shell or command becomes devcmd's exit code – `devcmd shell --on pc -- 'test -f x'` works in scripts.
- **Ending:** `exit` or Ctrl-D. If the connection drops, the shell on the other side is hung up (SIGHUP), so nothing keeps running unnoticed. For long jobs use `tmux` or `screen` there.

## Limits

- No file transfer inside the shell: use [`devcmd send`](files-clipboard.md), [`devcmd handoff`](handoff.md), git, or a synced folder.
- Unix only (macOS, Linux) on the device that is reached.
