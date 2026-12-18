<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/banner-dark.svg">
  <img src="assets/banner-light.svg" alt="devcmd" width="640">
</picture>

**Git, Sync, Builds und Docker zwischen deinen eigenen Geräten – ein Binary, keine Cloud, verschlüsselt.**

[![CI](https://img.shields.io/github/actions/workflow/status/bbenouarets/devcmd/ci.yml?branch=main&style=flat-square&label=CI&logo=githubactions&logoColor=white)](https://github.com/bbenouarets/devcmd/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/github/license/bbenouarets/devcmd?style=flat-square&color=4f46e5)](LICENSE)
[![Rust 2024](https://img.shields.io/badge/Rust-2024-b7410e?style=flat-square&logo=rust&logoColor=white)](https://www.rust-lang.org)
[![Platform](https://img.shields.io/badge/platform-macOS%20%7C%20Linux-334155?style=flat-square&logo=apple&logoColor=white)](docs/installation.md)
[![Encryption](https://img.shields.io/badge/TLS%20%2B%20SPAKE2-pinned-059669?style=flat-square&logo=letsencrypt&logoColor=white)](docs/security.md)
[![Agent Skill](https://img.shields.io/badge/agent%20skill-npx%20skills%20add-22d3ee?style=flat-square&logo=anthropic&logoColor=white)](docs/agent-skill.md)
[![Last commit](https://img.shields.io/github/last-commit/bbenouarets/devcmd?style=flat-square&color=64748b)](https://github.com/bbenouarets/devcmd/commits/main)

[Installation](docs/installation.md) · [Dokumentation](docs/README.md) · [Sicherheit](docs/security.md) · [Agent Skill](docs/agent-skill.md)

</div>

---

devcmd verbindet deine Rechner – etwa MacBook und Linux-Workstation – direkt im lokalen Netz. Jede Installation ist Server **und** Client: Geräte werden einmal per 6-stelligem Code gepaart und bleiben verknüpft, auch wenn sich ihre IP ändert. Ein schlankes Rust-Binary (~5 MB) mit einem kleinen Hintergrunddienst (~5 MB RAM).

## Funktionen

| Funktion | Beschreibung |
| --- | --- |
| 🔗 **Git zwischen Geräten** | Repositories teilen, klonen, pushen – mit festen `devcmd://gerät/repo`-Remotes statt IP-Adressen. [Mehr](docs/git.md) |
| 📝 **Vault-Sync** | Obsidian-Vaults und Ordner auf allen Geräten synchron, mit Historie und automatischer Konfliktlösung. [Mehr](docs/vault-sync.md) |
| 🛠️ **Remote Builds** | Go-, Rust- und C#-Projekte auf einem anderen Gerät bauen, testen, starten – Ausgabe live, Binaries kommen zurück. [Mehr](docs/remote-builds.md) |
| 🐳 **Remote Docker** | Die Docker-Engine eines anderen Geräts als Docker-Kontext nutzen, inkl. `compose` – ohne Docker ins Netz zu öffnen. [Mehr](docs/remote-docker.md) |
| 🔌 **Port-Forwarding** | Dienste eines anderen Geräts als `localhost` erreichen. [Mehr](docs/remote-docker.md#port-forwarding) |
| 🔒 **Verschlüsselt** | TLS mit gepinnten Zertifikaten, Pairing per SPAKE2 – der Code geht nie über das Netz. [Mehr](docs/security.md) |
| 🖥️ **Git-TUI** | Status, Diff, Commit-Editor, Log-Graph, Branches, Worktrees, Stash, Geräte und Sync – Tastatur und Maus. [Mehr](docs/tui.md) |

## Installation

```sh
curl -fsSL https://raw.githubusercontent.com/bbenouarets/devcmd/main/scripts/install.sh | bash
```

Das Skript richtet fehlende Voraussetzungen (git, Rust) ohne `sudo` ein, baut devcmd und legt es in den `PATH`. Aktualisieren: `~/.local/src/devcmd/scripts/update.sh`. Details und Optionen: [Installation](docs/installation.md).

## Schnellstart

```sh
# Gerät A                               # Gerät B
devcmd pair                             devcmd pair 483120
#   Pairing code: 483 120               #   ✓ Paired with gerät-a
```

Danach:

```sh
devcmd share                            # aktuelles Repo veröffentlichen
devcmd clone gerät-a/projekt            # … und auf dem anderen Gerät klonen

devcmd vault add ~/Obsidian/Notizen     # auf beiden Geräten: Vault synchron halten

devcmd build --on workstation -r        # Release-Build dort, Binaries nach .devcmd/out/
devcmd docker connect workstation       # docker --context workstation ps
devcmd forward --on workstation 5432    # Postgres dort als localhost:5432

devcmd                                  # Git-TUI im aktuellen Repository
```

Builds, Docker und Ports teilt ein Gerät erst nach ausdrücklicher Freigabe (`devcmd allow builds|docker|ports`).

## Skill für KI-Agenten

Damit Claude Code, Codex, Cursor & Co. devcmd richtig bedienen:

```sh
npx skills add bbenouarets/devcmd
```

Der Skill erklärt Befehle und Sicherheitsregeln – etwa keine Freigaben ohne Zustimmung und keine Tokens ausgeben. [Mehr](docs/agent-skill.md)

## Dokumentation

| Thema | Inhalt |
| --- | --- |
| [Installation](docs/installation.md) | Installieren, aktualisieren, Hintergrunddienst, Firewall |
| [Geräte & Pairing](docs/pairing.md) | Verknüpfen, anzeigen, entkoppeln |
| [Sicherheit](docs/security.md) | TLS, Pinning, SPAKE2, Freigaben |
| [Git](docs/git.md) · [Vault-Sync](docs/vault-sync.md) | Repositories und Ordner zwischen Geräten |
| [Remote Builds](docs/remote-builds.md) · [Remote Docker](docs/remote-docker.md) | Rechenleistung und Docker anderer Geräte nutzen |
| [TUI](docs/tui.md) · [Konfiguration](docs/configuration.md) | Oberfläche, `config.toml`, Pfade |
| [Fehlerbehebung](docs/troubleshooting.md) · [Entwicklung](docs/development.md) | Hilfe und Mitarbeit |

## Lizenz

[MIT](LICENSE) © Björn Benouarets
