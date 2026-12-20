# Skill sync

Agent skills that are installed globally as **symlinks into a git repository** – `~/.claude/skills/opngw-api -> ~/Projects/opngw-skills/opngw-api` – are linked the same way on every paired device with `devcmd skills`.

Looked at: `~/.claude/skills`, `~/.codex/skills`, `~/.agents/skills`, `~/.config/opencode/skills`, `~/.gemini/skills`, `~/.cursor/skills`. Folders that are not links (installed copies such as the devcmd skill) are left alone; links outside a git repository and broken links are listed but not offered to other devices.

## How it works

Every device tells its paired devices which skills it has linked (`GET /api/skills`): agent folder, link name, repository (folder name and `origin` URL) and the path inside the repository. A device that syncs:

1. finds the same repository below its project folders (`~/Projects`, `~/code` … or `[clean] paths`) – by `origin` URL, else by folder name; the folder may have another name or path than on the other device,
2. links the skill there under the same agent folder and name,
3. with `--clone` clones repositories that are missing into the first project folder first.

Nothing is overwritten or removed. A name that is taken by a folder, a file or a working link to something else is reported. **Broken links are repaired**: a link whose target is gone (the repository moved or was never cloned on this device) is pointed at the repository here.

## Commands

| Command | |
| --- | --- |
| `devcmd skills` | linked skills here and on every online device, with their state here (linked, can be linked, repository missing, name taken) |
| `devcmd skills sync` | link what is missing here (`--from <device>`: only that device's skills) |
| `devcmd skills sync --clone` | also clone repositories that are missing |
| `devcmd skills sync --dry-run` | only show what would happen |
| `devcmd skills auto on` / `off` | let the service link new skills every 10 minutes (it never clones) |

Both devices need devcmd 0.8.2 or newer. Skill sync uses the pairing only – no `devcmd allow` is needed, since a device only reads the list and acts on its own repositories.

## TUI

`␣S` (or **Skills** in the sidebar group Devices) lists the skills here and on the paired devices: `s`/`⏎` links what is missing, `c` also clones missing repositories (asks), `a` switches automatic sync, `R` refreshes.
