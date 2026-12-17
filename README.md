# devcmd

Entwickler-Werkzeugkasten in einem einzigen, schlanken Binary (Rust, ~2,7 MB, ~5 MB RAM):

- **Git zwischen deinen Geräten** – jede Installation ist Server und Client zugleich. Geräte werden einmal per 6-stelligem Code gepaart und bleiben verknüpft, auch wenn sich ihre IP ändert. Keine Cloud, kein externer Server.
- **Remote Builds** – Go-, Rust- und C#-Projekte auf einem gepaarten Gerät bauen, testen oder starten; Ausgabe live, fertige Binaries kommen zurück.
- **Obsidian-/Ordner-Sync** – hält Vaults auf allen Geräten synchron, löst Konflikte selbst und fragt nur im Zweifel nach.
- **Git-TUI** – Status/Staging mit Diff, Commit-Editor, Log mit Graph, Branches, Worktrees, Stash, Geräte und Sync. Für die Tastatur optimiert, komplett mausbedienbar.

## Installation

```sh
# macOS und Linux – klont nach ~/.local/src/devcmd, baut und installiert:
curl -fsSL https://raw.githubusercontent.com/bbenouarets/devcmd/main/scripts/install.sh | bash

# oder aus einem eigenen Klon:
git clone https://github.com/bbenouarets/devcmd.git && cd devcmd
scripts/install.sh
```

Das Skript:
- **Voraussetzungen:** Es richtet ein, was fehlt. Auf macOS sind das die Xcode Command Line Tools mit git, auf beiden Systemen Rust über rustup, nur für deinen Benutzer.
- **Build und Installation:** Es baut devcmd im Release-Modus und installiert es nach `~/.cargo/bin`. Fehlt dieser Ordner im `PATH`, trägt es ihn in `~/.zshrc` bzw. `~/.bash_profile` ein. Danach genügt in jedem neuen Terminal `devcmd`.
- **Hintergrunddienst:** Ist er schon eingerichtet, startet das Skript ihn mit dem neuen Binary neu.
- **Skill für KI-Agenten:** Gibt es `~/.claude` bzw. `~/.codex`, installiert es dort den Skill `devcmd` (siehe unten).

Optionen: `--no-service`, `--no-skill`, `DEVCMD_BIN_DIR=<ordner>` für ein anderes Zielverzeichnis.

**Aktualisieren:** `scripts/update.sh` macht `git pull`, baut, installiert und startet den Dienst neu.

Von Hand geht es auch mit `cargo install --path .`. Voraussetzung ist `git` im `PATH`, denn der Server nutzt `git http-backend`.

### Skill für KI-Agenten

`.claude/skills/devcmd/SKILL.md` erklärt Agenten wie Claude Code die Nutzung von devcmd: Befehle und welche davon interaktiv sind, Sicherheitsregeln (kein `builder on` ohne Zustimmung, Tokens nicht ausgeben) und isoliertes Testen. In diesem Repository gilt der Skill automatisch. `scripts/install.sh` installiert ihn zusätzlich global, damit er in allen Projekten verfügbar ist.

## Schnellstart

```sh
# Gerät A
devcmd pair                      # zeigt einen Code, z. B. 483 120

# Gerät B
devcmd pair 483120               # fertig – beide Geräte sind dauerhaft verknüpft
```

Beim ersten Aufruf richtet devcmd einen kleinen **Hintergrunddienst** ein (systemd-User-Service / LaunchAgent / Aufgabenplanung, ~5 MB RAM). Er betreibt den Git-Server dieses Geräts, hält die Vaults synchron und findet gepaarte Geräte im Netz wieder. Damit ist jede Installation von Anfang an Server **und** Client. Läuft der Dienst nicht, übernimmt die TUI den Server, solange sie offen ist.

## Repositories zwischen Geräten

```sh
# auf Gerät A, im Projekt: veröffentlichen (legt Remote "lan" an und pusht alles)
devcmd share

# auf Gerät B
devcmd repos a                   # Repositories von Gerät A
devcmd clone a/projekt
```

Danach ist es ganz normales git: `git pull`, `git push`, Branches, Tags … `devcmd share --to <gerät>` legt ein Repo stattdessen auf einem anderen gepaarten Gerät ab.

