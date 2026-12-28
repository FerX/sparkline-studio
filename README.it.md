# SparkLine Studio

[![Lascia una stella su GitHub](https://img.shields.io/github/stars/FerX/sparkline-studio?style=social)](https://github.com/FerX/sparkline-studio)
[![Scarica · Microsoft Store](https://img.shields.io/badge/Microsoft%20Store-Scarica-0078D4)](https://apps.microsoft.com/detail/9nwgh9sg5fkc?hl=it-IT)

[English](README.md) · Italiano

**v0.5.1 · Build 884** · Applicazione CAD per taglio e incisione laser su macOS, Windows e Linux.

Disegna o importa un progetto, genera scatole, disponi i pezzi sul foglio con il
nesting e controlla l’anteprima. Le connessioni AI sono facoltative e il disegno
funziona offline. Conserva gli
originali e verifica i livelli e le lavorazioni dopo ogni importazione.

Puoi salvare e ripristinare il profilo e cambiare strumento più facilmente. Le funzioni della telecamera sono sperimentali. Verifica l’allineamento sul materiale prima di tagliare.

[Download](https://sparkline.studio/download/) · [Guida](https://sparkline.studio/) · [Mappa dei sorgenti](docs/README.it.md) · [Contributi](CONTRIBUTING.it.md) · [Sicurezza](SECURITY.it.md)

Prova il [nesting di 30 pezzi](https://sparkline.studio/progetti/#series) e controlla l’anteprima con il simulatore GRBL integrato, anche senza laser. Se SparkLine ti è utile, seleziona **Star** su GitHub.

**Prima di salvare** conserva gli originali. Le versioni precedenti potrebbero non riaprire i nuovi progetti.

I file `.spark` usano il contenitore 5 e lo schema documento 40.
Le statistiche facoltative contano i profili aderenti. Una nuova adesione dopo la revoca genera un nuovo identificatore.

Sotto Curve trovi **Incastri e giunzioni** e **Costruzioni CAD**. Premi **G**
seguito da **F** per il pettine o **P** per una parallela. F3 attiva e disattiva
gli agganci. Per le quote scegli **Misura → Oggetto**.

[Note di rilascio](https://github.com/FerX/sparkline-studio/releases/tag/v0.5.1) · [Sorgenti della build](https://github.com/FerX/sparkline-studio/tree/v0.5.1)

![Disegno di una targa con orologio, testo e forme su un foglio di compensato](https://sparkline.studio/static/img/screens/it/light/main.jpg)

## Installa SparkLine Studio

Scegli il DMG per macOS, Setup.exe per Windows x64 oppure DEB o AppImage per Linux.
Per una copia portatile usa lo ZIP indicato come Portable su macOS e Windows
o l’AppImage su Linux. Le [note di rilascio](https://github.com/FerX/sparkline-studio/releases)
spiegano come scegliere l’architettura, controllare le firme e aggiornare.

[Segnala un problema](https://github.com/FerX/sparkline-studio/issues) indicando build,
sistema operativo e passi per riprodurlo. Usa un progetto di esempio senza dati personali.

## Avvio dai sorgenti

```sh
git clone https://github.com/FerX/sparkline-studio.git
cd sparkline-studio
```

Installa Git, Rustup e un compilatore C. Su macOS servono gli strumenti da
riga di comando di Xcode. Su Debian installa build-essential, pkg-config,
libdbus-1-dev e libudev-dev. Al primo avvio Cargo scarica le dipendenze.

### macOS e Linux

```sh
rustup toolchain install 1.96.0 --profile minimal
cargo run --locked --bin sparkline-studio -- --version
sparkline_demo_dir=$(mktemp -d "${TMPDIR:-/tmp}/sparkline-demo.XXXXXX") &&
  cargo run --locked --bin sparkline-studio -- --demo \
    --preferences-file "$sparkline_demo_dir/preferences.json"
```

### Windows x64 in PowerShell

Su Windows x64 usa MinGW-w64 con `gcc`,
`x86_64-w64-mingw32-gcc` e `x86_64-w64-mingw32-windres` nel `PATH`.
Seleziona la toolchain GNU anche per gli strumenti eseguiti durante la compilazione.

```powershell
rustup toolchain install 1.96.0-x86_64-pc-windows-gnu --profile minimal
$env:CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER = "x86_64-w64-mingw32-gcc"
cargo +1.96.0-x86_64-pc-windows-gnu run --locked --target x86_64-pc-windows-gnu --bin sparkline-studio -- --version
$sparklineDemoDir = Join-Path ([IO.Path]::GetTempPath()) ("SparkLine-demo-" + [guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Path $sparklineDemoDir -ErrorAction Stop | Out-Null
cargo +1.96.0-x86_64-pc-windows-gnu run --locked --target x86_64-pc-windows-gnu --bin sparkline-studio -- --demo --preferences-file (Join-Path $sparklineDemoDir "preferences.json")
```

La demo utilizza preferenze temporanee. Per importare PDF, usare script o
dettatura compila il [pacchetto completo](packaging/README.it.md) con i processi
di supporto. Usa **Salva con nome** per conservare una copia compatibile con le versioni precedenti.

## Licenza

SparkLine Studio è distribuito con licenza [AGPL-3.0-only](LICENSE), salvo
diversa indicazione. Vedi le [licenze dei componenti](NOTICE.it.md).
