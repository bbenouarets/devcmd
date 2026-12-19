# Security

devcmd is made for your own devices – also on networks you do not fully trust (café, hotel, office Wi-Fi). Everything between devices is encrypted and bound to the device seen at pairing.

## Overview

| Protection | How |
| --- | --- |
| Encryption | TLS 1.2/1.3 (rustls) on port 9420 for all connections between devices |
| Identity | Each device has its own certificate, **pinned** at pairing (SHA-256 fingerprint) |
| Pairing | SPAKE2 with the 6-digit code, bound to both certificates; the code never leaves the device |
| Access | A separate token per device pair; `unpair` revokes it |
| Sharing | Builds, Docker, ports, logs, the shell, the clipboard and browsing files are **off** by default and only enabled with `devcmd allow` – for all or only some paired devices |
| Updates | Release binaries are verified against their SHA-256 checksums; paired devices can only trigger an update to the latest official release |
| Plain HTTP | Only from the device itself (loopback); everyone else gets `426 Upgrade Required` |

## Certificate and pinning

On first start each device creates a self-signed certificate (`tls-cert.der`, `tls-key.der` in the [config directory](configuration.md#files-and-directories)). `devcmd devices` shows the start of its fingerprint:

```
laptop  (this device)  ● online  port 9420
  certificate 4D7A 998B 8831 (encrypted connections)
```

While pairing, each device stores the full fingerprint of the other (`fp` in the `[[peer]]` entry). From then on devcmd accepts **only exactly this certificate** for that device – no certificate authority is involved.

If a device later presents a different certificate, every connection is refused:

```
error: workstation is not reachable: 192.168.1.22:9420 presented a different certificate than at pairing –
someone may be intercepting the connection, or devcmd was reinstalled there (then pair again: devcmd pair)
```

Possible causes: someone on the network is trying to get in between – or the config directory on the other device was deleted or devcmd was set up again there. In the second case, check the fingerprint there with `devcmd devices` and pair again.

## Pairing with SPAKE2

A 6-digit code is short. If the code or a hash of it were sent, an eavesdropper could read it or try all codes offline. devcmd therefore uses a **PAKE** (password-authenticated key exchange):

1. Device B opens a TLS connection to A and records A's certificate (not yet verified).
2. Both run SPAKE2 with the code. Only a party that knows the code ends up with the same key; the code cannot be guessed from a recording.
3. Both confirm the key with an HMAC **over the fingerprints of both certificates**. An attacker in the middle would present a different certificate and fail here.
4. Only then are tokens and fingerprints exchanged and stored.

An active attacker gets at most 5 attempts per code (a 5 in 1,000,000 chance); then the code expires.

## Git through the local service

`git` itself does not know about pinned certificates. Remotes like `devcmd://workstation/project.git` are therefore redirected to the **local** devcmd service (`http://127.0.0.1:9420/~peer/workstation/…`), which passes the request on over the pinned TLS connection. This route only accepts requests from the device itself with its own token.

## Sharing

| Share | What paired devices can then do | Enable |
| --- | --- | --- |
| `builds` | Send project files and run build/test/run commands or any command (`remote`) as your user | `devcmd allow builds` |
| `docker` | Use the Docker engine fully – **equivalent to root access** on the device | `devcmd allow docker` |
| `ports` | Reach services listening on this device's `localhost` | `devcmd allow ports` |
| `logs` | Read the devcmd service log, container logs and user service logs ([`devcmd logs`](logs.md)) | `devcmd allow logs` |
| `shell` | Open a shell as your user ([`devcmd shell`](shell.md)) | `devcmd allow shell` |
| `files` | Put files into the download folder ([`devcmd send`](files-clipboard.md)) – **on** by default, nothing is overwritten | `devcmd allow files` |
| `clipboard` | Read and set the clipboard, text and images ([`devcmd clip`](files-clipboard.md)) | `devcmd allow clipboard` |
| `browse` | List and fetch files of the home directory – no hidden files, no keys or tokens, nothing outside home ([`devcmd ls` / `fetch`](files-clipboard.md#browsing-another-device)) | `devcmd allow browse` |
| `env` | Read and write the `.env` files of projects here ([`devcmd env`](env-sync.md)) – they hold secrets | `devcmd allow env` |
| `dotfiles` | Sync dotfiles with this device ([`devcmd dotfiles`](dotfiles.md)) – needed on both sides; a synced shell config runs code as you, keys and tokens are never synced | `devcmd allow dotfiles` |
| `t3` | Exchange T3 Code threads ([`devcmd t3`](t3.md)): move threads here, list the threads here and take them from here (`devcmd t3 pull` – transcripts, attachments and the repository state with uncommitted changes; the thread is archived here afterwards). `.env` files only come along with a pull if `env` is shared too | `devcmd allow t3` |

`devcmd allow` without an argument shows what is shared; `devcmd deny <share>` takes it back.

**T3 Code threads in both directions.** Both `devcmd t3 move` and `devcmd t3 pull` are checked on the device that does *not* run the command, against its `t3` share for the device that does: a move needs `devcmd allow t3` on the target, a pull on the device the thread is taken from. The pulling device asks for the thread, gets it as the answer and imports it itself – the user runs the command there, so it needs no share of its own, and the other device never connects to it. The giving device only archives a thread (and removes the repository snapshot it made for it) when the device it handed that thread to reports back. A pull with `--env` also needs `env` shared there, since the `.env` files hold secrets.

### Only for some devices

```sh
devcmd allow docker --for macbook             # only the MacBook may use Docker here
devcmd allow shell --for macbook --for laptop # several devices
devcmd deny shell --for laptop                # take one device back out
devcmd deny docker                            # nobody
```

`--for` takes device names as in `devcmd devices`. Without `--for`, a share applies to all paired devices. A device only sees (in `devcmd devices`) and can only use what is shared with it.

### For a limited time

```sh
devcmd allow shell --for macbook --for-time 1h    # ends by itself after an hour
devcmd allow docker --for-time 30m                # all paired devices, for 30 minutes
devcmd allow                                      # shows "⏱ macbook ends in 52 min"
```

`--for-time` takes `30m`, `1h`, `2h30m`, `1d` or `1w`. When the time is up, the share is withdrawn for that device (a time-limited share for all devices returns to what was shared before). The check happens with every request – the background service also removes the entry from the configuration and notes it in its log. A plain `devcmd allow` or `deny` for the same device replaces the time limit. A device that already has the share without a time limit keeps it: take it back with `deny` first.

### Audit log

```sh
devcmd audit                          # who used what on this device, and when
devcmd audit --since 1d               # only the last day (1h, 1w …)
devcmd audit --device macbook --what shell
devcmd audit --json
```

```
TIME              DEVICE           WHAT       DETAIL
2026-12-18 09:12  macbook          shell      interactive shell
2026-12-18 09:40  macbook          builds     test devcmd
2026-12-18 10:02  laptop           ports      port 5432
```

Every use of a share by a paired device is recorded: shell sessions (with the command, if any), Docker connections, builds, tests and remote commands, forwarded ports and port listings, logs, received files, clipboard reads and writes, and T3 Code threads moved here or pulled from here. The same use is recorded at most once a minute (a forwarded port opens many connections). The log is `audit.jsonl` in the data folder and keeps the newest 5000 entries once it grows past 2 MB.

### Only for some projects

```sh
devcmd allow builds --project devcmd --project website   # only these repositories
devcmd deny builds --project website
devcmd allow builds                                      # all projects again
```

The name is the folder name of the repository on the device that sends the build. Other projects are refused with a message that names the command to allow them. Removing the last project turns builds off – an empty list would mean "all".

Docker and local services are **not** opened to the network: Docker keeps listening on its Unix socket only, services can stay on `127.0.0.1`. Access goes exclusively through devcmd.

## Repositories and mirrors

Every paired device can fetch from and push to the repositories this device's server publishes (`devcmd share`). When a paired device mirrors this one ([`devcmd mirror`](mirror.md)), this device also copies its working copies' local branches, stash entries and **uncommitted changes** (untracked files that are not ignored included, up to 5 MB each) into those repositories below `refs/devcmd/` – so every paired device can read them, like the published branches. Ignored files such as `.env` are never included. Turn it off with `mirror_wip = false` in `[server]`.

## Tokens and files

- Tokens are stored only in `config.toml` (mode `0600`), never in `.git/config`. git gets them through devcmd as a credential helper.
- The private key `tls-key.der` is also in the config directory with mode `0600`.
- Anyone who copies these files can impersonate this device – do not put them in backups that leave your hands.

## TUI configuration (init.lua)

`init.lua` and the modules in `lua/` next to `config.toml` configure the TUI ([Keymaps and init.lua](lua.md)). They are code like a shell rc file or Neovim's `init.lua`: full Lua 5.4 with `io` and `os`, run with your permissions, not sandboxed – only a call that runs longer than 5 seconds is stopped. They only run in the TUI you start (never in the background service, never on behalf of another device), and `devcmd tui --clean` starts without them.

devcmd never sends them to paired devices and never accepts them from one. The [dotfiles](dotfiles.md) deny list keeps the rest of the config directory (tokens, keys) out; `init.lua` and `lua/*.lua` are the exception, so you *can* sync them – but only if you add them yourself (`devcmd dotfiles add ~/.config/devcmd/init.lua ~/.config/devcmd/lua`). Then every device you sync dotfiles with can change code that runs in your TUI – the same trust you give them for a synced `.zshrc`.

## TUI plugins

Plugins (`devcmd.plugins` in init.lua, [Plugins](plugins.md)) are code from other people that runs with your permissions in the TUI – full Lua with `io` and `os`, not sandboxed, like Neovim plugins. An update runs whatever the plugin's author pushed since.

- devcmd installs only what your spec names, and only when you ask (`I`/`S` in the Plugin Explorer, `devcmd plugins install|sync`) – after showing the URLs; without a terminal the CLI needs `--yes`.
- Updates never run by themselves. `devcmd.o.plugins_autocheck = true` only fetches and reports.
- Pin plugins you do not control with `tag` or `commit`; `plugins-lock.json` records the exact commits and `restore` returns to them.
- Git runs without prompts (`GIT_TERMINAL_PROMPT=0`, SSH in batch mode); branch, tag and commit from the spec are checked so they cannot be passed to git as options; plugin names cannot leave the plugin directory.
- Plugin code only runs in the TUI you start – not in `devcmd plugins` (it reads the spec from init.lua but loads no plugin), not in the background service, never for another device. `devcmd tui --clean` starts without init.lua and plugins.
- `clean` removes only directories inside `<data dir>/devcmd/plugins`.

## Locking out a lost device

```sh
devcmd revoke old-laptop
```

The device is removed here and its tokens stop working at once. devcmd then tells every other paired device to lock it out as well; devices that are offline get the message from the background service as soon as they are reachable. The revoked devices are kept in `config.toml` (`[[revoked]]`); pairing such a device again on purpose (with a new code) lifts it.

Revoking does not take back what the device had already copied (repositories, vaults).

## Rotating keys

```sh
devcmd rotate            # new certificate and new tokens with every paired device
devcmd rotate --force    # also if devices are offline (they have to pair again)
```

Each paired device learns the new certificate fingerprint over the connection that is still pinned to the old one, and both sides switch to new tokens. The running service uses the new certificate with the next connection – no restart. Use it after `revoke` if the lost device may have had a copy of this device's config folder, or simply from time to time.

## Upgrading from older versions

Versions before encryption spoke plain HTTP. Devices paired back then have no stored fingerprint and show up in `devcmd devices` as:

```
● macbook   192.168.1.11:9420   paired before encryption – pair again (devcmd pair)
```

Update both devices (`scripts/update.sh`), then pair once more. Existing `devcmd://` remotes and vaults keep working without changes.
