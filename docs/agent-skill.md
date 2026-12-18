# Skill for AI agents

devcmd ships an [Agent Skill](https://agentskills.io): [`skills/devcmd/SKILL.md`](../skills/devcmd/SKILL.md). It explains to agents such as Claude Code, Codex, Cursor or OpenCode how to use devcmd – and what not to do.

## Installing

```sh
npx skills add bbenouarets/devcmd
```

| Variant | Command |
| --- | --- |
| globally for all projects | `npx skills add bbenouarets/devcmd -g` |
| for specific agents | `npx skills add bbenouarets/devcmd -a claude-code -a codex` |
| without prompts | `npx skills add bbenouarets/devcmd -g -y` |
| update | `npx skills update devcmd` |
| remove | `npx skills remove devcmd` |

Alternatively, `scripts/install.sh` installs the skill to `~/.claude/skills` or `~/.codex/skills` if those directories exist. Inside this repository it applies automatically via `.claude/skills/devcmd`.

## Contents

- **Commands** for pairing, git, vault sync, remote builds, remote Docker and port forwarding – with notes on which are interactive or keep running.
- **Rules:** never start the TUI, run `pair` in the background, resolve conflicts only with flags, **no sharing** (`allow builds|docker|ports`) without consent, never print tokens, ask on certificate warnings.
- **Troubleshooting** and file paths.
- **Working on devcmd itself:** testing in isolation with separate config directories, without touching real vaults or `~/.docker`.
