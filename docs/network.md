# Network: outside the LAN, wake & status

## Devices outside the local network

Paired devices find each other with mDNS in the local network. Elsewhere – the MacBook in a café, the workstation at home – devcmd needs a route: **Tailscale**, WireGuard, another VPN or a fixed address.

```sh
devcmd address workstation workstation.tail1234.ts.net   # Tailscale MagicDNS name
devcmd address workstation 100.101.102.103:9420          # IP with port
devcmd address workstation                                # show all addresses
devcmd address workstation 100.101.102.103:9420 --remove
```

How devcmd finds a device:

1. its last known address,
2. mDNS in the local network,
3. the addresses set with `devcmd address`,
4. the other addresses the device reported about itself (all its network interfaces, e.g. its Tailscale IP) – learned automatically while both are in the same network.

So with Tailscale on both devices it usually just works: devcmd already knows the `100.x` address and tries it when the LAN address does not answer. The background service checks every few minutes; commands look on their own when a device does not answer.

**Security does not change:** the certificate pinned at pairing is checked on every address. An address that leads to another device is rejected. The port (default 9420) has to be reachable through the VPN; do not open it to the internet.

## Wake-on-LAN

```sh
devcmd wake workstation          # sends the magic packet and waits until it is online
devcmd wake workstation --no-wait
```

devcmd learns the MAC address of each paired device while it is online (`devcmd address <device>` shows it). Remote builds wake a sleeping build device automatically before they give up.

Wake-on-LAN has to be enabled on the sleeping device: in BIOS/UEFI and the network driver on PCs (`ethtool -s <iface> wol g` on Linux), *Wake for network access* in the energy settings on macOS. It works within the local network (broadcast); across a VPN it usually does not.

## Status

```sh
devcmd status                # this and all paired devices
devcmd status workstation
```

```
DEVICE                          CPU                 MEMORY                   DISK       UP      POWER  JOBS
workstation (this)           4% ×16       9.1 GB / 31.2 GB            412 GB free    3d 2h          –     1
macbook                     12% ×10       11 GB / 16.0 GB             88 GB free   5h 12m      🔋 64%     0
```

CPU is the 1-minute load average relative to the number of cores; disk is the file system of the home directory. POWER shows the battery (`⚡` plugged in, `🔋` on battery), JOBS the build jobs running for other devices – both count for [`--on auto`](overview.md#battery-awareness-and---on-auto). [`devcmd dashboard`](overview.md#dashboard) adds containers, dev servers and vaults. The **Devices** tab of the TUI shows the same for the selected device. Only paired devices get these numbers.
