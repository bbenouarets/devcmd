# Files & clipboard

Send files between your devices like AirDrop – also between macOS and Linux – and move text through the clipboard.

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

## Clipboard

```sh
devcmd clip --to macbook        # this clipboard → the MacBook's clipboard
devcmd clip --from macbook      # the MacBook's clipboard → this one
echo "$TOKEN" | devcmd clip --to macbook   # stdin instead of the clipboard
devcmd clip --from macbook > out.txt       # piped: to stdout instead of the clipboard
```

The other device has to share its clipboard: `devcmd allow clipboard` there (optionally `--for <device>`).

### Keeping it in sync

```sh
devcmd clip --sync on     # on every device that should take part
devcmd clip --sync off
```

With sync on, text you copy is sent to the paired devices that also have sync on, within about two seconds – a universal clipboard. It runs in the background service. Turning sync on also allows paired devices to set this clipboard.

## Requirements

| Platform | Clipboard tool |
| --- | --- |
| macOS | `pbcopy` / `pbpaste` (built in) |
| Linux, Wayland | `wl-clipboard` (`wl-copy`, `wl-paste`) |
| Linux, X11 | `xclip` or `xsel` |

Only text is transferred (up to 16 MB). On GNOME (Wayland) without the data-control protocol, `wl-paste` briefly opens an invisible window; if that bothers you with sync on, install `xclip` – the XWayland clipboard is shared with Wayland apps.
