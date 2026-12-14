# Provenienza delle icone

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
