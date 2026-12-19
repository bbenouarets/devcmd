# Plugins

Plugins extend the TUI with Lua: tools, keymaps, commands and autocommands, written against the same API as your [init.lua](lua.md). devcmd manages them like [lazy.nvim](https://github.com/folke/lazy.nvim): a **spec** in init.lua, git checkouts, a **lockfile**, lazy loading and a **Plugin Explorer** (`<leader>P` or `:Plugins`) – plus `devcmd plugins` in the terminal.

- [The spec](#the-spec) · [Spec reference](#spec-reference) · [Lazy loading](#lazy-loading)
- [Plugin Explorer](#plugin-explorer) · [Command line](#command-line) · [Lockfile](#lockfile)
- [Writing a plugin](#writing-a-plugin) · [Security](#security)

## The spec

```lua
-- ~/.config/devcmd/init.lua
devcmd.plugins({
  -- devcmd:plugins   (the explorer's `a` adds plugins below this line)
  "someone/devcmd-todo",                                      -- github.com/someone/devcmd-todo
  { "someone/devcmd-jira", tag = "v1.*", opts = { project = "DEV" } },
  { "https://git.example.com/me/notes.git", branch = "main", keys = { "<leader>N" } },
  { "me/wip", dev = "~/code/devcmd-wip" },                    -- your local checkout instead
  { "someone/heavy", event = "ToolEnter log", cmd = "Heavy" },
  { "someone/old", enabled = false },
})
```

Nothing is installed automatically: missing plugins only produce a notice (*2 plugins not installed … – `<leader>P`, then `I` installs*). Installing, updating and cleaning happen when you ask – in the explorer or with `devcmd plugins`. Plugins load in the order of the spec, while `devcmd.plugins` runs; code after the call can `require` them.

`devcmd.plugins` may be called more than once (for example from your own modules); a name may appear only once.

## Spec reference

An entry is `"user/repo"` or a table:

| Field | |
| --- | --- |
| `[1]` / `url` | `user/repo` (→ `https://github.com/user/repo.git`) or any git URL (`https://`, `ssh://`, `git@host:…`, `file://`) |
| `name` | directory and identity; default: the repository name (`devcmd-todo`) |
| `dev` / `dir` | a local directory used instead of a checkout (`"~/code/x"`); never touched by git operations |
| `branch` | follow this branch (default: the remote's default branch) |
| `tag` / `version` | a tag or a glob – `"v1.*"` checks out the newest matching tag (`git tag --sort=-v:refname`) |
| `commit` | pin to a commit (hexadecimal) |
| `enabled` | `false` (or a function returning false): not loaded, not updated, kept on disk |
| `config` | `function(plugin, opts)` run after the plugin's `plugin/*.lua` (`plugin.name`, `plugin.dir`, `plugin.url`); `true`: `require(main).setup(opts)` |
| `opts` | a table; without `config`, `require(main).setup(opts)` is called |
| `main` | the module for `setup` (default: the name without `devcmd-`/`devcmd.` and `-devcmd`/`.devcmd`/`.lua`: `devcmd-todo` → `todo`) |
| `event` | load on an event: `"ToolEnter"`, `"ToolEnter log"` (event and pattern), a list |
| `keys` | load on keys: `"<leader>x"`, `{ "X", mode = "status", desc = "…" }`, a list |
| `cmd` | load on a user command (`:Foo`): a name or a list |
| `lazy` | `true`: load only on its triggers or when something `require`s one of its modules; `false`: ignore the triggers |

Precedence of what is checked out: `commit`, then `tag`, then `branch`, then the default branch. Branch, tag and commit are validated so they cannot be taken for git options.

## Lazy loading

A plugin with `event`, `keys`, `cmd` or `lazy = true` costs nothing at startup:

- **keys**: a stub mapping (desc `name (lazy)`) loads the plugin and presses the keys again – now the plugin's own mapping runs;
- **cmd**: a stub user command loads the plugin and runs the command again;
- **event**: an autocommand loads it (`UIEnter` = right after startup, `ToolEnter log` = when the Log opens …, see [events](lua.md#events));
- **require**: `require("mod")` of a module in a not-yet-loaded plugin's `lua/` loads that plugin first.

The explorer's profile (`p`) shows when each plugin loaded and what it cost.

## Plugin Explorer

`<leader>P`, `:Plugins` or `/` → *Plugins*. The list groups plugins by state: **Errors** (load errors with `file:line`, failed operations), **Updates available**, **Not installed**, **Loaded**, **Lazy** (not loaded yet), **Installed, not loaded**, **Disabled**, **Not in the spec** (directories `X` would remove). Each row shows the load time and what the plugin wants (`tag v1.*`, `default branch`); while an operation runs, its current step per plugin (*cloning …*, *fetching*, *✓ installed abc1234*).

| Key | |
| --- | --- |
| `I` | install the missing plugins – asks first and lists their URLs |
| `U` / `u` | update all / the selected plugin: fetch, check out what the spec asks for, record the new commits |
| `S` | sync: install missing, update the rest, remove what is not in the spec (asks first) |
| `X` | clean: remove plugin directories not in the spec (asks first) |
| `C` | check: fetch and show which plugins have new commits – changes nothing |
| `R` | restore: check out the commits of the lockfile (asks first) |
| `L` | the log of the last update or check: the new commits per plugin |
| `p` | startup profile: init.lua time, each plugin's load time as a bar, what triggered it |
| `⏎` | details (focus the right pane) |
| `r` | reload the selected plugin: remove its keymaps, commands, autocommands, tools and modules, load it again |
| `a` | add a plugin by `user/repo` or URL (below `-- devcmd:plugins` in init.lua) |

The details show the URL, directory, wanted ref, the checked-out commit, the locked commit, load time and trigger, new commits, errors, **what the plugin registered** (keymaps, user commands, autocommands, tools) and the start of its README.

Operations run on background threads (up to eight plugins at once) and never block the TUI. When an operation changed plugins on disk, init.lua is reloaded so new code takes effect. `:reload` reloads init.lua and all plugins.

**Adding by URL** (`a`) only edits init.lua if it contains exactly one line starting with `-- devcmd:plugins` – the new entry goes right below it, with the same indentation. Without that line nothing is changed and the explorer shows the line to copy.

**Update checks**: `devcmd.o.plugins_autocheck = true` checks for updates in the background when the TUI starts and shows a notice if there are any. Nothing is ever updated automatically.

## Command line

```sh
devcmd plugins                    # list: state, commit, locked commit, wanted ref, URL
devcmd plugins install [name] [-y]   # clone missing plugins (shows the URLs, asks)
devcmd plugins update [name]         # fetch + check out, prints the new commits
devcmd plugins sync [-y]             # install + update + clean
devcmd plugins clean [-y]            # remove directories not in the spec (asks)
devcmd plugins restore [name]        # check out the lockfile's commits
devcmd plugins check [name]          # which plugins have updates (changes nothing)
```

The command runs init.lua to read the spec (like `nvim --headless "+Lazy sync"`), but loads no plugin. Without a terminal, `install`, `sync` and `clean` need `--yes`.

## Lockfile

`~/.config/devcmd/plugins-lock.json` – like `lazy-lock.json`, worth committing with your dotfiles:

```json
{
  "devcmd-todo": { "branch": "main", "commit": "4f1c2e9…" },
  "devcmd-jira": { "commit": "9a0b7d3…" }
}
```

`install`, `update` and `sync` write it; a fresh install checks out the locked commit (unless the spec pins a `commit`), so a second machine gets exactly your versions; `restore` goes back to it after an update you do not like.

Plugins live in `<data dir>/devcmd/plugins/<name>` (`~/.local/share/devcmd/plugins` on Linux, `~/Library/Application Support/devcmd/plugins` on macOS) as detached checkouts. Edit a plugin with `dev = "~/code/…"` instead of inside that directory.

## Writing a plugin

A plugin is a git repository:

```
devcmd-todo/
├── lua/todo.lua        -- modules: require("todo")
├── lua/todo/util.lua   -- require("todo.util")
├── plugin/todo.lua     -- runs when the plugin loads (sorted by name)
└── README.md           -- shown in the explorer
```

- `plugin/*.lua` runs when the plugin loads – register keymaps, commands, autocommands and tools there, or leave it out and do everything in `setup`.
- `lua/` is on `package.path` once the plugin loads (after your own `~/.config/devcmd/lua/`, which wins).
- `require("todo").setup(opts)` is called with the user's `opts` (or `{}` with `config = true`) – the usual Neovim convention.
- Everything uses the [init.lua API](lua.md#api-reference): `devcmd.keymap.set`, `devcmd.api.create_user_command`, `devcmd.api.create_autocmd`, `devcmd.tool.register`, `devcmd.system`, `devcmd.ui.select` …

```lua
-- lua/todo.lua
local M = {}
function M.setup(opts)
  opts = opts or {}
  devcmd.tool.register({
    id = "todo", title = "TODO", icon = "✓", needs_repo = true,
    render = function()
      local out = devcmd.system({ "git", "grep", "-n", opts.word or "TODO" })
      local items = {}
      for line in out:gmatch("[^\n]+") do items[#items + 1] = { text = line } end
      return { items = items, empty = "nothing to do" }
    end,
  })
  devcmd.keymap.set("normal", "<leader>o", "tool.open:todo", { desc = "TODO" })
end
return M
```

devcmd records which plugin registered what – the explorer lists it and `r` removes it before loading the plugin again, so a plugin should be safe to load twice (no global state that breaks on a second `setup`).

Errors never crash the TUI: they become notices with `file:line` relative to the plugin directory (`devcmd-todo/plugin/todo.lua:3: …`) and show up in the explorer. Every call into Lua is stopped after 5 seconds – long work belongs in `devcmd.api.shell` or `devcmd.run`, which run in the background.

Test a plugin from its checkout with `dev = "~/code/devcmd-todo"` and `r` in the explorer after each change.

## Security

A plugin is code that runs with **your** permissions inside the TUI – full Lua with `io` and `os`, not sandboxed – exactly like a Neovim plugin. Install only plugins you trust, and prefer a `tag` or `commit` for plugins you do not control: an update runs whatever the author pushed. devcmd

- installs nothing that is not in your spec, and nothing without you asking (`I`, `S`, `devcmd plugins install`), showing the URLs first;
- never updates automatically – `plugins_autocheck` only checks;
- runs plugin code only in the TUI you start, never in the background service, never on behalf of another device;
- passes no spec value to git as an option.

See [Security](security.md#tui-plugins).
