# Konfiguration

## Dateien und Ordner

| | Linux | macOS |
| --- | --- | --- |
| Konfiguration (`config.toml`, `peers.gitconfig`, Zertifikat) | `~/.config/devcmd/` | `~/Library/Application Support/devcmd/` |
| Daten (Repositories, Vault-Repos, Build-Arbeitsordner) | `~/.local/share/devcmd/` | `~/Library/Application Support/devcmd/` |
| Docker-Sockets | `$XDG_RUNTIME_DIR/devcmd/` | `~/.devcmd/run/` |
| Logs des Dienstes | `journalctl --user -u devcmd` | `~/Library/Logs/devcmd.log` |

`config.toml` und `tls-key.der` haben Rechte `0600` – sie enthalten Tokens bzw. den privaten Schlüssel.

## `config.toml`

devcmd schreibt die Datei selbst; Werte lassen sich von Hand ändern. Der Dienst lädt Änderungen automatisch.

```toml
[device]
name = "Laptop"    # Gerätename im Netz, bei Peers und in der Vault-Historie (Standard: Hostname)

[server]
serve = true       # Server im Dienst betreiben
port = 9420

[service]
auto = true        # Dienst beim ersten Aufruf automatisch einrichten

[sync]
check_secs = 5     # wie oft lokal nach Änderungen geschaut wird
quiet_secs = 4     # so lange muss der Vault ruhig sein
fetch_secs = 30    # wie oft andere Geräte abgefragt werden
notify = true      # Desktop-Benachrichtigungen

[build]
accept = false     # Builds gepaarter Geräte annehmen (devcmd allow builds)

[docker]
accept = false     # Docker-Engine teilen (devcmd allow docker)
connect = []       # verbundene Engines gepaarter Geräte (devcmd docker connect)

[ports]
accept = false     # localhost-Dienste für gepaarte Geräte (devcmd allow ports)
```

Dazu kommen `[[peer]]`-Einträge (gepaarte Geräte mit Adresse, Tokens und Zertifikat-Fingerabdruck `fp`) und `[[vault]]`-Einträge. Diese verwaltet devcmd über `pair`/`unpair` bzw. `vault add`/`remove`.

## Umgebungsvariablen

| Variable | Wirkung |
| --- | --- |
| `DEVCMD_NO_SERVICE=1` | Hintergrunddienst nicht automatisch einrichten |
| `DEVCMD_NO_NOTIFY=1` | keine Desktop-Benachrichtigungen |
| `DEVCMD_DEVICE=<name>` | Gerätename überschreiben |
| `DEVCMD_RUNTIME_DIR=<ordner>` | Ordner für Docker-Sockets |
| `XDG_CONFIG_HOME`, `XDG_DATA_HOME` | Config- und Datenordner (Linux; nützlich, um Geräte isoliert zu simulieren) |
