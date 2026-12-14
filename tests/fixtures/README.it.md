# Dati di prova per la compatibilità

[English](README.md) · Italiano

## Persistenza dello schema 4

`schema4-processing-output.json` è stato generato il 25 ottobre 2026 con il
pianificatore dello schema 4, prima
della migrazione alle fasi di lavorazione. I disegni sintetici coprono Linea,
raster e vettori misti, Riempimento con foro, Riempimento più Linea e sagome
indipendenti. I risultati registrano hash SHA-256 dei movimenti compatti e del
G-code, conteggi e limiti dei movimenti.

Il lettore e il pianificatore dello schema successivo devono riprodurre i
byte della lavorazione. L’identità del piano può cambiare perché include la
provenienza delle fasi. Per rigenerare i risultati serve un confronto di
compatibilità con il pianificatore originario.

- SHA-256 del pianificatore precedente alla migrazione `d1ef085a7d6ac8718369659278604d8b677e804d01c57c0c935c304869f96756`.
- SHA-256 della fixture `3711b648ac2d35c9106c141b7aaece4ed644af91fdf8302bd8588d687c1e0f75`.

La rigenerazione richiede la versione originale del pianificatore.

## Trascrizioni firmware

I replay di GRBL, grblHAL e FluidNC usano i riferimenti di protocollo
indicati nei file e i simulatori dichiarati. I due campioni Falcon
per gli offset non finiti sono sintetici. Il [replay della connessione](firmware/falcon-nonfinite-origin-replay.json)
usa sei interrogazioni, terminatori `CR CR LF`, una Y finita non nulla
e una risposta parziale al secondo tentativo. Il [campione offset](firmware/falcon-nonfinite-offsets.txt)
lascia al test il momento della conferma `ok`.
