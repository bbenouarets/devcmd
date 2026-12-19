# Troubleshooting

## Devices

**A device shows as "offline" or cannot be found.**
Both devices must be on the same network, the firewall must allow TCP 9420 and UDP 5353 (mDNS), and the service must be running (`devcmd service status`). If mDNS does not find the device, give its address when pairing: `devcmd pair <code> --host <ip>:9420`.

**A busy device answers slowly.**
devcmd remembers how long each device usually takes to answer and waits up to five times as long (at most 30 seconds); a request that only timed out is tried once more with more patience before the device counts as offline. On a heavily loaded machine the first request after a while can still take a few seconds.

**"wrong code"**
Check the code on the other device. After 5 wrong attempts it has to show a new one (`devcmd pair`).

**"paired before encryption – pair again"**
The device was paired with a version without encryption. Update both devices and pair again, see [Security](security.md#upgrading-from-older-versions).

**"presented a different certificate than at pairing"**
Either someone is getting in between, or devcmd was set up again on the other device. Compare the fingerprint there with `devcmd devices`; only pair again once the cause is clear.

**"older devcmd? Update it" / 426 Upgrade Required**
The other device does not speak TLS yet. Update it there and run `devcmd service install`.

**"not paired" / "refuses access"**
The link was removed on the other side. Pair again.

## Git

**`git pull`/`push` fails with "Connection refused" on `127.0.0.1`.**
`devcmd://` remotes go through the local service. Check `devcmd service status`, or run `devcmd service install`.

**HTTP 502 on pull/push.**
The local service cannot reach the other device – the message after `remote: devcmd:` says why.

## Builds and Docker

**"runs an older devcmd" or 404 on builds.**
Update the other device, then run `devcmd service install` there.

**"<tool> is not installed on X"**
Install `go`, `cargo` or `dotnet` on the build device. `devcmd builder status` there shows what it finds.

**"does not share builds/Docker/ports"**
Run `devcmd allow builds|docker|ports` on the other device.

**"no Docker engine is running there"**
Start Docker on the other device.

## Handoff, shell and updates

**"no handoff for this repository"**
`devcmd pickup --list` shows what is waiting; name it: `devcmd pickup <name>`. Outside a repository, `pickup` clones instead.

**"could not fetch the handoff"**
The sending device must be online with devcmd running (the background service).

**"branch … here has commits the handoff does not have"**
Pick up into a new branch: `devcmd pickup --as <branch>-handoff`.

**"does not share a shell"**
Run `devcmd allow shell` on the other device.

**"its devcmd is too old to update remotely"**
Versions before 0.2.0 cannot be updated from another device. Update it once there (`scripts/update.sh` or the install script); after that `devcmd update --all` works.

**"devcmd was installed with Homebrew"**
Use `brew upgrade devcmd`.

**After `devcmd update --all`: "did not come back" or "still <old version>"**
The device restarts its service after the update. If it does not answer within 90 seconds, check there with `devcmd service status`; if it still runs the old version, its service did not restart – run `devcmd service install` there.

**"devcmd versions differ"**
`devcmd devices` and `devcmd status` show this when a paired device runs another version. Run `devcmd update --all`; if another device is newer, run `devcmd update` here first.

## T3 Code

**A move is refused, linking fails, or T3 Code shows certificate errors.**
Run `devcmd t3 doctor`. It checks this device and every paired device – `devcmd allow t3`, the proxy, the trusted certificates, `NODE_EXTRA_CA_CERTS` and whether T3 Code must be restarted – and prints the command that fixes each problem. See [T3 Code](t3.md#checking-the-setup).

## Vault sync

**Changes do not arrive.**
`devcmd vault list` shows the last sync and errors. Logs: `journalctl --user -u devcmd -f` (Linux) or `~/Library/Logs/devcmd.log` (macOS). Sync right away with `devcmd vault sync`.

**A note looks different than expected.**
Check open conflicts with `devcmd vault conflicts`. Older states are in the history (`git log` in the vault folder).
