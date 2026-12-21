# Keymaps and init.lua

The TUI is driven by a keymap engine modelled on Neovim: every action has a stable name, keys are sequences in vim notation, a **leader** key (space) opens the tools, and a **which-key** popup shows what can follow. `~/.config/devcmd/init.lua` – Lua 5.4, embedded – changes keys and options, adds commands, autocommands and tools of your own.

- [Leader sequences and which-key](#leader-sequences-and-which-key)
- [Modes and lookup](#modes-and-lookup)
- [init.lua](#initlua) · [API reference](#api-reference) · [Events](#events) · [Custom tools](#custom-tools) · [Plugins](#plugins)
- [Default keymaps](#default-keymaps)

## Leader sequences and which-key

Tools open with `<leader>` sequences (leader = space by default): `␣g` Git, `␣d` Devices, `␣r` Run … – the toolbar shows each tool's sequence without the leader (`g`, `d`). After the leader (or any other prefix), the **which-key** popup lists the keys that can follow with their descriptions (`g → +git`) once `whichkey_delay` (300 ms) passed; `esc` cancels. When a key is both a mapping and the start of a longer one (for example `d` and a `dd` of your own), devcmd waits `timeoutlen` (1000 ms) for the next key and then runs the shorter mapping – like vim. A sequence that leads nowhere is dropped with a short notice.

| Keys | Tool | | Keys | Tool |
| --- | --- | --- | --- | --- |
| `␣g` / `␣gg` | Git | | `␣m` | Monitor |
| `␣gs` / `␣gb` / `␣gl` | Git on Files / Branches / Commits | | `␣s` | Security |
| `␣gz` / `␣gw` | Git on Stash / Worktrees | | `␣R` | Repos |
| `␣h` | start screen | | `␣c` | Clean |
| `␣j` | Tasks (builds, tests) | | `␣.` | Dotfiles |
| `␣gf` / `␣gp` / `␣gP` | git fetch / pull / push (anywhere) | | `␣t` / `␣a` | T3 Code / T3 chat |
| `␣d` | Devices | | `␣b` | Backups |
| `␣r` | Run | | `␣C` | Build cache |
| `␣p` | Ports | | `␣u` | Updates |
| `␣k` | Docker | | `␣x` | Commands |
| `␣v` | Sync (vaults) | | `␣T` | Themes |
| `␣P` | Plugins | | | |
| `␣e…` | +extra: `d` db, `i` image, `e` expose, `c` devcontainer, `b` bench, `r` release, `p` profile, `s` schedule | | `␣␣` / `␣n` / `␣?` | launcher / notifications / all keymaps |

`/` (launcher), `:` (palette), `[`/`]` (toolbar) and the other single keys stay. Because space is the leader, the tools' former space actions moved: **stage/unstage** in Files is `⏎` (as before also), switching a branch `⏎`, **mark** in Clean, Storage and Repos is `x`. Inside overlays where you type or that have their own keys (dialogs, the palette, the command form, the editor, line staging) space keeps its meaning.

Counts (`3j`) are not supported.

## Modes and lookup

| Mode | Active when |
| --- | --- |
| `normal` | always in a tool (global keys, the leader) |
| `git` + a panel: `status` (Files), `branches`, `log` (Commits), `stash`, `worktrees` | the Git tool – the panel's mode first, then `git` (panel switching), then `normal` |
| `start` | the start screen (its button keys are handled by the screen unless you map them) |
| a tool id: `devices`, `sync`, `docker`, `ports`, `run`, `clean`, `monitor`, `security`, `repos`, `dotfiles`, `t3`, `backups`, `cache`, `updates`, `commands`, `plugins`, or the id of a tool from init.lua | that tool is shown |
| `storage`, `jobs` | the Storage view of Clean (`s`), the jobs view of Sync (`v`) – instead of the tool's mode |
| `hunks`, `rebase`, `conflicts`, `reflog`, `tags`, `prs`, `text` | a git overlay is open (line staging, rebase editor, conflicts, reflog, tags, pull requests, blame/history/commit text, the keymaps list) |
| `palette`, `launcher`, `picker`, `prompt` (dialogs, the commit message), `help`, `form`, `editor` (dotfiles editor), `filter` (typing a filter) | typing goes to the input; only mappings you add apply |

In a tool, the tool's mode and `normal` both apply (in Git also `git`): **your mappings beat the built-in ones**, and within the same origin the tool's mode beats `normal`. A key without a mapping goes to the tool as typed, unless it is the built-in key of an action you unmapped or moved. In overlay modes only that mode is consulted, so unmapped keys are typed.

Key notation: `a`, `A`, `gg`, `<leader>gs`, `<C-w>l`, `<A-1>`, `<M-x>`, `<S-Tab>`, `<CR>`, `<Esc>`, `<Tab>`, `<BS>`, `<Del>`, `<Space>`, `<Up>`/`<Down>`/`<Left>`/`<Right>`, `<Home>`, `<End>`, `<PageUp>`, `<PageDown>`, `<F1>`–`<F24>`, `<lt>` (`<`), `<Bar>` (`|`), `<Bslash>`. `<S-x>` is `X`.

### Actions

Every built-in action has a name you can map, run from Lua or find in `:Keymaps`:

- tools: `tool.open:<id>` (`tool.open:devices`, also tools from init.lua);
- global: `quit`, `help`, `palette`, `launcher`, `search`, `notifications`, `keymaps`, `reload`, `refresh`, `toolbar.next`, `toolbar.prev`, `pane.switch`, `pane.list`, `pane.detail`, `pane.back`, `move.down`/`up`/`top`/`bottom`/`page_down`/`page_up`, `detail.down`/`up`/`half_down`/`half_up`, `git.fetch`, `git.pull`, `git.push`, `git.force_push` (`--force-with-lease`, asks), `nop`;
- tool actions `<mode>.<name>`: `status.stage`, `log.cherry_pick`, `devices.send_files` … see [Default keymaps](#default-keymaps). The Git panels keep the names of the former tools (`status.*`, `log.*`, `branches.*`, `stash.*`, `worktrees.*`), and `tool.open:status` … opens Git on that panel.

A tool action run from elsewhere (palette, Lua) switches to its tool first; actions of sub-modes and overlays only run there.

### `[tui.keys]` and `[tui]`

Without Lua, `config.toml` still works: `[tui.keys]` maps an action to a key in mode `normal` (old names like `tools`, `next-tab`, `fetch`, `scroll-down` and tool ids are translated; keys in the old `ctrl+k` form or vim notation), `[tui] leader`, `timeoutlen`, `whichkey_delay` set the timing. init.lua runs afterwards and wins.

```toml
[tui]
leader = ","
timeoutlen = 800

[tui.keys]
palette = "ctrl+k"
docker = "<leader>D"
"status.stage" = "S"
```

## init.lua

`~/.config/devcmd/init.lua` (next to `config.toml`: `$XDG_CONFIG_HOME/devcmd` on Linux, `~/Library/Application Support/devcmd` on macOS) runs when the TUI starts. `devcmd tui --init` writes a commented starter file with the API and every default mapping as a line to copy – it never overwrites an existing file. `:reload` (palette: *Reload init.lua*) runs it again in a fresh Lua state; `devcmd tui --clean` starts without it.

`require("x")` loads `~/.config/devcmd/lua/x.lua` (or `lua/x/init.lua`) – plugins like Neovim's runtimepath. Errors never crash the TUI: syntax and runtime errors, unknown actions, options or events show up as error notices with `file:line` (`init.lua:12: attempt to index a nil value`) in the footer and the notification center (`N`). A call into Lua that runs longer than 5 seconds is stopped. `print(…)` shows a notice.

```lua
devcmd.g.mapleader = " "            -- set it first: mappings use the leader in effect when defined
devcmd.o.timeoutlen = 800
devcmd.o.theme = "tokyonight-storm"
devcmd.o.layout = { narrow = 110, tools = { git = { ratio = 40 }, run = { aside = false } } }

devcmd.keymap.set("normal", "<C-s>", "git.push", { desc = "push" })
devcmd.keymap.set("status", "S", "status.stage_all")
devcmd.keymap.set({ "status", "log" }, "<leader>B", function(ctx)
  devcmd.run({ "build", "--on", "mac" }, { title = "build " .. ctx.repo_name .. " on mac" })
end, { desc = "build on the Mac" })
devcmd.keymap.del("normal", "q")                     -- quit only with ctrl+c (or :q in the palette)
devcmd.keymap.group("normal", "<leader>o", "+mine")

devcmd.api.create_user_command("Wip", function()
  devcmd.api.shell("git add -A && git commit -m wip", { title = "wip commit" })
end, { desc = "commit everything as wip" })

devcmd.api.create_autocmd("RunFinished", {
  callback = function(ev)
    if ev.ok ~= "true" then devcmd.notify(ev.title .. " failed (" .. ev.code .. ")", "error") end
  end,
})
```

## API reference

Everything lives in the global `devcmd`.

| Function | |
| --- | --- |
| `devcmd.g.mapleader` | leader key (vim notation, default `" "`) |
| `devcmd.o.<option>` | `timeoutlen`, `whichkey_delay` (ms), `theme`, `border`, `statusline`, `icons`, `transparent`, `density`, `cursorline`, `toolbar` (list of tool ids), `startscreen` (boolean), `colors` (table like `[tui.colors]`), `layout` (table like [`[tui.layout]`](tui.md#window-keys): `focus_grow`, `narrow`, `stack`, `tabs_below`, `aside`, `aside_min`, `sidebar` (`auto`, `expanded`, `rail`, `hidden`), `sidebar_width`, `sidebar_min`, `rail_min`, `tools = { git = { ratio = 40 } }`), `plugins_autocheck` (look for plugin updates at startup); the `[tui]` value is the default, init.lua wins; unknown names are an error |
| `devcmd.keymap.set(mode, lhs, rhs, opts)` | `mode`: a name (`"n"` = `"normal"`) or a list; `rhs`: an action / user command name or a function (gets the context table); `opts.desc` for help and which-key |
| `devcmd.keymap.del(mode, lhs)` | removes a mapping (also a built-in one) |
| `devcmd.keymap.group(mode, lhs, name)` | names a prefix in the which-key popup (`"+git"`) |
| `devcmd.keymap.list([mode])` | the mappings in effect: `{ mode, lhs, rhs, desc, source }` |
| `devcmd.action(name)` / `devcmd.cmd(name)` | runs an action, `tool.open:<id>` or a user command (after the current Lua call returns) |
| `devcmd.run(args, opts)` | runs `devcmd <args>` as a Run entry with live output (`opts.title`) |
| `devcmd.system(cmd)` | runs a command (string: `sh -c`; list: argv) in the repository and **waits**; returns output, exit code – keep it quick |
| `devcmd.notify(msg, level)` / `devcmd.api.notify` | a notice; level `"info"`, `"warn"`, `"error"`, `"success"` |
| `devcmd.inspect(value)` | a table as text |
| `devcmd.api.current()` | `{ tool, mode, focus, repo, repo_name, branch, cwd, selection = { path / commit / branch / device / container / run … } }`; in a custom tool also `item` and `index` |
| `devcmd.api.open_tool(id)` | opens a tool |
| `devcmd.api.shell(cmd, opts)` | a shell command as a Run entry (`opts.title`) |
| `devcmd.api.refresh()` | re-renders a custom tool, else refreshes the view |
| `devcmd.api.create_user_command(name, fn, opts)` | a command in the `:` palette (`opts.desc`); `fn` gets the context with `name` |
| `devcmd.api.del_user_command(name)` | |
| `devcmd.api.create_autocmd(event(s), { callback, pattern })` | returns an id; `pattern` matches the tool id (ToolEnter), the repository name (RepoChanged), the run title (RunFinished) or the job label (JobDone); `"*"` or none: all |
| `devcmd.api.del_autocmd(id)` | |
| `devcmd.ui.select(items, opts, on_choice)` | a list to pick from like `vim.ui.select` (`opts.prompt`, `opts.format_item`); `on_choice(item, index)` – not called when cancelled |
| `devcmd.ui.input(opts, on_confirm)` | a one-line prompt (`opts.prompt`, `opts.default`); `on_confirm(text)` |
| `devcmd.tool.register(spec)` | a tool of your own, see below |
| `devcmd.startscreen.set(spec)` / `.open()` | changes the [start screen](#start-screen) / shows it |
| `devcmd.plugins(specs)` | plugins, see [below](#plugins) and [Plugins](plugins.md) |
| `devcmd.version`, `devcmd.config_dir` | |

Lua sees the state of the TUI as it was when the call started; actions, runs, notices and dialogs it requests happen right after it returns, in order.

## Events

| Event | Fields of the callback's table |
| --- | --- |
| `UIEnter` | after init.lua, when the TUI is up |
| `ToolEnter` | `tool` (id), in Git also `panel` (`status`, `branches`, `log`, `stash`, `worktrees`) – a tool or Git panel was opened; `pattern = "git"` matches every panel |
| `RepoChanged` | `repo`, `name` – the Repos tool switched the repository |
| `RunFinished` | `title`, `ok` (`"true"`/`"false"`), `code` – a Run entry ended (builds, tests, `devcmd.run`, `devcmd.api.shell`) |
| `JobDone` | `label`, `ok`, `message` – a background job (fetch, push, sync …) finished |

## Start screen

```lua
devcmd.startscreen.set({
  header = { "  my machine  ", "──────────────" },       -- string or list of lines; replaces the logo
  buttons = {                                             -- replace the quick actions
    { key = "g", icon = "±", desc = "Git", action = "tool.open:git" },
    { key = "n", desc = "Notes", action = function() devcmd.api.shell("nvim ~/notes.md") end },
    { key = "q", desc = "Quit", action = "quit" },
  },
  footer = function() return "hello " .. os.getenv("USER") end, -- string, list or function
})
```

All fields are optional; what you leave out stays the default. `key` is a single key; `action` an action, `tool.open:<id>`, a user command or a function. Built-in actions of the screen: `start.recent` (pick a recent repository), `start.config` (edit init.lua). The footer function runs each time the screen opens. `devcmd.o.startscreen = false` turns the screen off at start; `devcmd.startscreen.open()` shows it.

## Custom tools

```lua
devcmd.tool.register({
  id = "todo", title = "TODO", icon = "✓", desc = "TODO comments of the repository",
  needs_repo = true,
  render = function(ctx)
    local out = devcmd.system({ "git", "grep", "-n", "TODO" })
    local items = {}
    for line in out:gmatch("[^\n]+") do
      local file, lnum = line:match("^([^:]+):(%d+):")
      items[#items + 1] = { text = line, detail = devcmd.system({ "sed", "-n", lnum .. "p", file }), file = file }
    end
    return { title = "TODO", items = items, empty = "no TODOs" }
  end,
  keys = {
    ["<CR>"] = { function(ctx) devcmd.api.shell("$EDITOR " .. ctx.item.file) end, desc = "edit" },
    r = "refresh",
  },
})
devcmd.keymap.set("normal", "<leader>o", "tool.open:todo", { desc = "TODO" })
```

`render(ctx)` returns a list of items – strings or tables `{ text, detail, hl }` (`hl`: `green`, `red`, `yellow`, `accent`, `mauve`, `teal`, `peach`, `subtle`) – or `{ title, items, detail, empty }`. devcmd draws the list (and a detail pane when an item or the result has `detail`: a string or a list of lines); `j`/`k`, the mouse and `R` work as everywhere. `keys` are mappings in the tool's mode (its id); functions get the context with the selected `item`. `render` runs when the tool opens, after its keys and after `R`/`devcmd.api.refresh()`. `layout = { ratio = 40 }` in the spec sets the list's share (default 45 %); the tool follows the [adaptive layout](tui.md#adaptive-layout) and the window keys like the built-in ones. The tool appears in the launcher (`/`), the palette and can be pinned (`toolbar`).

## Plugins

```lua
devcmd.plugins({
  -- devcmd:plugins
  "someone/devcmd-todo",
  { "someone/devcmd-jira", tag = "v1.*", opts = { project = "DEV" } },
  { "someone/heavy", keys = { "<leader>H" }, cmd = "Heavy", event = "ToolEnter log" },
  { "me/wip", dev = "~/code/devcmd-wip" },
})
devcmd.o.plugins_autocheck = true   -- only checks, never updates
```

Plugins are git repositories with `lua/` (modules for `require`) and `plugin/*.lua` (runs when the plugin loads), like Neovim's runtimepath. `devcmd.plugins` loads installed plugins right away (lazy ones on their `event`, `keys`, `cmd` or first `require`); missing ones are only reported – the **Plugin Explorer** (`␣P`, `:Plugins`) or `devcmd plugins install` installs them after showing their URLs. Versions are pinned in `plugins-lock.json` next to init.lua. What a plugin registers (keymaps, commands, autocommands, tools) is tracked: the explorer shows it and `r` unloads and reloads the plugin. Spec reference, explorer, CLI, lockfile and how to write a plugin: [Plugins](plugins.md).

## Security

init.lua and plugins are code you run, like a shell rc file or Neovim's init.lua and its plugins: they have the full Lua standard library (`io`, `os`), run with your permissions and are not sandboxed. devcmd never sends it to other devices or accepts it from them. If you sync it yourself as a dotfile (`devcmd dotfiles add ~/.config/devcmd/init.lua ~/.config/devcmd/lua`), every device you sync dotfiles with can change code that runs in your TUI – the same trust as for a synced `.zshrc`. See [Security](security.md#tui-configuration-initlua).

## Default keymaps

`normal` (everywhere in a tool):

| Keys | Action | | Keys | Action |
| --- | --- | --- | --- | --- |
| `q` `<C-c>` | `quit` | | `j` `<Down>` | `move.down` |
| `?` | `help` (keys in effect) | | `k` `<Up>` | `move.up` |
| `:` `<C-p>` | `palette` | | `g` `<Home>` | `move.top` |
| `/` | `launcher` | | `G` `<End>` | `move.bottom` |
| `<C-f>` | `search` | | `<PageDown>` `<PageUp>` | `move.page_down` / `move.page_up` |
| `N` | `notifications` | | `J` / `K` | `detail.down` / `detail.up` |
| `]` / `[` | `toolbar.next` / `toolbar.prev` | | `<C-d>` / `<C-u>` | `detail.half_down` / `detail.half_up` |
| `<Tab>` `<S-Tab>` | `pane.switch` | | `R` | `refresh` |
| `h` `<Left>` / `l` `<Right>` | `pane.list` / `pane.detail` | | `<Esc>` | `pane.back` (back to the list, else the tool's esc) |

plus the leader sequences above, and `f` / `p` / `P` = `git.fetch` / `git.pull` / `git.push` in `status`, `log`, `branches`, `worktrees` (no `p`: prune) and `stash`; `F` = `git.force_push` in `status` and `branches`.

Tool modes, sub-modes and overlays (action names are `<mode>.<name>`, e.g. `status.stage`):

| Mode | Actions and their default keys |
| --- | --- |
| `git` | next_panel `<Tab>` · prev_panel `<S-Tab>` · files `1` · branches `2` · commits `3` · stash `4` · worktrees `5` · main `0` |
| `status` | stage `<CR>` · stage_all `a` · commit `c` · amend `A` · discard `d` · discard_all `D` · stash `s` · edit `e` · stage_lines `v` · blame `b` · history `H` · conflicts `m` · submodules `U` |
| `log` | details `<CR>` · toggle_all `a` · branch_here `b` · checkout `c` · revert `r` · copy_hash `y` · rebase `i` · cherry_pick `C` · tags `t` · reflog `z` · pull_requests `o` · file_history `F` · amend_message `A` · fixup `x` · autosquash `X` · mark_range `v` · bisect `B` · clear_search – |
| `branches` | switch `<CR>` · new `n` · worktree `w` · merge `m` · rebase `r` · delete `D` · force_delete `X` · rename `e` · upstream `u` · tags `t` |
| `worktrees` | open `<CR>` `o` · new `n` · remove `D` · force_remove `X` · prune `p` · copy_path `y` |
| `stash` | apply `<CR>` `a` · pop `o` · new `n` `s` · drop `D` |
| `devices` | pair `p` · enter_code `e` · unpair `u` · rescan `r` · toggle_token `t` · copy_token `y` · open `<CR>` · clone `c` · share `S` · handoff `H` · pickup `O` · send_files `s` · clipboard_from `v` · clipboard_to `V` · clipboard_sync `C` · browse `b` · shell `x` · wake `w` · mirror `m` · update_mirrors `M` · access `a` · login `L` |
| `sync` | keep_current `c` · take_other `o` · keep_both `b` · merge `e` `<CR>` · sync_now `s` · jobs `v` |
| `docker` | logs `<CR>` · start_stop `s` · restart `r` · shell `e` · remove `D` · copy_id `y` · compose_stop_start `S` · compose_up `U` · compose_down `X` |
| `ports` | open `<CR>` `o` · forward `f` · copy_url `y` · toggle_all `a` · refresh `r` |
| `run` | build `b` · test `t` · debug `d` · logs `L` · up `u` · dev `v` · actions `a` · open_url `o` · stop `x` · remove `D` · again `r` · output `<CR>` |
| `clean` | storage `s` · rescan `r` · mark `x` · mark_all `a` · delete `D` · older_than `o` · caches `c` · auto `A` · add_folder `p` |
| `monitor` | details `<CR>` · refresh `r` |
| `security` | revoke `x` `D` · extend `+` `e` · kind `w` · devices `a` · reload `r` · details `<CR>` |
| `repos` | switch `<CR>` · mark `x` · mark_all `a` · fetch `f` · pull `p` · copy_path `y` · rescan `r` |
| `dotfiles` | edit `e` · open `<CR>` · edit_store `E` · variant `v` · add `a` · remove `D` · sync `s` · keep_synced `c` · take_other `o` · keep_both `b` · reload `r` |
| `t3` | doctor `c` · device `d` · move `m` · move_project `M` · pull `p` · pull_project `P` · link `L` · restart `r` · proxy `x` · open `<CR>` |
| `backups` | update_all `u` · update `<CR>` · restore `r` · add `a` · push `p` · stop `D` · delete `X` |
| `cache` | run `<CR>` · status `s` · host `h` · stop_hosting `H` · use_device `u` · clear `c` · env `e` |
| `updates` | run `<CR>` · check `c` · update_here `u` · update_all `U` |
| `commands` | form `<CR>` `r` · filter `f` · clear_filter – |
| `start` | open `<CR>` · recent `r` · config `c` |
| `plugins` | install `I` · update_all `U` · update `u` · sync `S` · clean `X` · check `C` · restore `R` · log `L` · profile `p` · details `<CR>` · reload `r` · add `a` |
| `storage` | build_output `s` · measure `r` · device `d` · mark `x` · mark_all `a` · free `D` |
| `jobs` | run `<CR>` `r` · pause `p` · remove `D` · update_mirrors `u` · sync_now `s` · conflicts `v` |
| `hunks` | stage_hunk `<Space>` · discard `d` · stage_lines `s` `<CR>` · select_range `v` · next_hunk `n` `<PageDown>` · prev_hunk `N` `<PageUp>` · toggle_staged `<Tab>` `<S-Tab>` · down `j` `<Down>` · up `k` `<Up>` · top `g` `<Home>` · bottom `G` `<End>` · close `<Esc>` `q` |
| `rebase` | pick `p` · reword `r` · edit `e` · squash `s` · fixup `f` · drop `d` · move_down `J` `<C-Down>` · move_up `K` `<C-Up>` · start `<CR>` · cancel `<Esc>` `q` · down `j` `<Down>` · up `k` `<Up>` · page_down `<PageDown>` · page_up `<PageUp>` · top `g` `<Home>` · bottom `G` `<End>` |
| `conflicts` | take_ours `o` · take_theirs `t` · resolve `a` · edit `e` `<CR>` · continue `C` · abort `X` · scroll_down `J` · scroll_up `K` · close `<Esc>` `q` · down `j` `<Down>` · up `k` `<Up>` · page_down `<PageDown>` · page_up `<PageUp>` · top `g` `<Home>` · bottom `G` `<End>` |
| `reflog` | undo `<CR>` `u` · hard_reset `U` · checkout `c` · scroll_down `J` · scroll_up `K` · close `<Esc>` `q` · down `j` `<Down>` · up `k` `<Up>` · page_down `<PageDown>` · page_up `<PageUp>` · top `g` `<Home>` · bottom `G` `<End>` |
| `tags` | new `n` · push `p` · push_all `P` · delete `d` · delete_remote `D` · checkout `c` · scroll_down `J` · scroll_up `K` · close `<Esc>` `q` · down `j` `<Down>` · up `k` `<Up>` · page_down `<PageDown>` · page_up `<PageUp>` · top `g` `<Home>` · bottom `G` `<End>` |
| `prs` | view `<CR>` · diff `d` · checkout `c` · browser `w` · toggle_all `a` · reload `r` · scroll_down `J` · scroll_up `K` · close `<Esc>` `q` · down `j` `<Down>` · up `k` `<Up>` · page_down `<PageDown>` · page_up `<PageUp>` · top `g` `<Home>` · bottom `G` `<End>` |
| `text` | show_commit `<CR>` · blame `b` · page_down `J` `<PageDown>` `<Space>` · page_up `K` `<PageUp>` · down `j` `<Down>` · up `k` `<Up>` · top `g` `<Home>` · bottom `G` `<End>` · close `<Esc>` `q` |
