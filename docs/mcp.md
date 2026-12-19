# MCP server

`devcmd mcp` is a [Model Context Protocol](https://modelcontextprotocol.io) server on stdio. Coding agents get your devices as tools: build and test on the workstation, run commands on the Mac, read its clipboard, hand off work – without knowing the command line.

## Setup

Claude Code:

```sh
claude mcp add devcmd -- devcmd mcp
```

Other clients (Cursor, Claude Desktop, …) – in their MCP configuration:

```json
{
  "mcpServers": {
    "devcmd": { "command": "devcmd", "args": ["mcp"] }
  }
}
```

## Tools

| Tool | Does |
| --- | --- |
| `devcmd_devices` | Paired devices, online state, what they share |
| `devcmd_status` | CPU, memory, disk, uptime |
| `devcmd_repos` | Repositories of a device |
| `devcmd_build`, `devcmd_test` | [Remote build/test](remote-builds.md) of the project in `dir` |
| `devcmd_remote` | Any command in the synced project copy |
| `devcmd_shell` | A command on a device that shares its [shell](shell.md) |
| `devcmd_send` | [Send files](files-clipboard.md) |
| `devcmd_clipboard_get`, `devcmd_clipboard_set` | Clipboard of a device |
| `devcmd_handoff`, `devcmd_pickup` | [Handoff](handoff.md) |
| `devcmd_t3_move` | Move a T3 Code thread (default: the one the agent runs in) or a whole project to another device, with its context and the repository state |
| `devcmd_t3_pull` | Fetch a T3 Code thread or project from another device into T3 Code here |
| `devcmd_compose` | `docker compose` on a device |
| `devcmd_wake` | [Wake-on-LAN](network.md#wake-on-lan) |
| `devcmd_mirror_list` | [Mirrors](mirror.md) |

Each tool runs the matching `devcmd` command and returns its output (without colours) and the exit code. Most tools take a `dir` – the project directory as an absolute path – and an optional `device`.

Sharing rules apply unchanged: an agent can only use what the devices share with this one. The [agent skill](agent-skill.md) is the alternative for agents with a shell – both can be used together.
