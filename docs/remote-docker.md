# Remote Docker & Port-Forwarding

Nutze die Docker-Engine eines anderen Geräts, als liefe sie lokal, und erreiche dessen Dienste als `localhost`. Docker selbst wird dabei **nicht** ins Netz geöffnet: Es lauscht weiter nur auf seinem Unix-Socket, alles läuft verschlüsselt durch devcmd.

## Freigeben

Auf dem Gerät mit Docker, einmalig:

```sh
devcmd allow docker      # Docker-Engine teilen – entspricht Root-Zugriff!
devcmd allow ports       # Dienste auf localhost erreichbar machen
devcmd allow             # zeigt, was geteilt wird
devcmd deny docker       # zurücknehmen
```

## Docker nutzen

Auf dem anderen Gerät genügt das Docker-CLI (macOS: `brew install docker`):

```sh
devcmd docker connect workstation      # legt den Docker-Kontext "workstation" an
docker --context workstation ps
docker context use workstation         # als Standard (zurück: docker context use default)
```

Der Hintergrunddienst stellt einen lokalen Socket bereit (macOS: `~/.devcmd/run/`, Linux: `$XDG_RUNTIME_DIR/devcmd/`). Jede Docker-Verbindung läuft durch devcmd zur Engine des anderen Geräts. `run`, `exec -it`, `attach`, `logs -f`, `build`, `save`/`load` und parallele Aufrufe funktionieren wie lokal.

```sh
devcmd docker status                   # verbundene Engines und ihr Zustand
devcmd docker disconnect workstation   # Kontext und Socket entfernen
devcmd docker proxy workstation        # Socket im Vordergrund, ohne Hintergrunddienst
```

Ist der Kontextname schon vergeben, heißt er `devcmd-<gerät>`.

## Compose mit Projektdateien

```sh
devcmd compose --on workstation up -d
devcmd compose --on workstation logs -f
devcmd compose --on workstation down
```

Bei reinem `docker -v $(pwd):…` zeigen Pfade auf das **andere** Gerät. `devcmd compose` schickt deshalb erst den Projektordner (wie bei [Remote Builds](remote-builds.md), nur geänderte Dateien) und startet `docker compose` dort im Arbeitsordner. Relative Bind-Mounts wie `./site:/usr/share/nginx/html` zeigen so auf die gesendeten Dateien.

- Der Compose-Projektname entspricht dem Ordnernamen hier – `docker --context workstation compose -p <name> ps` passt also auch.
- Voraussetzung auf dem anderen Gerät: `devcmd allow builds` (für die Dateien) und `devcmd allow docker`.
- Ctrl-C bei `compose up` stoppt die Container sauber.

## Port-Forwarding

```sh
devcmd forward --on workstation 5432 8080:80
#   ● localhost:5432  →  workstation port 5432
#   ● localhost:8080  →  workstation port 80
```

`LOKAL:ENTFERNT` oder nur `PORT` für beide Seiten. Läuft, bis Ctrl-C gedrückt wird.

`forward` reicht nur an Dienste auf `localhost` des anderen Geräts weiter, nie weiter ins Netz. Container-Ports kannst du dort also auf `127.0.0.1:…` veröffentlichen und trotzdem von hier aus nutzen:

```sh
docker --context workstation run -d -p 127.0.0.1:5432:5432 postgres
devcmd forward --on workstation 5432
psql -h localhost
```

## Fehlermeldungen

Tunnel-Fehler erscheinen als Docker-Fehler mit dem Präfix `devcmd:`, etwa „does not share Docker", „no Docker engine is running there" oder „not paired". Siehe [Fehlerbehebung](troubleshooting.md).