| Befehl | Zweck |
| --- | --- |
| `devcmd pair` / `devcmd pair <code> [--host H]` | Code anzeigen / mit dem Gerät verbinden, das den Code zeigt |
| `devcmd devices` | dieses Gerät, gepaarte Geräte (online?), Geräte in der Nähe |
| `devcmd unpair <gerät>` | Verknüpfung auf beiden Seiten aufheben |
| `devcmd share [--to G] [--name N] [--remote R]` | aktuelles Repo veröffentlichen + Remote setzen |
| `devcmd clone <gerät>/<repo> [dir]` | Repo klonen |
| `devcmd repos [gerät]` | Repositories eines Geräts |
| `devcmd service status \| install \| uninstall \| run` | Hintergrunddienst |

**Wie es funktioniert**

- **Pairing:** Der Code gilt 5 Minuten und nur für ein Gerät. Nach 5 falschen Eingaben verfällt er. Beim Pairing gibt jedes Gerät dem anderen ein eigenes Token. `unpair` entzieht genau dieses wieder.
- **Feste Verknüpfung:** Remotes zeigen auf `devcmd://<gerät>/<repo>.git` statt auf eine IP. Der Dienst findet gepaarte Geräte per mDNS (`_devcmd._tcp`, mit Geräte-ID) und trägt ihre aktuelle Adresse in `~/.config/devcmd/peers.gitconfig` ein. Diese Datei binden die verknüpften Repos per `include.path` ein. Ändert sich die IP, läuft `git pull` einfach weiter.
- Protokoll: git Smart-HTTP über das offizielle `git http-backend` → volle Kompatibilität (Protokoll v2, Shallow-Clones, große Pushes). Repositories werden beim ersten Push automatisch angelegt.
- Tokens liegen nur in `~/.config/devcmd/config.toml` (Rechte `0600`), nie in `.git/config`. git bekommt sie über devcmd als Credential-Helper.
- Die Repos eines Geräts liegen unter `~/.local/share/devcmd/repos`.
- Falls Geräte sich nicht finden: UDP 5353 (mDNS) und TCP 9420 in der Firewall freigeben, oder beim Pairing `--host <ip>` angeben.

> Hinweis: Der Datenverkehr ist unverschlüsselt (HTTP) – gedacht für vertrauenswürdige lokale Netze.

## Obsidian-Sync (Vaults auf allen Geräten synchron)

Der Hintergrunddienst hält Ordner wie Obsidian-Vaults über alle gepaarten Geräte synchron, ohne Cloud.

```sh
# Gerät A: Vault freigeben
devcmd vault add ~/Obsidian/Notizen

# Gerät B (gepaart): gleicher Name → findet den Vault auf A und tritt bei
devcmd vault add ~/Obsidian/Notizen
```

`vault add` sucht auf den gepaarten Geräten nach einem Vault mit demselben Namen (Ordnername oder `--name`). Gibt es ihn, tritt das Gerät bei, sonst liegt der Vault auf diesem Gerät. Mit `--from <gerät>` legst du die Quelle fest. Ein leerer Ordner wird befüllt, ein bestehender zusammengeführt. Der Dienst übernimmt neue Vaults automatisch.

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
| `devcmd vault add <pfad> [--from G] [--name N]` | Ordner synchronisieren |
| `devcmd vault list` | Vaults, letzter Sync, Fehler, offene Konflikte |
| `devcmd vault sync [name]` | sofort synchronisieren |
| `devcmd vault remove <name>` | Sync beenden (Dateien bleiben unangetastet) |

Einstellungen in `~/.config/devcmd/config.toml`:

```toml
[sync]
check_secs = 5     # wie oft lokal nach Änderungen geschaut wird
quiet_secs = 4     # so lange muss der Vault ruhig sein
fetch_secs = 30    # wie oft andere Geräte abgefragt werden
notify = true      # Desktop-Benachrichtigungen

[device]
name = "Laptop"    # Gerätename im Netz, bei Peers und in der Historie (Standard: Hostname)

[service]
auto = true        # Dienst beim ersten Aufruf automatisch einrichten

[build]
accept = false     # Builds gepaarter Geräte annehmen (devcmd builder on)

[server]
serve = true       # Git-Server im Dienst (Standard)
port = 9420
```

**Gefahrlos ausprobieren:** `scripts/demo-sync.sh start` simuliert zwei Geräte (`pc` und `laptop`) unter `/tmp/devcmd-demo`, paart sie per Code und synchronisiert einen Beispiel-Vault. Die Demo hat eine eigene Config und eigene Dienst-Prozesse. Deine echten Vaults, `~/.config/devcmd` und der echte Hintergrunddienst bleiben unberührt. Mit `scripts/demo-sync.sh stop` bzw. `clean` beendest bzw. entfernst du die Demo.

