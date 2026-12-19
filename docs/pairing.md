# Devices & pairing

Devices are linked **once** with a 6-digit code and stay linked – even when their IP address changes. There is no central server and no cloud.

## Pairing

```sh
# Device A – shows a code and waits for up to 5 minutes
devcmd pair
#   Pairing code for laptop:   483 120

# Device B
devcmd pair 483120
#   ✓ Paired with laptop (192.168.1.20:9420).
```

- Device B looks for the device showing the code via mDNS on the local network. If that fails (different subnet, mDNS blocked), give the address: `devcmd pair 483120 --host 192.168.1.20:9420`.
- The code is valid for **5 minutes** and for **one** device. After **5 wrong attempts** it expires.
- The code is never sent: both devices check it with **SPAKE2** and pin each other's certificates in the process. Details: [Security](security.md).
- In the TUI, the Devices tool (`␣d`) does the same with `p` (show code) and `e` (enter code).

While pairing, each device gives the other its own access token and stores the fingerprint of its certificate.

## Listing devices

```sh
devcmd devices
```

```
laptop  (this device)  ● online  port 9420
  certificate 4D7A 998B 8831 (encrypted connections)

Paired devices:
  ● workstation   192.168.1.22:9420   online · 3 repositories · builds linux/x86_64 (go, cargo, dotnet) · docker · ports

Nearby, not paired:
  ◆ raspberry     192.168.1.40:9420
```

For each paired device you see whether it is online, how many repositories it has and what it shares (builds with platform and toolchains, Docker, ports).

A device can be named everywhere by its **slug** (as in `devcmd://slug/…`), its display name or its ID. The name comes from `[device] name` (default: hostname).

## A stable link despite changing IPs

The background service announces every device via mDNS (`_devcmd._tcp`, with the device ID). When the address of a paired device changes, devcmd updates it in the configuration automatically. Git remotes, vaults and Docker contexts never point to an IP but to the device slug – so they simply keep working.

## Unpairing

```sh
devcmd unpair workstation
```

Removes the link on **both** sides (if the other device is reachable) and revokes the token. Afterwards that device can no longer access this one.
