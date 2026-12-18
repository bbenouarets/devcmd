# Skill für KI-Agenten

devcmd bringt einen [Agent Skill](https://agentskills.io) mit: [`skills/devcmd/SKILL.md`](../skills/devcmd/SKILL.md). Er erklärt Agenten wie Claude Code, Codex, Cursor oder OpenCode, wie sie devcmd nutzen – und was sie nicht tun sollen.

## Installieren

```sh
npx skills add bbenouarets/devcmd
```

| Variante | Befehl |
| --- | --- |
| global für alle Projekte | `npx skills add bbenouarets/devcmd -g` |
| für bestimmte Agenten | `npx skills add bbenouarets/devcmd -a claude-code -a codex` |
| ohne Rückfragen | `npx skills add bbenouarets/devcmd -g -y` |
| aktualisieren | `npx skills update devcmd` |
| entfernen | `npx skills remove devcmd` |

Alternativ installiert `scripts/install.sh` den Skill nach `~/.claude/skills` bzw. `~/.codex/skills`, falls diese Ordner existieren. In diesem Repository gilt er über `.claude/skills/devcmd` automatisch.

## Inhalt

- **Befehle** für Pairing, Git, Vault-Sync, Remote Builds, Remote Docker und Port-Forwarding – mit den Hinweisen, welche davon interaktiv sind oder dauerhaft laufen.
- **Regeln:** keine TUI starten, `pair` im Hintergrund ausführen, Konflikte nur mit Flags lösen, **keine Freigaben** (`allow builds|docker|ports`) ohne Zustimmung, Tokens nie ausgeben, bei Zertifikatswarnungen nachfragen.
- **Fehlerbehebung** und Dateipfade.
- **Entwicklung an devcmd selbst:** isoliertes Testen mit eigenen Config-Ordnern, ohne echte Vaults oder `~/.docker` anzufassen.
