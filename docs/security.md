# Sicherheit

devcmd ist für die eigenen Geräte gedacht – auch in Netzen, denen man nicht voll vertraut (Café, Hotel, Büro-WLAN). Alles, was zwischen Geräten läuft, ist verschlüsselt und an das beim Pairing gesehene Gerät gebunden.

## Überblick

| Schutz | Wie |
| --- | --- |
| Verschlüsselung | TLS 1.2/1.3 (rustls) auf Port 9420 für alle Verbindungen zwischen Geräten |
| Identität | eigenes Zertifikat pro Gerät, beim Pairing **gepinnt** (SHA-256-Fingerabdruck) |
| Pairing | SPAKE2 mit dem 6-stelligen Code, gebunden an beide Zertifikate; der Code verlässt das Gerät nie |
| Zugriff | eigenes Token pro Gerätepaar; `unpair` entzieht es |
| Freigaben | Builds, Docker und Ports sind standardmäßig **aus** und nur per `devcmd allow` einzuschalten |
| Unverschlüsselt | nur vom eigenen Rechner (Loopback); alle anderen erhalten `426 Upgrade Required` |

## Zertifikat und Pinning

Jedes Gerät erzeugt beim ersten Start ein selbst signiertes Zertifikat (`tls-cert.der`, `tls-key.der` im [Config-Ordner](configuration.md#dateien-und-ordner)). `devcmd devices` zeigt den Anfang seines Fingerabdrucks:

```
laptop  (this device)  ● online  port 9420
  certificate 4D7A 998B 8831 (encrypted connections)
```

Beim Pairing speichert jedes Gerät den vollständigen Fingerabdruck des anderen (`fp` im `[[peer]]`-Eintrag). Danach akzeptiert devcmd für dieses Gerät **nur noch genau dieses Zertifikat** – eine Zertifizierungsstelle ist nicht beteiligt.

Präsentiert ein Gerät später ein anderes Zertifikat, bricht jede Verbindung ab:

```
error: workstation is not reachable: 192.168.1.22:9420 presented a different certificate than at pairing –
someone may be intercepting the connection, or devcmd was reinstalled there (then pair again: devcmd pair)
```

Mögliche Ursachen: Jemand im Netz versucht, sich dazwischenzuschalten – oder auf dem anderen Gerät wurde der Config-Ordner gelöscht bzw. devcmd neu eingerichtet. Im zweiten Fall: Fingerabdruck dort mit `devcmd devices` prüfen und neu pairen.

## Pairing mit SPAKE2

Ein 6-stelliger Code ist kurz. Würde er oder ein Hash davon übertragen, könnte ein Mithörer ihn mitlesen bzw. offline durchprobieren. devcmd nutzt deshalb ein **PAKE** (Password-Authenticated Key Exchange):

1. Gerät B baut eine TLS-Verbindung zu A auf und merkt sich As Zertifikat (noch ungeprüft).
2. Beide führen SPAKE2 mit dem Code aus. Nur wer den Code kennt, erhält denselben Schlüssel; aus dem Mitschnitt lässt sich der Code nicht erraten.
3. Beide bestätigen den Schlüssel per HMAC **über die Fingerabdrücke beider Zertifikate**. Ein Angreifer in der Mitte hätte ein anderes Zertifikat und fiele hier auf.
4. Erst dann werden Tokens und Fingerabdrücke ausgetauscht und gespeichert.

Ein aktiver Angreifer hat pro Code höchstens 5 Versuche (Erfolgschance 5 : 1 000 000), danach verfällt der Code.

## Git über den lokalen Dienst

`git` selbst kennt keine gepinnten Zertifikate. Remotes wie `devcmd://workstation/projekt.git` werden deshalb auf den **lokalen** devcmd-Dienst umgeleitet (`http://127.0.0.1:9420/~peer/workstation/…`), der die Anfrage über die gepinnte TLS-Verbindung weiterreicht. Diese Route nimmt nur Anfragen vom eigenen Rechner mit dem eigenen Token an.

## Freigaben

| Freigabe | Was gepaarte Geräte dann können | Einschalten |
| --- | --- | --- |
| `builds` | Projektdateien schicken und dort Build-/Test-/Run-Befehle oder beliebige Befehle (`remote`) als dein Benutzer ausführen | `devcmd allow builds` |
| `docker` | die Docker-Engine voll nutzen – **entspricht Root-Rechten** auf dem Gerät | `devcmd allow docker` |
| `ports` | Dienste erreichen, die auf `localhost` dieses Geräts lauschen | `devcmd allow ports` |

`devcmd allow` ohne Argument zeigt, was geteilt wird; `devcmd deny <freigabe>` nimmt es zurück. Freigaben gelten für alle gepaarten Geräte – gib sie nur frei, wenn alle gepaarten Geräte deine eigenen sind.

Docker und lokale Dienste werden dabei **nicht** ins Netz geöffnet: Docker lauscht weiter nur auf seinem Unix-Socket, Dienste können auf `127.0.0.1` bleiben. Der Zugriff läuft ausschließlich durch devcmd.

## Tokens und Dateien

- Tokens stehen nur in `config.toml` (Rechte `0600`), nie in `.git/config`. git bekommt sie über devcmd als Credential-Helper.
- Der private Schlüssel `tls-key.der` liegt ebenfalls mit Rechten `0600` im Config-Ordner.
- Wer diese Dateien kopiert, kann sich als dieses Gerät ausgeben – nicht in Backups ins Netz legen.

## Umstieg von älteren Versionen

Versionen vor der Verschlüsselung sprachen unverschlüsseltes HTTP. Geräte, die damals gepaart wurden, haben keinen gespeicherten Fingerabdruck und erscheinen in `devcmd devices` als:

```
● macbook   192.168.1.11:9420   paired before encryption – pair again (devcmd pair)
```

Beide Geräte aktualisieren (`scripts/update.sh`), dann einmal neu pairen. Bestehende `devcmd://`-Remotes und Vaults funktionieren danach ohne Änderung weiter.
