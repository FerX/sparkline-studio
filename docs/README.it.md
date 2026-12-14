# Mappa dei sorgenti

[English](README.md) · Italiano

[Avvio](../README.it.md) · [Contributi](../CONTRIBUTING.it.md) · [Pacchetti](../packaging/README.it.md)

| Area | Punto di ingresso |
| --- | --- |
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
