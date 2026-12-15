# Mappa dei sorgenti

[English](README.md) · Italiano

[Avvio](../README.it.md) · [Contributi](../CONTRIBUTING.it.md) · [Pacchetti](../packaging/README.it.md)

| Area | Punto di ingresso |
| --- | --- |
| Costruzioni e incastri | [Geometria](../src/cad.rs), [comandi](../src/commands/cad.rs) e [interfaccia](../src/app/cad_tools.rs) |
| Applicazione e finestre | [src/app](../src/app) |
| Modello e comandi annullabili | [src/document](../src/document) e [src/commands](../src/commands) |
| Motore | [engine](../engine) |
| Progettazione scatole e nesting | [Scatole](../extensions/box-design/README.it.md) e [nesting](../extensions/nesting/README.it.md) |
| Assistente facoltativo | [src/assistant](../src/assistant) |
| Processi separati | [PDF](../pdf-runtime/README.it.md) e [script](../scripting-runtime/README.it.md) |
| Test del formato LightBurn | [Campioni](audits/lightburn-766.it.md) |
| Prove | [Compatibilità](../tests/fixtures/README.it.md), [centri SVG](../fixtures/svg_centers/README.it.md), [ritaglio](../fixtures/symbol-clipping/PROVENANCE.it.md) e [importazione](../fixtures/lbrn/README.it.md) |
| Distribuzione | [Pacchetti](../packaging/README.it.md) e [aggiornamenti](../src/updates) |

I moduli di calcolo lavorano su copie immutabili. L’applicazione controlla
la validità dei risultati prima di modificare il documento e raggruppa
le modifiche in operazioni annullabili. Le coordinate del disegno sono in
millimetri a doppia precisione. La visualizzazione non sostituisce la geometria.

## Leggere i moduli principali

- Il [runtime](../src/machine/runtime.rs) gestisce lo stato della sessione. Le [prove](../src/machine/runtime/tests.rs) usano trasporti simulati.
- L’[interfaccia macchina](../src/app/machine_ui.rs) presenta lo stato. I [moduli di prova](../src/app/machine_ui) coprono posizione, visualizzazione e uso quotidiano.
- Il [documento](../src/document/mod.rs) gestisce dati e cronologia. Vedi [persistenza](../src/document/tests.rs) e [identità della tavolozza](../src/document/palette_identity_tests.rs).

## Provenienza del motore

[core-origin.json](../evidence/core-origin.json) identifica la copia del motore precedente all’apertura. Il commit di origine è un riferimento storico del manutentore e non è risolvibile in questo repository. Puoi controllare i quattro file togliendo il prefisso storico `core/` e confrontando le impronte SHA-256. Il [rapporto della beta](releases/770.it.md) contiene il comando.
