# devcmd

Entwickler-Werkzeugkasten in einem einzigen, schlanken Binary (Rust, ~2,7 MB, ~5 MB RAM):

- **LAN-Git-Server** – ein Rechner stellt Repositories im lokalen Netz bereit, alle anderen pushen/pullen ganz normal mit `git`. Keine externe Anbindung nötig.
- **Obsidian-/Ordner-Sync** – Hintergrunddienst hält Vaults auf allen Geräten synchron, löst Konflikte selbst und fragt nur im Zweifel nach.
- **Git-TUI** – Status/Staging mit Diff, Commit-Editor, Log mit Graph, Branches, Worktrees, Stash und Server-Verwaltung. Für die Tastatur optimiert, komplett mausbedienbar.

## Installation

```sh
cargo install --path .
# oder: cargo build --release  →  target/release/devcmd
```

Voraussetzung: `git` im `PATH` (der Server nutzt `git http-backend`).

## LAN-Git-Server

```sh
# Rechner A: Server starten (Token wird beim ersten Start erzeugt)
devcmd serve
#   url      http://192.168.1.22:9420
#   token    5f3e05c4…
#   On other machines:  devcmd login http://192.168.1.22:9420 5f3e05c4…

# Rechner A: aktuelles Projekt veröffentlichen (legt Remote "lan" an und pusht alles)
devcmd share

# Rechner B: Server finden, anmelden, klonen
devcmd discover
devcmd login http://192.168.1.22:9420 <token>
devcmd clone <servername>/<projekt>
```

Danach ist es ganz normales git: `git pull`, `git push`, Branches, Tags …

| Befehl | Zweck |
| --- | --- |
| `devcmd serve [--port N] [--root DIR] [--read-only] [--no-auth] [--no-mdns]` | Server starten |
| `devcmd discover` | devcmd-Server im Netz finden (mDNS) |
| `devcmd login <server> <token>` | Token eines anderen Servers speichern |
| `devcmd token [--regenerate]` | Token des eigenen Servers anzeigen/erneuern |
| `devcmd share [server] [--name N] [--remote R]` | aktuelles Repo veröffentlichen + Remote setzen |
| `devcmd clone <server>/<repo> [dir]` | Repo klonen |
| `devcmd repos [server]` | Repositories eines Servers auflisten |

`<server>` darf ein per mDNS gefundener Name, `host`, `host:port` oder eine URL sein.

**Wie es funktioniert**

- Protokoll: git Smart-HTTP über das offizielle `git http-backend` → volle Kompatibilität (Protokoll v2, Shallow-Clones, große Pushes).
- Repositories werden beim **ersten Push automatisch angelegt** – `git push http://host:9420/neu.git main` genügt.
- Authentifizierung per Token (HTTP Basic Auth). devcmd trägt sich pro Remote als **git credential helper** ein, das Token liegt nur in `~/.config/devcmd/config.toml` (Rechte `0600`), nicht in `.git/config`.
- Server kündigen sich per mDNS (`_devcmd._tcp`) an. Falls `discover` nichts findet: UDP 5353 in der Firewall freigeben oder Host direkt angeben.
- `http://host:9420/` zeigt eine kleine Übersichtsseite, `/api/info` liefert JSON.
- Die Repos liegen standardmäßig unter `~/.local/share/devcmd/repos`.

> Hinweis: Der Datenverkehr ist unverschlüsselt (HTTP) – gedacht für vertrauenswürdige lokale Netze.

## Obsidian-Sync (Vaults auf allen Geräten synchron)

Ein kleiner Hintergrunddienst (~5 MB RAM, im Leerlauf praktisch keine CPU) hält Ordner wie Obsidian-Vaults über alle Rechner synchron – über den devcmd-Server im LAN, ohne Cloud.

