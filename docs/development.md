# Entwicklung

## Bauen und prüfen

```sh
cargo build
cargo test                      # Unit- und Ablauf-Tests (Commit, Branch, Worktree, Stash, Maus, Protokolle)
cargo clippy --all-targets      # muss sauber bleiben
```

Text-Snapshot der TUI für ein Repository, optional mit Tastenfolge:

```sh
DEVCMD_SNAPSHOT=/pfad/zum/repo DEVCMD_KEYS="2,3,?" cargo test render_tabs -- --ignored --nocapture
```

## Aufbau

| Modul | Aufgabe |
| --- | --- |
| `src/main.rs` | CLI (clap), Befehle |
| `src/server.rs` | HTTP-Server (tiny_http), `git http-backend` per CGI, `/api/*`, Proxy `/~peer/` |
| `src/tls.rs` | Zertifikat, TLS-Front (tokio-rustls) vor dem Server, Clients mit gepinntem Zertifikat |
| `src/peers.rs` | SPAKE2-Pairing, gepaarte Geräte, `devcmd://`-Remotes, `peers.gitconfig` |
| `src/discovery.rs` | mDNS (`_devcmd._tcp`) |
| `src/build.rs` | Remote Builds: Dateiabgleich, Jobs, Ausgabe-Stream, Artefakte |
| `src/tunnel.rs` | Tunnel für Remote Docker und Port-Forwarding |
| `src/sync/` | Vault-Sync: `mod.rs` Engine & Dienst, `merge.rs` Konfliktlösung, `conflicts.rs` Konflikt-CLI, `service.rs` Hintergrunddienst |
| `src/git.rs` | git-CLI-Wrapper |
| `src/config.rs` | `config.toml` |
| `src/notify.rs` | Desktop-Benachrichtigungen |
| `src/tui/` | TUI: `app.rs` Zustand & Eingaben, `ui.rs` Rendering, `editor.rs`, `highlight.rs`, `theme.rs` |

## Netzwerk

Ein öffentlicher Port (9420) pro Gerät:

```
Gerät B ──TLS──▶ :9420  TLS-Front (tokio-rustls) ──▶ 127.0.0.1:<intern>  tiny_http
                         │ Klartext nur von Loopback/eigener IP, sonst 426
```

- **Pairing:** `POST /api/pair/start` (SPAKE2-Nachricht) → `POST /api/pair/finish` (HMAC-Bestätigung über beide Fingerabdrücke, Tokens).
- **Git:** Smart-HTTP unter `/<repo>.git/…`; lokal unter `/~peer/<slug>/…` weitergeleitet an das Gerät.
- **Builds:** `/api/build/{sync,upload,run,artifacts}`. Abgleich per FNV-Manifest, Ausgabe als Frame-Stream (`u8 art, u32 länge, daten`) mit Heartbeat.
- **Tunnel:** zwei Verbindungen – `POST /api/tunnel/open?kind=docker|tcp&port=N` (Rückkanal) und `POST /api/tunnel/up?id=…` (Hinkanal, `Connection: Upgrade`), mit Half-Close.

## Isoliert testen

Nie die echte Konfiguration, echte Vaults oder `~/.docker` verwenden. Jedes simulierte Gerät bekommt eigene Ordner und einen eigenen Port:

```sh
export DEVCMD_NO_SERVICE=1 DEVCMD_NO_NOTIFY=1 DOCKER_CONFIG=/tmp/t/docker
dev() { local d=$1; shift; XDG_CONFIG_HOME=/tmp/t/$d/cfg XDG_DATA_HOME=/tmp/t/$d/data \
        DEVCMD_DEVICE=$d DEVCMD_RUNTIME_DIR=/run/user/$UID/dt-$d devcmd "$@"; }

mkdir -p /tmp/t/{a,b}/cfg/devcmd
printf '[server]\nport = 19700\n' > /tmp/t/a/cfg/devcmd/config.toml
printf '[server]\nport = 19701\n' > /tmp/t/b/cfg/devcmd/config.toml
dev a service run &  dev b service run &
dev a pair &                       # Code aus der Ausgabe lesen
dev b pair <code> --host 127.0.0.1:19700
```

`DEVCMD_RUNTIME_DIR` kurz halten – Unix-Socket-Pfade sind auf etwa 100 Bytes begrenzt.

## Beiträge

Pull Requests sind willkommen. Bitte vorher `cargo test` und `cargo clippy --all-targets` ausführen.
