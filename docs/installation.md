# Installation

devcmd läuft auf **macOS** und **Linux**. Es wird aus dem Quellcode gebaut; das Installationsskript richtet alles Nötige ein.

## Mit dem Installationsskript

```sh
curl -fsSL https://raw.githubusercontent.com/bbenouarets/devcmd/main/scripts/install.sh | bash
```

Oder aus einem eigenen Klon:

```sh
git clone https://github.com/bbenouarets/devcmd.git
cd devcmd
scripts/install.sh
```

Das Skript

1. **klont** das Repository nach `~/.local/src/devcmd`, wenn es nicht aus einem Klon gestartet wurde,
2. **installiert Voraussetzungen**, falls sie fehlen: auf macOS die Xcode Command Line Tools (mit git), auf beiden Systemen Rust über rustup – nur für deinen Benutzer, ohne `sudo`,
3. **baut** devcmd im Release-Modus und installiert es nach `~/.cargo/bin`. Fehlt der Ordner im `PATH`, trägt es ihn in `~/.zshrc` bzw. `~/.bash_profile` ein,
4. **startet den Hintergrunddienst neu**, falls er schon eingerichtet ist,
5. **installiert den [Agent-Skill](agent-skill.md)** nach `~/.claude/skills` bzw. `~/.codex/skills`, falls diese Ordner existieren.

| Option | Wirkung |
| --- | --- |
| `--no-service` | Hintergrunddienst nicht anfassen |
| `--no-skill` | Agent-Skill nicht installieren |
| `DEVCMD_BIN_DIR=<ordner>` | anderes Zielverzeichnis für das Binary |
| `DEVCMD_SRC=<ordner>` | wohin geklont wird (Standard `~/.local/src/devcmd`) |
| `DEVCMD_REPO`, `DEVCMD_BRANCH` | anderes Repository bzw. anderer Branch |

## Von Hand

```sh
cargo install --path .
```

Voraussetzung ist `git` im `PATH` – der Server nutzt `git http-backend`.

## Aktualisieren

```sh
~/.local/src/devcmd/scripts/update.sh      # bzw. scripts/update.sh im eigenen Klon
```

`update.sh` macht `git pull`, baut, installiert und startet den Hintergrunddienst mit dem neuen Binary neu. Es akzeptiert dieselben Optionen `--no-service` und `--no-skill`.

> Gepaarte Geräte sollten dieselbe Version nutzen. Nach dem Umstieg auf die verschlüsselte Version müssen Geräte einmal neu gepairt werden, siehe [Sicherheit](security.md#umstieg-von-älteren-versionen).

## Hintergrunddienst

Beim ersten Aufruf richtet devcmd einen kleinen Dienst ein (~5 MB RAM):

| System | Art | Logs |
| --- | --- | --- |
| Linux | systemd-User-Service `devcmd.service` | `journalctl --user -u devcmd -f` |
| macOS | LaunchAgent `dev.devcmd` | `~/Library/Logs/devcmd.log` |

Der Dienst betreibt den Server dieses Geräts (Git, Pairing, Builds, Tunnel), hält Vaults synchron, stellt Docker-Sockets für verbundene Geräte bereit und findet gepaarte Geräte nach einem IP-Wechsel wieder. Damit ist jede Installation von Anfang an Server **und** Client. Läuft der Dienst nicht, übernimmt die TUI den Server, solange sie offen ist; `clone`, `share --to` und `vault add/sync` starten bei Bedarf einen kurzlebigen Server.

```sh
devcmd service status      # läuft er?
devcmd service install     # einrichten bzw. mit aktuellem Binary neu starten
devcmd service uninstall   # entfernen – wird danach nicht automatisch neu eingerichtet
devcmd service run         # im Vordergrund ausführen (zum Testen)
```

Wer den Dienst nie automatisch einrichten lassen will, setzt `[service] auto = false` in der [Konfiguration](configuration.md) oder `DEVCMD_NO_SERVICE=1`.

## Firewall

Geräte im selben Netz müssen sich erreichen können:

- **TCP 9420** – devcmd (konfigurierbar über `[server] port`)
- **UDP 5353** – mDNS, um Geräte automatisch zu finden

Auf macOS fragt das System nach dem ersten Start bzw. nach einem Update, ob devcmd eingehende Verbindungen annehmen darf – mit „Erlauben" bestätigen.

## Deinstallation

```sh
devcmd service uninstall
rm "$(command -v devcmd)"
# optional: Konfiguration und Daten (Repos, Vault-Historie, Build-Arbeitsordner)
rm -rf ~/.config/devcmd ~/.local/share/devcmd                     # Linux
rm -rf ~/Library/Application\ Support/devcmd ~/.devcmd           # macOS
```

Synchronisierte Vault-Ordner selbst bleiben unangetastet.
