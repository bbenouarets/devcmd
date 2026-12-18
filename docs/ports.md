# Dev servers & ports

Which dev servers are running – here or on another device – and how to reach them?

```sh
devcmd ports                    # this device
devcmd ports --on workstation   # another device
devcmd ports --on all           # this and every paired device
devcmd ports --all              # also other programs and system services
```

```
workstation
  PORT   WHAT                  PROJECT          REACH
  5173   Vite (node)           ~/code/web       localhost only → devcmd forward --on workstation 5173
  8000   Django (python3)      ~/code/api       http://192.168.1.22:8000
  5432   docker: db                             localhost only → devcmd forward --on workstation 5432
```

- **What:** the program and what it is, guessed from its command line – Vite, Next.js, Nuxt, Astro, Storybook, Django, Flask, Uvicorn, Rails, Spring, Jupyter, … – and Docker containers with published ports.
- **Project:** the working directory of the process.
- **Reach:** on this device the `localhost` URL. On another device: a direct URL if the server listens on the network, otherwise the [`devcmd forward`](remote-docker.md#port-forwarding) command that makes it `localhost` here.
- **Dev servers only:** by default devcmd shows known dev tools, processes started inside a project folder and Docker containers – not desktop apps, system services or devcmd itself. `--all` shows every listening port.

Looking at another device needs `devcmd allow ports` there (the same share that allows `forward`; `--for <device>` limits it). Processes of other users are listed without program details.

Under the hood: `ss` on Linux, `lsof` on macOS, `docker ps` for containers.
