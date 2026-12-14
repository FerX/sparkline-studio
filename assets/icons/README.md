# Icon sources

English · [Italiano](#italiano)

The top-level icons are SparkLine artwork distributed under GPL-3.0 since
October 25, 2026. `PROVENANCE.json` records the collection. Menu icons also
use custom paths in `src/app/icons.rs`.

The three repeat icons come from FreeCAD Draft. See the [credits](freecad/NOTICE.txt)
and [provenance](freecad/PROVENANCE.json) for the applicable terms and digests.

SparkLine drew the Text and Image edit-menu paths on October 27, 2026.
The `action-*.svg` family dates to October 29, 2026 and covers file,
history, clipboard and rotation commands.

`SparkLine.png` is the 256 px rendering of `SparkLine.icns`. The app embeds
the PNG and macOS uses the ICNS file. `SparkLine.ico` contains 32-bit BGRA
bitmaps at 16, 24, 32, 48 and 64 px, scaled with Lanczos and masked for
transparency. The 256 px entry uses the original PNG. MinGW embeds the icon
in the Windows executable.

## Italiano

Provenienza delle icone

Le icone nella cartella principale derivano dal lavoro SparkLine e
sono distribuite nel progetto dal 25 ottobre 2026 sotto GPL-3.0.
`PROVENANCE.json` registra l’inventario di questa raccolta. Le icone
dei menu in `src/app/icons.rs` usano anche tracciati propri.

Le tre icone delle ripetizioni provengono da FreeCAD Draft. Le
ricevute della sottocartella indicano licenza, attribuzione e impronte.
[Attribuzione](freecad/NOTICE.txt) · [Provenienza](freecad/PROVENANCE.json).

Le icone dei menu di modifica per Testo e Immagine sono tracciati
SparkLine in `src/app/icons.rs` del 27 ottobre 2026. La famiglia
`action-*.svg` è stata disegnata per SparkLine il 29 ottobre 2026,
per i comandi di file, cronologia, appunti e rotazione.

`SparkLine.png` è la resa a 256 px dell’icona `SparkLine.icns`.
La GUI incorpora il PNG e il pacchetto macOS usa il file ICNS.

`SparkLine.ico` deriva dallo stesso PNG. Include bitmap BGRA a 32 bit
da 16, 24, 32, 48 e 64 px, ridimensionate con Lanczos e dotate di
maschera di trasparenza. La variante 256 px usa il PNG originale.
Il compilatore di risorse MinGW lo incorpora nell’eseguibile Windows.
