# Data and services

## Moving Docker images

```sh
devcmd image push myapp:dev --to mac       # from here to the Mac
devcmd image pull postgres:17 --from linux # from there to here
```

The image goes straight from one Docker engine to the other (`docker save | docker load`) with a progress display – no registry. The other device has to share Docker (`devcmd allow docker`). In the [TUI](tui.md#docker-tool): Docker tool, Images, `s`.

Volumes go as tar.gz through this device: `devcmd docker volume backup <volume> --on <device>` and `restore` ([more](remote-docker.md#managing-engines)).

## Database snapshots

```sh
devcmd db dump db                          # container "db" here → db-<time>.sql
devcmd db dump linux:db -o prod-copy.sql   # container on another device
devcmd db restore mac:db prod-copy.sql
devcmd db copy linux:db mac:db --db shop   # one database from one device to another
```

devcmd recognises **Postgres**, **MySQL/MariaDB** and **MongoDB** by the container image and uses the tools inside the container (`pg_dump`/`psql`, `mysqldump`/`mysql`, `mongodump`/`mongorestore`) with the credentials from its environment (`POSTGRES_USER`, `MYSQL_ROOT_PASSWORD`, …). Without `--db` all databases are included. `restore` and `copy` ask before overwriting (`-y`: don't ask). Containers on other devices need the Docker share there.

## Sharing a port with a QR code

```sh
devcmd expose 5173                 # Vite dev server, reachable in the LAN for 30 minutes
devcmd expose 8080 --minutes 5 --path /admin
```

```
  █▀▀▀▀▀█ ▄▀▄▄ █▀▀▀▀▀█
  █ ███ █ ▀█▄▀ █ ███ █
  …
● http://192.168.1.20:5173/ → localhost:5173
  reachable by everyone in this network for 30 min – Ctrl-C ends it earlier.
```

Scan the QR code with the phone. Many dev servers check the `Host` header – Vite needs `server.allowedHosts`, Django `ALLOWED_HOSTS`.

The dev server keeps listening on `localhost` only; devcmd forwards the port on the LAN address for the given time (if the port is taken there, port + 10000). Everyone in the network can reach it during that time – use it for testing on your phone, not for anything secret.
