# devcmd – Dokumentation

| Thema | Inhalt |
| --- | --- |
| [Installation](installation.md) | Installieren, aktualisieren, Hintergrunddienst, Deinstallation |
| [Geräte & Pairing](pairing.md) | Geräte per Code verknüpfen, Geräte anzeigen, entkoppeln |
| [Sicherheit](security.md) | TLS, Zertifikat-Pinning, SPAKE2-Pairing, Freigaben, Tokens |
| [Git zwischen Geräten](git.md) | `share`, `clone`, `repos`, `devcmd://`-Remotes |
| [Vault-Sync](vault-sync.md) | Obsidian-Vaults und Ordner synchron halten, Konflikte lösen |
| [Remote Builds](remote-builds.md) | Go, Rust und C# auf einem anderen Gerät bauen, testen, starten |
| [Remote Docker & Ports](remote-docker.md) | Docker-Engine und Dienste eines anderen Geräts nutzen |
| [TUI](tui.md) | Die Git-Oberfläche im Terminal: Tabs, Tasten, Maus |
| [Konfiguration](configuration.md) | `config.toml`, Dateien und Ordner, Umgebungsvariablen |
| [Skill für KI-Agenten](agent-skill.md) | `npx skills add bbenouarets/devcmd` |
| [Fehlerbehebung](troubleshooting.md) | Typische Meldungen und was zu tun ist |
| [Entwicklung](development.md) | Aufbau des Codes, Tests, Protokolle |

## Befehlsübersicht

| Befehl | Zweck | Doku |
| --- | --- | --- |
| `devcmd` / `devcmd tui [pfad]` | Git-TUI öffnen | [TUI](tui.md) |
| `devcmd pair [code] [--host H]` | Code anzeigen / mit Code verbinden | [Pairing](pairing.md) |
| `devcmd devices` | dieses Gerät, gepaarte und nahe Geräte | [Pairing](pairing.md) |
| `devcmd unpair <gerät>` | Verknüpfung auf beiden Seiten aufheben | [Pairing](pairing.md) |
| `devcmd share [--to G]` | Repository veröffentlichen | [Git](git.md) |
| `devcmd clone <gerät>/<repo> [dir]` | Repository klonen | [Git](git.md) |
| `devcmd repos [gerät]` | Repositories eines Geräts | [Git](git.md) |
| `devcmd vault add\|list\|sync\|remove\|conflicts\|diff\|resolve` | Vault-Sync | [Vault-Sync](vault-sync.md) |
| `devcmd build\|test\|run [--on G]` | Remote Builds | [Remote Builds](remote-builds.md) |
| `devcmd remote --on G -- <befehl>` | beliebiger Befehl im Projekt dort | [Remote Builds](remote-builds.md) |
| `devcmd builder on\|off\|status\|clean` | Build-Annahme verwalten | [Remote Builds](remote-builds.md) |
| `devcmd docker connect\|disconnect\|status\|proxy` | Remote Docker | [Remote Docker](remote-docker.md) |
| `devcmd compose --on G …` | `docker compose` mit Projektdateien dort | [Remote Docker](remote-docker.md) |
| `devcmd forward [--on G] 5432 8080:80` | Ports eines Geräts als `localhost` | [Remote Docker](remote-docker.md) |
| `devcmd allow\|deny [builds\|docker\|ports]` | Freigaben | [Sicherheit](security.md) |
| `devcmd service status\|install\|uninstall\|run` | Hintergrunddienst | [Installation](installation.md) |

Jeder Befehl hat `--help`.
