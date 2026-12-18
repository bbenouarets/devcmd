# Geräte & Pairing

Geräte werden **einmal** per 6-stelligem Code verknüpft und bleiben es – auch wenn sich ihre IP-Adresse ändert. Es gibt keinen zentralen Server und keine Cloud.

## Pairing

```sh
# Gerät A – zeigt einen Code und wartet bis zu 5 Minuten
devcmd pair
#   Pairing code for laptop:   483 120

# Gerät B
devcmd pair 483120
#   ✓ Paired with laptop (192.168.1.20:9420).
```

- Gerät B sucht das Gerät mit dem Code per mDNS im lokalen Netz. Klappt das nicht (anderes Subnetz, mDNS blockiert), gib die Adresse an: `devcmd pair 483120 --host 192.168.1.20:9420`.
- Der Code gilt **5 Minuten** und für **ein** Gerät. Nach **5 falschen Eingaben** verfällt er.
- Der Code wird nie übertragen: Beide Geräte prüfen ihn per **SPAKE2** und tauschen dabei ihre Zertifikate fest aus. Details: [Sicherheit](security.md).
- In der TUI geht das Gleiche im Tab `6` Devices mit `p` (Code anzeigen) und `j` (Code eingeben).

Beim Pairing gibt jedes Gerät dem anderen ein eigenes Zugriffstoken und merkt sich den Fingerabdruck seines Zertifikats.

## Geräte anzeigen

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

Für jedes gepaarte Gerät siehst du, ob es online ist, wie viele Repositories es hat und was es teilt (Builds mit Plattform und Toolchains, Docker, Ports).

Ein Gerät lässt sich überall über seinen **Slug** (wie in `devcmd://slug/…`), seinen Anzeigenamen oder seine ID ansprechen. Der Name kommt aus `[device] name` (Standard: Hostname).

## Feste Verknüpfung trotz wechselnder IP

Der Hintergrunddienst kündigt jedes Gerät per mDNS (`_devcmd._tcp`, mit Geräte-ID) an. Ändert sich die Adresse eines gepaarten Geräts, aktualisiert devcmd sie automatisch in der Konfiguration. Git-Remotes, Vaults und Docker-Kontexte zeigen nie auf eine IP, sondern auf den Geräte-Slug – und laufen deshalb einfach weiter.

## Entkoppeln

```sh
devcmd unpair workstation
```

Entfernt die Verknüpfung auf **beiden** Seiten (falls das andere Gerät erreichbar ist) und entzieht das Token. Danach kann das Gerät nicht mehr auf dieses zugreifen.
