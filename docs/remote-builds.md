# Remote Builds

Baue, teste oder starte das Projekt im aktuellen Ordner auf einem gepaarten Gerät – etwa auf der stärkeren Workstation, oder um native Binaries für deren Betriebssystem zu bekommen. Unterstützt werden **Go**, **Rust** und **C#**.

## Build-Gerät freigeben

Auf dem Gerät, das bauen soll, einmalig:

```sh
devcmd allow builds          # gleichbedeutend: devcmd builder on
devcmd builder status        # gefundene Toolchains, Arbeitsordner
```

> Builds führen Code der gepaarten Geräte als dein Benutzer aus. Deshalb ist die Freigabe standardmäßig aus.

## Bauen, testen, starten

```sh
devcmd build                    # baut auf dem Gerät, das Builds annimmt
devcmd build --on workstation -r   # Release-Build auf einem bestimmten Gerät
devcmd test -- -v               # Argumente nach -- gehen an go/cargo/dotnet
devcmd run -- --port 8080       # bei run gehen sie an das Programm
devcmd remote --on workstation -- 'make all && ./check.sh'   # beliebiger Befehl
```

| Option | Wirkung |
| --- | --- |
| `--on <gerät>` | Build-Gerät wählen. Ohne: das einzige erreichbare Gerät, das Builds annimmt und die Toolchain hat |
| `-r`, `--release` | Release-Build |
| `--lang go\|rust\|csharp` | Sprache erzwingen |

## Sprachen

| Sprache | erkannt an | `build` | `test` | `run` | Binaries |
|---|---|---|---|---|---|
| Go | `go.mod` | `go build ./...` (`-r`: `-trimpath -ldflags=-s -w`) | `go test ./...` | `go run .` | alle `main`-Pakete |
| Rust | `Cargo.toml` | `cargo build` (`-r`: `--release`) | `cargo test` | `cargo run` | Programme und Bibliotheken aus `target/<profil>` (auch `--target`) |
| C# | `*.csproj`, `*.sln` | `dotnet build` (`-r`: `-c Release`) | `dotnet test` | `dotnet run` | `bin/<Konfiguration>/` je Projekt |

Die nächstgelegene Projektdatei oberhalb des aktuellen Ordners entscheidet.

## Ablauf

- **Übertragung:** alle Dateien, die git nicht ignoriert – auch ungespeicherte Änderungen, ohne Commit. Das Build-Gerät hält pro Gerät und Projekt einen Arbeitsordner; es wandern nur geänderte Dateien, inkrementelle Builds bleiben schnell.
- **Ausgabe:** live, mit Farben. Der Exit-Code wird übernommen – `devcmd test` funktioniert in Skripten wie ein lokaler Aufruf.
- **Ergebnis:** Nach einem erfolgreichen `build` liegen die Binaries in `.devcmd/out/<gerät>/`, nativ für das Build-Gerät gebaut (z. B. `linux/x86_64`). `.devcmd/` wird über `.git/info/exclude` aus git herausgehalten.
- **Abbrechen:** Ctrl-C beendet den Job auf dem anderen Gerät mitsamt allen gestarteten Prozessen.
- **Toolchains:** Der Dienst findet `go`, `cargo` und `dotnet` über den `PATH` der Login-Shell und die üblichen Installationsorte. `devcmd devices` zeigt für jedes Gerät Plattform und Toolchains.

## Aufräumen und abschalten

```sh
devcmd builder clean     # Arbeitsordner löschen
devcmd builder off       # keine Builds mehr annehmen (= devcmd deny builds)
```

## Grenzen

- `run` leitet keine Eingaben (stdin) weiter.
- Es gibt keine automatische Cross-Compilation für das eigene Betriebssystem. Ziel ist die Plattform des Build-Geräts, oder explizit `--target` (Rust) bzw. `GOOS`/`GOARCH` über `devcmd remote`.
