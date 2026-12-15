# Pacchetti per v0.2.0-beta.783

[English](README.md) · Italiano

Usa una copia Git pulita e Python 3.11 o successivo. Per un archivio estratto,
inizializza prima un repository Git locale e registra il contenuto in un
commit locale. Servono Rust 1.96.0 e gli strumenti della piattaforma. Esegui
i comandi dalla radice. Per la prima compilazione serve accesso alla rete.

```sh
# macOS Apple Silicon
python3 scripts/build-macos-app.py --target aarch64-apple-darwin --output "dist/arm/SparkLine Studio.app"
python3 scripts/build-macos-dmg.py "dist/arm/SparkLine Studio.app" --output dist/arm/SparkLine-Studio-macOS-arm64-783.dmg
bash packaging/portable-mac.sh "dist/arm/SparkLine Studio.app" dist/arm/SparkLine-Studio-macOS-arm64-783-Portable.zip
# Windows x64, MinGW-w64 and 7-Zip
python3 scripts/build-windows-app.py --output dist/SparkLine-Studio-Windows-x64-783.zip
# Linux, native architecture
python3 scripts/build-linux-app.py
```

Per Intel usa x86_64-apple-darwin, nomi separati e un Mac in grado di eseguire
i binari Intel. La firma macOS è ad hoc. Windows richiede la destinazione GNU.
L’archivio portatile macOS colloca portable.flag accanto al bundle.

## Contenitori di compilazione

Gli script shell di questa cartella sono destinati a contenitori usa e getta,
con sorgenti Git puliti montati in sola lettura in /checkout, questa cartella
in /work e una cartella vuota scrivibile in /out condivisa tra le fasi.
Usa Bash e un contenitore nuovo per ogni esecuzione. Le ricette installano
dipendenze nel contenitore e richiedono rete. Non lanciarle sulla macchina host.

- Linux ARM64 o x86_64, immagine rust:1.96.0-bookworm della stessa architettura,
  esegui linux.sh. Per la compilazione incrociata usa cross.sh in ARM64 e poi
  package-x64.sh in x86_64 sullo stesso output.
- Windows x64, esegui win.sh su rust:1.96.0-trixie ARM64. Per generare Setup
  e la variante portatile esegui windows-pack.sh in un nuovo contenitore
  Debian con Python 3, zip, unzip, file e NSIS.
- Per DEB e AppImage usa Debian con dpkg, squashfs-tools, desktop-file-utils,
  file, Python 3 e le librerie grafiche. Prepara una copia di /work con il runtime
  dell’architettura scelta verificato contro runtime.json prima del montaggio.
  Esegui linux-pack.sh con aarch64 o x86_64. Se la versione disponibile
  del runtime non coincide, interrompi la procedura.

Per creare gli archivi di aggiornamento usa scripts/prepare_update.py prepare
sulla cartella estratta o sul bundle macOS con il manifesto accanto.
Le chiavi private di rilascio sono escluse. Le copie locali non possono
produrre aggiornamenti accettati dalla distribuzione ufficiale.