```sh
# Rechner A (hält die Vaults, läuft dauerhaft):
devcmd vault add ~/Obsidian/Notizen
devcmd vault install --serve          # Dienst + Git-Server starten automatisch

# Rechner B (und alle weiteren):
devcmd login http://<rechner-a>:9420 <token>     # Token: auf A `devcmd token`
devcmd vault add ~/Obsidian/Notizen --server <rechner-a> --name Notizen
devcmd vault install
```

`vault add` funktioniert mit einem bestehenden Vault genauso wie mit einem leeren Ordner. Ein leerer Ordner wird mit dem Vault vom Server befüllt, ein bestehender wird zusammengeführt. Der Dienst erkennt neu hinzugefügte Vaults automatisch.

**So arbeitet der Dienst**

- Lokale Änderungen werden übernommen, sobald der Vault ein paar Sekunden ruhig ist (nicht mitten im Tippen), spätestens nach einer Minute.
- Änderungen der anderen Geräte werden alle 30 s geholt und eingespielt. Obsidian lädt geänderte Notizen selbst neu.
- Gerätespezifisches wird nicht synchronisiert: `.obsidian/workspace*.json`, Cache, `.trash/`, `.DS_Store` …
- Die Historie aller Änderungen samt Gerätename bleibt erhalten (`git log` im Vault). Damit ist auch nichts unwiederbringlich verloren.

**Konflikte (dieselbe Notiz auf zwei Geräten bearbeitet)**

Automatisch gelöst werden:
- Änderungen an verschiedenen Stellen einer Notiz
- Gleiche Änderung auf beiden Geräten, oder Unterschied nur in Leerzeichen
- Beide Geräte haben nur Zeilen ergänzt (Listen, Daily Notes, Logs): beide Ergänzungen bleiben
- Ein Gerät hat einfach weitergeschrieben (eine Version erweitert die andere)
- Auf einem Gerät gelöscht, auf dem anderen bearbeitet: die Bearbeitung bleibt
- Obsidian-Einstellungen (`.obsidian/`): die neuere Version gewinnt

Was sich nicht sicher entscheiden lässt (z. B. dieselbe Zeile unterschiedlich geändert, oder ein Bild auf beiden Geräten ersetzt), läuft so ab:
- Die Notiz behält eine saubere Version, nie Konfliktmarker.
- Beide Versionen werden in `.devcmd-sync/conflicts/` abgelegt. Dieser Ordner ist für Obsidian unsichtbar und wird mit synchronisiert.
- **Jedes Gerät** zeigt eine Desktop-Benachrichtigung.

```sh
devcmd vault conflicts                 # offene Konflikte aller Vaults
devcmd vault diff <id> [--lines]       # beide Versionen vergleichen (Wort-Diff)
devcmd vault resolve                   # interaktiv: [c] aktuelle · [o] andere · [b] beide · [e] im Editor zusammenführen
devcmd vault resolve <id> --current | --other | --both
```

„Beide behalten“ legt die andere Version als `Notiz (conflict <gerät> <datum>).md` daneben.

| Befehl | Zweck |
| --- | --- |
| `devcmd vault add <pfad> [--server S] [--name N]` | Ordner synchronisieren |
| `devcmd vault list` | Vaults, letzter Sync, Fehler, offene Konflikte |
| `devcmd vault sync [name]` | sofort synchronisieren |
| `devcmd vault daemon [--serve]` | Dienst im Vordergrund (Logs auf stdout) |
| `devcmd vault install [--serve]` / `uninstall` | Dienst als systemd-User-Service / LaunchAgent / Aufgabenplanung |
| `devcmd vault remove <name>` | Sync beenden (Dateien bleiben unangetastet) |

Einstellungen in `~/.config/devcmd/config.toml`:

```toml
[sync]
check_secs = 5     # wie oft lokal nach Änderungen geschaut wird
quiet_secs = 4     # so lange muss der Vault ruhig sein
fetch_secs = 30    # wie oft andere Geräte abgefragt werden
notify = true      # Desktop-Benachrichtigungen
device = "Laptop"  # Gerätename in Historie und Konflikten (Standard: Hostname)
```

