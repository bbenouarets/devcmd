# Fehlerbehebung

## Geräte

**Ein Gerät ist „offline" oder wird nicht gefunden.**
Beide Geräte müssen im selben Netz sein, die Firewall muss TCP 9420 und UDP 5353 (mDNS) erlauben, und der Dienst muss laufen (`devcmd service status`). Findet mDNS das Gerät nicht, beim Pairing die Adresse angeben: `devcmd pair <code> --host <ip>:9420`.

**„wrong code"**
Code auf dem anderen Gerät prüfen. Nach 5 falschen Eingaben muss dort ein neuer angezeigt werden (`devcmd pair`).

**„paired before encryption – pair again"**
Das Gerät wurde mit einer Version ohne Verschlüsselung gepaart. Beide Geräte aktualisieren und neu pairen, siehe [Sicherheit](security.md#umstieg-von-älteren-versionen).

**„presented a different certificate than at pairing"**
Entweder schaltet sich jemand dazwischen, oder devcmd wurde auf dem anderen Gerät neu eingerichtet. Fingerabdruck dort mit `devcmd devices` vergleichen; nur wenn die Ursache klar ist, neu pairen.

**„older devcmd? Update it" / 426 Upgrade Required**
Das andere Gerät spricht noch kein TLS. Dort aktualisieren und `devcmd service install` ausführen.

**„not paired" / „refuses access"**
Die Verknüpfung wurde auf der anderen Seite entfernt. Neu pairen.

## Git

**`git pull`/`push` schlägt mit „Connection refused" auf `127.0.0.1` fehl.**
`devcmd://`-Remotes laufen über den lokalen Dienst. `devcmd service status` prüfen bzw. `devcmd service install`.

**HTTP 502 beim Pull/Push.**
Der lokale Dienst erreicht das andere Gerät nicht – die Meldung nach `remote: devcmd:` nennt den Grund.

## Builds und Docker

**„runs an older devcmd" oder 404 bei Builds.**
Das andere Gerät aktualisieren, dann dort `devcmd service install`.

**„<tool> is not installed on X"**
`go`, `cargo` bzw. `dotnet` auf dem Build-Gerät installieren. `devcmd builder status` zeigt dort, was gefunden wird.

**„does not share builds/Docker/ports"**
Auf dem anderen Gerät `devcmd allow builds|docker|ports`.

**„no Docker engine is running there"**
Docker auf dem anderen Gerät starten.

## Vault-Sync

**Änderungen kommen nicht an.**
`devcmd vault list` zeigt letzten Sync und Fehler. Logs: `journalctl --user -u devcmd -f` (Linux) bzw. `~/Library/Logs/devcmd.log` (macOS). Mit `devcmd vault sync` sofort synchronisieren.

**Eine Notiz sieht anders aus als erwartet.**
Offene Konflikte mit `devcmd vault conflicts` prüfen. Ältere Stände liegen in der Historie (`git log` im Vault-Ordner).
