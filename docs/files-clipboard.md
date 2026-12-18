# Files & clipboard

Send files between your devices like AirDrop – also between macOS and Linux –, browse and fetch files of another device, and move text and images through the clipboard.

## Sending files

```sh
devcmd send report.pdf --to macbook          # one file
devcmd send screenshots/ notes.md --to pc    # folders and several files
devcmd send build.zip                        # only one paired device: no --to needed
```

- Files land in the **Downloads** folder of the other device (or `[files] dir` in its [configuration](configuration.md)), and a desktop notification says what arrived.
- **Nothing is overwritten:** an existing `report.pdf` becomes `report (2).pdf`. Folders keep their structure (`.git` folders are skipped).
- The transfer is streamed and encrypted (TLS with the pinned certificate), with progress for large files.
- Receiving is **on** by default, because files only land in the download folder. Turn it off with `devcmd deny files`, or limit it: `devcmd allow files --for macbook`.

## Browsing another device

```sh
devcmd ls macbook:                   # its home directory
devcmd ls macbook:Projects/app       # a folder (relative to its home directory)
devcmd fetch macbook:notes.md        # a file into this device's Downloads
devcmd fetch macbook:Projects/app ~/src   # a whole folder, somewhere else
```

Without anything running on the other side: it lists and sends what you ask for. In the [TUI](tui.md) press `b` on a paired device in the Devices tab – arrows and ⏎ to navigate, ⌫ to go up, ⏎ on a file or `d` on anything to fetch it into the download folder.

The other device has to share its files: `devcmd allow browse` there (optionally `--for <device>`; off by default). What it hands out:

- Only its **home directory** – `..` is refused, and symlinks that lead outside it are not followed (in fetched folders, symlinks are skipped).
- **No hidden files** (dotfiles, `.ssh`, `.env` …) unless `[browse] hidden = true` there. devcmd's own configuration and data (tokens, keys), `~/.ssh`, `~/.gnupg` and the macOS keychains are never handed out.
- On macOS, folders the system guards with a permission prompt (Desktop, Documents, Downloads, Pictures, other apps' data, iCloud Drive) only with `[browse] guarded = true` – otherwise a prompt nobody sees would block the request. With it, give the background service access when macOS asks (or Full Disk Access in System Settings › Privacy & Security).
- Fetching never overwrites: an existing name becomes `name (2)`.

## Clipboard

```sh
devcmd clip --to macbook        # this clipboard → the MacBook's clipboard
devcmd clip --from macbook      # the MacBook's clipboard → this one
echo "$TOKEN" | devcmd clip --to macbook   # stdin instead of the clipboard
devcmd clip --from macbook > out.txt       # piped: to stdout instead of the clipboard
devcmd clip --to macbook --file shot.png   # a file (text or a PNG image)
devcmd clip --from macbook --out shot.png  # save its clipboard to a file
```

**Images** travel too: a screenshot or an image copied in a browser arrives as an image on the other clipboard (PNG, up to 20 MB). When the clipboard offers both text and an image (a cell copied from a spreadsheet, a file name), the text is sent. `--text` sends and fetches text only. A device with an older devcmd only takes text – update it (`devcmd update --all`).

The other device has to share its clipboard: `devcmd allow clipboard` there (optionally `--for <device>`).

### Keeping it in sync

```sh
devcmd clip --sync on     # on every device that should take part
devcmd clip --sync off
```

With sync on, text and images you copy are sent to the paired devices that also have sync on, within about two seconds – a universal clipboard (devices with an older devcmd only get text). It runs in the background service. Turning sync on also allows paired devices to set this clipboard.

## Requirements

| Platform | Clipboard tool |
| --- | --- |
| macOS | `pbcopy` / `pbpaste` (built in) |
| Linux, Wayland | `wl-clipboard` (`wl-copy`, `wl-paste`) |
| Linux, X11 | `xclip` or `xsel` (images: `xclip`) |

macOS reads and writes images through `osascript` (built in). Text up to 16 MB, images (PNG) up to 20 MB. On GNOME (Wayland) without the data-control protocol, `wl-paste` briefly opens an invisible window; if that bothers you with sync on, install `xclip` – the XWayland clipboard is shared with Wayland apps.