Logs des Dienstes: `journalctl --user -u devcmd-sync -f` (Linux) bzw. `~/Library/Logs/devcmd-sync.log` (macOS).

## TUI

```sh
devcmd            # im Repository starten
devcmd tui ~/code/projekt
```

| Tab | Inhalt | wichtigste Tasten |
| --- | --- | --- |
| `1` Status | geänderte Dateien (staged / changes / untracked / conflicts) + Diff | `␣` stage/unstage · `a` alles · `c` commit · `A` amend · `d` verwerfen · `e` im Editor öffnen · `s` stash |
| `2` Log | Commit-Graph + Details | `a` alle Branches · `b` Branch hier · `c` checkout · `r` revert · `y` Hash kopieren |
| `3` Branches | lokale & Remote-Branches | `⏎` wechseln · `n` neu · `w` als Worktree · `m` merge · `r` rebase · `D`/`X` löschen |
| `4` Worktrees | alle Worktrees inkl. Status | `⏎` Shell im Worktree öffnen · `n` neu · `D`/`X` entfernen · `p` prune |
| `5` Stash | Stashes + Inhalt | `⏎` apply · `o` pop · `n` neu · `D` drop |
| `6` Server | eigener Server, gefundene Server, deren Repos, Live-Aktivität | `s` Server starten/stoppen · `S` Repo teilen · `c` klonen · `L` login · `r` neu scannen |
| `7` Sync | synchronisierte Vaults (letzter Sync, Fehler) und offene Konflikte mit Wort-Diff | `c` aktuelle behalten · `o` andere übernehmen · `b` beide behalten · `e`/`⏎` im Editor zusammenführen · `s` jetzt synchronisieren |

Offene Sync-Konflikte zeigt die TUI in jedem Tab oben rechts an (`▲ 2 sync conflicts`, anklickbar). Neue Konflikte erscheinen zusätzlich als Hinweis.

Global: `j/k` bzw. Pfeile, `g/G`, `Tab` oder `h/l` wechselt den Bereich, `J/K` scrollt den Diff, `f` fetch, `p` pull, `P` push, `R` aktualisieren, `?` Hilfe, `q` beenden.

Commit-Dialog: `ctrl+s` (oder `alt+⏎`) committen, `ctrl+a` Amend umschalten, `esc` schließt und behält den Entwurf. Die Zeichenanzahl der Betreffzeile wird angezeigt (>72 rot). Ist `commit.gpgsign` aktiv, läuft der Commit im echten Terminal, damit Pinentry funktioniert.

Maus: Klick auf Tabs, Listeneinträge und die Tasten-Hinweise in der Fußzeile; Doppelklick = `⏎`; Mausrad scrollt Listen und Diffs; Buttons in Dialogen sind klickbar.

## Entwicklung

```sh
cargo test                     # Unit- und Ablauf-Tests (Commit, Branch, Worktree, Stash, Maus)
cargo clippy --all-targets
# Text-Snapshot der TUI für ein Repo, optional mit Tastenfolge:
DEVCMD_SNAPSHOT=/pfad/zum/repo DEVCMD_KEYS="2,3,?" cargo test render_tabs -- --ignored --nocapture
```

Aufbau: `src/server.rs` (HTTP/CGI-Server), `src/discovery.rs` (mDNS), `src/sync/` (Vault-Sync: `mod.rs` Engine & Dienst, `merge.rs` automatische Konfliktlösung, `conflicts.rs` Konflikt-CLI, `service.rs` Autostart), `src/notify.rs`, `src/git.rs` (git-CLI-Wrapper), `src/config.rs`, `src/tui/` (`app.rs` Zustand & Eingaben, `ui.rs` Rendering, `editor.rs`, `highlight.rs`, `theme.rs`).
