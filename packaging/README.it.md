# Pacchetti del canale stabile

[English](README.md) · Italiano

Usa una copia Git pulita e Python 3.11 o successivo. Per un archivio estratto,
inizializza prima un repository Git locale e registra il contenuto in un
commit locale. Servono Rust 1.96.0 e gli strumenti della piattaforma. Esegui
i comandi dalla radice. Per la prima compilazione serve accesso alla rete.

Prima del tag, verifica le guide con `python3 scripts/check_release_docs.py --release-tag vX.Y.Z`. Per la pubblicazione del sito aggiungi `--site /path/to/website`.

```sh
REVISION=$(cat BUILD_REVISION)
# macOS Apple Silicon
python3 scripts/build-macos-app.py --target aarch64-apple-darwin --output "dist/arm/SparkLine Studio.app"
python3 scripts/build-macos-dmg.py "dist/arm/SparkLine Studio.app" --output dist/arm/SparkLine-Studio-macOS-arm64-${REVISION}.dmg
bash packaging/portable-mac.sh "dist/arm/SparkLine Studio.app" dist/arm/SparkLine-Studio-macOS-arm64-${REVISION}-Portable.zip
# Windows x64, MinGW-w64 and 7-Zip
python3 scripts/build-windows-app.py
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
  Debian con Python 3.11 o successivo e NSIS 3.
- Per DEB e AppImage usa Debian con dpkg, squashfs-tools, desktop-file-utils,
  file, Python 3 e le librerie grafiche. Prepara una copia di /work con il runtime
  dell’architettura scelta verificato contro runtime.json prima del montaggio.
  Esegui linux-pack.sh con aarch64 o x86_64. Se la versione disponibile
  del runtime non coincide, interrompi la procedura.

  Includi AppRun, bundle-xkb.sh e xkb.sha256 in /work. Usa curl con certificati CA oppure indica in XKB_CACHE la cartella dei .deb Jammy verificati. Su ogni architettura esegui sh test-appimage.sh /percorso/file.AppImage in un contenitore Jammy isolato senza rete con --init, Xvfb, xauth, x11-utils e Mesa, senza libxkbcommon-x11-0.

## Firma Windows facoltativa

Per i sorgenti successivi alla 792 il nome del pacchetto deriva da
`BUILD_REVISION`. Il programma, i due processi di supporto e il Setup
leggono la versione del prodotto dal progetto principale.

Per lo sviluppo locale senza firma lascia assenti tutte e tre le variabili
indicate sotto. Per firmare, configura entrambe le fasi (`win.sh` e
`windows-pack.sh`) con osslsigncode, provato alla versione 2.9, e con gli
stessi valori. Una configurazione incompleta interrompe la procedura.

- `SPARKLINE_WINDOWS_SIGNER` è il percorso assoluto di un eseguibile
  esterno che riceve il file originale e il percorso di un nuovo file firmato.
  Deve terminare con codice zero solo in caso di successo.
- `SPARKLINE_WINDOWS_CA` è il percorso assoluto del file PEM con le
  autorità attendibili per la verifica.
- `SPARKLINE_WINDOWS_LEAF_SHA256` è l'impronta SHA-256 del certificato
  del firmatario in formato DER, espressa in 64 cifre esadecimali.

Le chiavi rimangono esterne. Prima di distribuire verifica anche la marca
temporale, la validità della catena e l'identità in Windows. Usa la stessa
cartella di uscita per entrambe le fasi. La seconda legge lo ZIP e il
relativo file di controllo. Controlla le firme, incorpora il programma di
rimozione firmato e firma il Setup. Le DLL di terzi rimangono invariate.

Per verificare in isolamento il rifiuto di un certificato diverso o di un file
modificato esegui `python3 -B -m unittest discover -s scripts -p test_windows_signing.py`.
La prova completa richiede MinGW, OpenSSL e osslsigncode su un sistema POSIX.
Usa un certificato temporaneo senza installarlo nel sistema.

## Aggiornamenti

Per creare gli archivi di aggiornamento usa scripts/prepare_update.py prepare
sulla cartella estratta o sul bundle macOS con il manifesto accanto.
Le chiavi private di rilascio sono escluse. Le copie locali non possono
produrre aggiornamenti accettati dalla distribuzione ufficiale.

## Microsoft Store (Windows x64)

Servono Python 3.11+, Pillow 9.1+ e `makemsix` del
[Microsoft MSIX SDK](https://github.com/microsoft/msix-packaging)
compilato con MSIX_PACK e il parser di validazione. Non serve NSIS per MSIX.
Eseguire dalla radice con gli stessi sorgenti usati per il pacchetto base.
Usare la directory che contiene lo ZIP Windows normale e il suo .sha256.

```sh
python3 -B scripts/build-windows-app.py
python3 -B scripts/windows_store.py dist --preview
```

La prova genera un MSIX non firmato con nome LOCAL-ONLY e identità fittizia.
Non distribuirlo. Per generare il pacchetto destinato allo Store, usare una
copia Git pulita e sostituire `--preview` con `--identity /percorso/identita.json`.
Il JSON esterno deve contenere solo Name, Publisher, PublisherDisplayName
(copiati esattamente da Identità prodotto in Partner Center) e DisplayName
(nome riservato). Non includere credenziali. Il parametro `--sdk` consente di
specificare il percorso di makemsix. Il controllo riapre il pacchetto
ancora privo di firma e confronta tutti i file con la cartella preparata.

La versione dello Store è 1.0.N.0, con N uguale a BUILD_REVISION (1–65535).
Incrementarla a ogni invio. La versione dell'app resta quella di Cargo.
Il marcatore microsoft-store.flag delega gli aggiornamenti allo Store.
Prima dell'invio verificare installazione e aggiornamento su Windows, eseguire
Windows App Certification Kit e seguire la [lista Microsoft](https://learn.microsoft.com/en-us/windows/apps/publish/store-readiness-checklist).
