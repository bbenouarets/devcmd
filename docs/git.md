# Git zwischen Geräten

Jede devcmd-Installation ist ein Git-Server. Repositories wandern direkt von Gerät zu Gerät – verschlüsselt, ohne GitHub dazwischen.

## Repository veröffentlichen

```sh
cd ~/code/projekt
devcmd share
#   ✓ Remote 'lan' → http://127.0.0.1:9420/projekt.git
#     Other devices:  devcmd clone laptop/projekt
```

`share` legt das Repository auf diesem Gerät an, setzt den Remote `lan` und pusht alle Branches und Tags.

| Option | Wirkung |
| --- | --- |
| `--to <gerät>` | Repository stattdessen auf einem gepaarten Gerät ablegen (Remote zeigt auf `devcmd://<gerät>/…`) |
| `--name <name>` | anderer Repository-Name (Standard: Ordnername) |
| `--remote <name>` | anderer Remote-Name (Standard: `lan`) |

## Repositories finden und klonen

```sh
devcmd repos                 # Repositories dieses Geräts
devcmd repos workstation     # Repositories eines gepaarten Geräts
devcmd clone workstation/projekt [ordner]
```

Danach ist es ganz normales Git: `git pull`, `git push`, Branches, Tags, Shallow-Clones. Repositories werden beim ersten Push automatisch angelegt.

## `devcmd://`-Remotes

Remotes auf anderen Geräten sehen so aus:

```
origin  devcmd://workstation/projekt.git
```

Verknüpfte Repositories binden per `include.path` die Datei `peers.gitconfig` aus dem Config-Ordner ein. Sie enthält für jedes gepaarte Gerät eine `insteadOf`-Regel auf den lokalen devcmd-Dienst und einen Credential-Helper:

```
devcmd://workstation/  →  http://127.0.0.1:9420/~peer/workstation/
```

Der lokale Dienst reicht die Anfrage über die gepinnte TLS-Verbindung an das Gerät weiter ([warum](security.md#git-über-den-lokalen-dienst)). Ändert sich die IP des Geräts, aktualisiert devcmd nur seine Konfiguration – Remotes bleiben gleich.

> Ersetze `devcmd://`-URLs nicht durch IP-Adressen: Dann fehlen Verschlüsselung, Token und automatische Adressanpassung.

## Technik

- Protokoll: Git Smart-HTTP über das offizielle `git http-backend` – volle Kompatibilität (Protokoll v2, Shallow-Clones, große Pushes).
- Ablage: `~/.local/share/devcmd/repos` (Linux) bzw. `~/Library/Application Support/devcmd/repos` (macOS).
- Läuft kein Hintergrunddienst, starten `clone` und `share --to` für die Dauer des Befehls einen kurzlebigen Server; für späteres `git pull`/`push` muss der Dienst oder die TUI laufen.