Logs des Dienstes: `journalctl --user -u devcmd -f` (Linux) bzw. `~/Library/Logs/devcmd.log` (macOS). Abschalten: `devcmd service uninstall` (devcmd richtet ihn danach nicht erneut ein).

## Remote Builds (Go, Rust, C#)

Baue, teste oder starte das Projekt im aktuellen Ordner auf einem gepaarten Gerät – etwa auf dem stärkeren Linux-Rechner, oder um native Binaries für dessen Betriebssystem zu bekommen.

```sh
# Auf dem Build-Gerät, einmalig (Opt-in – es führt Code der gepaarten Geräte aus):
devcmd builder on

# Im Projekt, auf einem anderen gepaarten Gerät:
devcmd build                    # baut auf dem Gerät, das Builds annimmt
devcmd build --on linux -r      # Release-Build auf einem bestimmten Gerät
devcmd test -- -v               # Argumente nach -- gehen an go/cargo/dotnet
devcmd run -- --port 8080       # bei run gehen sie an das Programm
devcmd remote --on linux -- 'make all && ./check.sh'   # beliebiger Befehl
```

| Sprache | erkannt an | `build` | `test` | `run` | Binaries |
|---|---|---|---|---|---|
| Go | `go.mod` | `go build ./...` (`-r`: `-trimpath -ldflags=-s -w`) | `go test ./...` | `go run .` | alle `main`-Pakete |
| Rust | `Cargo.toml` | `cargo build` (`-r`: `--release`) | `cargo test` | `cargo run` | Programme und Bibliotheken aus `target/<profil>` (auch `--target`) |
| C# | `*.csproj`, `*.sln` | `dotnet build` (`-r`: `-c Release`) | `dotnet test` | `dotnet run` | `bin/<Konfiguration>/` je Projekt |

- **Was übertragen wird:** alle Dateien, die git nicht ignoriert (auch ungespeicherte Änderungen, ohne Commit). Das Build-Gerät hält pro Gerät und Projekt einen Arbeitsordner, daher wandern nur geänderte Dateien und inkrementelle Builds bleiben schnell.
- **Ergebnis:** Die Ausgabe erscheint live mit Farben. Nach einem erfolgreichen `build` liegen die Binaries in `.devcmd/out/<gerät>/`. Sie sind nativ für das Build-Gerät gebaut (z. B. `linux/x86_64`). `.devcmd/` wird über `.git/info/exclude` aus git herausgehalten. Der Exit-Code wird übernommen.
- **Abbrechen:** Ctrl-C beendet den Build auf dem anderen Gerät mitsamt allen gestarteten Prozessen.
- **Toolchains:** Der Dienst findet `go`, `cargo` und `dotnet` über den PATH der Login-Shell und die üblichen Installationsorte. `devcmd builder status` zeigt, was gefunden wurde, und `devcmd devices` zeigt für jedes Gerät Plattform und Toolchains.
- **Aufräumen:** `devcmd builder clean` löscht die Arbeitsordner, `devcmd builder off` beendet die Annahme von Builds.
- **Grenzen:** `run` leitet keine Eingaben (stdin) weiter. Eine Cross-Compilation für das eigene OS findet nicht automatisch statt; das Ziel ist die Plattform des Build-Geräts oder ein explizites `--target`/`GOOS` über `remote`.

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
| `6` Devices | dieses Gerät, gepaarte Geräte und Geräte in der Nähe, deren Repos | `p` Pairing-Code anzeigen · `j` Code eingeben · `S` Repo teilen · `c` klonen · `u` entkoppeln · `r` neu suchen |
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

Aufbau: `src/server.rs` (HTTP/CGI-Server), `src/discovery.rs` (mDNS), `src/peers.rs` (Pairing, gepaarte Geräte, `devcmd://`-Remotes), `src/build.rs` (Remote Builds), `src/sync/` (Vault-Sync: `mod.rs` Engine & Dienst, `merge.rs` automatische Konfliktlösung, `conflicts.rs` Konflikt-CLI, `service.rs` Hintergrunddienst), `src/notify.rs`, `src/git.rs` (git-CLI-Wrapper), `src/config.rs`, `src/tui/` (`app.rs` Zustand & Eingaben, `ui.rs` Rendering, `editor.rs`, `highlight.rs`, `theme.rs`).
