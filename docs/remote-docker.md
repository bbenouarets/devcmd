# Remote Docker & port forwarding

Use another device's Docker engine as if it were local, and reach its services as `localhost`. Docker itself is **not** opened to the network: it keeps listening on its Unix socket only, and everything goes encrypted through devcmd.

## Sharing

On the device with Docker, once:

```sh
devcmd allow docker      # share the Docker engine – equivalent to root access!
devcmd allow ports       # make services on localhost reachable
devcmd allow             # show what is shared
devcmd deny docker       # take it back
```

## Using Docker

On the other device, the Docker CLI is all you need (macOS: `brew install docker`):

```sh
devcmd docker connect workstation      # creates the Docker context "workstation"
docker --context workstation ps
docker context use workstation         # as the default (back: docker context use default)
```

The background service provides a local socket (macOS: `~/.devcmd/run/`, Linux: `$XDG_RUNTIME_DIR/devcmd/`). Every Docker connection goes through devcmd to the other device's engine. `run`, `exec -it`, `attach`, `logs -f`, `build`, `save`/`load` and parallel calls work as they do locally.

```sh
devcmd docker status                   # connected engines and their state
devcmd docker disconnect workstation   # remove context and socket
devcmd docker proxy workstation        # socket in the foreground, without the background service
```

If the context name is already taken, it is called `devcmd-<device>`.

## Compose with project files

```sh
devcmd compose --on workstation up -d
devcmd compose --on workstation logs -f
devcmd compose --on workstation down
```

With plain `docker -v $(pwd):…`, paths refer to the **other** device. `devcmd compose` therefore sends the project folder first (like [remote builds](remote-builds.md), only changed files) and runs `docker compose` there in the workspace. Relative bind mounts such as `./site:/usr/share/nginx/html` then point to the files that were sent.

- The compose project name is the directory name here – so `docker --context workstation compose -p <name> ps` works too.
- Requirements on the other device: `devcmd allow builds` (for the files) and `devcmd allow docker`.
- Ctrl-C on `compose up` stops the containers cleanly.

## Port forwarding

```sh
devcmd forward --on workstation 5432 8080:80
#   ● localhost:5432  →  workstation port 5432
#   ● localhost:8080  →  workstation port 80
```

`LOCAL:REMOTE`, or just `PORT` for both sides. Runs until Ctrl-C.

`forward` only reaches services on the other device's `localhost`, never further into the network. So you can publish container ports there on `127.0.0.1:…` and still use them from here:

```sh
docker --context workstation run -d -p 127.0.0.1:5432:5432 postgres
devcmd forward --on workstation 5432
psql -h localhost
```

### Following dev servers (`--auto`)

```sh
devcmd forward --on workstation --auto
#   + http://localhost:5173  → workstation port 5173 (Vite)
#   + http://localhost:5432  → workstation port 5432 (docker: db)
#   - localhost:5173  (Vite stopped on workstation)
```

`--auto` asks the device every two seconds for its development servers ([`devcmd ports`](ports.md)) and forwards each one as it starts – and stops the forwarding when it ends. Ports given as well (`--auto 6379`) are forwarded all the time. When a port is taken here, the next free one with the same last digits is used (5173 → 15173).

In the [TUI](tui.md), the **Ports** tab forwards a port with `f` and opens it in the browser with `⏎`.

## Error messages

Tunnel errors show up as Docker errors starting with `devcmd:`, such as "does not share Docker", "no Docker engine is running there" or "not paired". See [Troubleshooting](troubleshooting.md).
