# Vault-Sync

devcmd hält Ordner – typischerweise Obsidian-Vaults – auf allen gepaarten Geräten synchron. Ohne Cloud, mit vollständiger Historie und automatischer Konfliktlösung.

## Einrichten

```sh
# Gerät A: Vault freigeben
devcmd vault add ~/Obsidian/Notizen

# Gerät B (gepaart): gleicher Name → findet den Vault auf A und tritt bei
devcmd vault add ~/Obsidian/Notizen
```

`vault add` sucht auf den gepaarten Geräten einen Vault mit demselben Namen (Ordnername oder `--name`). Gibt es ihn, tritt das Gerät bei; sonst liegt der Vault auf diesem Gerät.

| Option | Wirkung |
| --- | --- |
| `--name <name>` | Vault-Name (Standard: Ordnername) |
| `--from <gerät>` | Gerät, das den Vault hält (Standard: automatisch gefunden) |

Ein leerer Ordner wird befüllt, ein bestehender zusammengeführt. Der Hintergrunddienst übernimmt neue Vaults automatisch.

## So arbeitet der Dienst

- Lokale Änderungen werden übernommen, sobald der Vault ein paar Sekunden ruhig ist (nicht mitten im Tippen), spätestens nach einer Minute.
- Änderungen der anderen Geräte werden alle 30 Sekunden geholt und eingespielt. Obsidian lädt geänderte Notizen selbst neu.
- Gerätespezifisches wird nicht synchronisiert: `.obsidian/workspace*.json`, Cache, `.trash/`, `.DS_Store` …
- Jede Änderung landet mit Gerätename in der Historie (`git log` im Vault) – nichts geht unwiederbringlich verloren.

## Konflikte

Wird dieselbe Notiz auf zwei Geräten bearbeitet, löst devcmd automatisch:

- Änderungen an verschiedenen Stellen einer Notiz
- gleiche Änderung auf beiden Geräten, oder Unterschied nur in Leerzeichen
- beide Geräte haben nur Zeilen ergänzt (Listen, Daily Notes, Logs): beide Ergänzungen bleiben
- ein Gerät hat einfach weitergeschrieben (eine Version erweitert die andere)
- auf einem Gerät gelöscht, auf dem anderen bearbeitet: die Bearbeitung bleibt
- Obsidian-Einstellungen (`.obsidian/`): die neuere Version gewinnt

Was sich nicht sicher entscheiden lässt (dieselbe Zeile unterschiedlich geändert, ein Bild auf beiden Geräten ersetzt):

- Die Notiz behält eine saubere Version, **nie Konfliktmarker**.
- Beide Versionen werden in `.devcmd-sync/conflicts/` abgelegt (für Obsidian unsichtbar, wird mit synchronisiert).
- Jedes Gerät zeigt eine Desktop-Benachrichtigung; die TUI zeigt `▲ 2 sync conflicts` oben rechts.

```sh
devcmd vault conflicts                 # offene Konflikte aller Vaults
devcmd vault diff <id> [--lines]       # beide Versionen vergleichen (Wort-Diff)
devcmd vault resolve                   # interaktiv: [c] aktuelle · [o] andere · [b] beide · [e] im Editor zusammenführen
devcmd vault resolve <id> --current | --other | --both
```

„Beide behalten" legt die andere Version als `Notiz (conflict <gerät> <datum>).md` daneben.

## Befehle

| Befehl | Zweck |
| --- | --- |
| `devcmd vault add <pfad> [--from G] [--name N]` | Ordner synchronisieren |
| `devcmd vault list` | Vaults, letzter Sync, Fehler, offene Konflikte |
| `devcmd vault sync [name]` | sofort synchronisieren |
| `devcmd vault remove <name>` | Sync beenden (Dateien und Historie bleiben) |
| `devcmd vault conflicts` / `diff` / `resolve` | Konflikte ansehen und lösen |

Zeitintervalle und Benachrichtigungen stehen unter `[sync]` in der [Konfiguration](configuration.md).

## Gefahrlos ausprobieren

```sh
scripts/demo-sync.sh start     # zwei simulierte Geräte (pc, laptop) unter /tmp/devcmd-demo
scripts/demo-sync.sh stop      # beenden
scripts/demo-sync.sh clean     # entfernen
```

Die Demo hat eigene Konfiguration und eigene Dienst-Prozesse. Echte Vaults, `~/.config/devcmd` und der echte Dienst bleiben unberührt.
