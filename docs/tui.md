# TUI

Eine Git-Oberfläche im Terminal – für die Tastatur optimiert, komplett mausbedienbar.

```sh
devcmd                     # im Repository starten
devcmd tui ~/code/projekt
```

## Tabs

| Tab | Inhalt | wichtigste Tasten |
| --- | --- | --- |
| `1` Status | geänderte Dateien (staged / changes / untracked / conflicts) + Diff | `␣` stage/unstage · `a` alles · `c` commit · `A` amend · `d` verwerfen · `e` im Editor öffnen · `s` stash |
| `2` Log | Commit-Graph + Details | `a` alle Branches · `b` Branch hier · `c` checkout · `r` revert · `y` Hash kopieren |
| `3` Branches | lokale & Remote-Branches | `⏎` wechseln · `n` neu · `w` als Worktree · `m` merge · `r` rebase · `D`/`X` löschen |
| `4` Worktrees | alle Worktrees inkl. Status | `⏎` Shell im Worktree öffnen · `n` neu · `D`/`X` entfernen · `p` prune |
| `5` Stash | Stashes + Inhalt | `⏎` apply · `o` pop · `n` neu · `D` drop |
| `6` Devices | dieses Gerät, gepaarte und nahe Geräte, deren Repos | `p` Pairing-Code anzeigen · `j` Code eingeben · `S` Repo teilen · `c` klonen · `u` entkoppeln · `r` neu suchen |
| `7` Sync | Vaults (letzter Sync, Fehler) und offene Konflikte mit Wort-Diff | `c` aktuelle behalten · `o` andere übernehmen · `b` beide behalten · `e`/`⏎` im Editor zusammenführen · `s` jetzt synchronisieren |

Offene Sync-Konflikte zeigt die TUI in jedem Tab oben rechts an (`▲ 2 sync conflicts`, anklickbar). Neue Konflikte erscheinen zusätzlich als Hinweis.

## Globale Tasten

| Taste | Aktion |
| --- | --- |
| `j`/`k`, Pfeile | bewegen |
| `g`/`G` | Anfang/Ende |
| `Tab`, `h`/`l` | Bereich wechseln |
| `J`/`K` | Diff scrollen |
| `f` / `p` / `P` | fetch / pull / push |
| `R` | aktualisieren |
| `?` | Hilfe |
| `q` | beenden |

## Commit-Dialog

- `ctrl+s` (oder `alt+⏎`) committen, `ctrl+a` Amend umschalten, `esc` schließt und behält den Entwurf.
- Die Zeichenanzahl der Betreffzeile wird angezeigt (über 72 rot).
- Ist `commit.gpgsign` aktiv, läuft der Commit im echten Terminal, damit Pinentry funktioniert.

## Maus

Klick auf Tabs, Listeneinträge und die Tasten-Hinweise in der Fußzeile; Doppelklick = `⏎`; das Mausrad scrollt Listen und Diffs; Buttons in Dialogen sind klickbar.

## Server

Läuft kein Hintergrunddienst, betreibt die TUI den Server dieses Geräts, solange sie offen ist.
