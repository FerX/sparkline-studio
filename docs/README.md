# Mappa dei sorgenti

| Area | Punto di ingresso |
| --- | --- |
| Applicazione e finestre | [src/app](../src/app) |
| Modello e comandi annullabili | [src/document](../src/document) e [src/commands](../src/commands) |
| Motore | [engine](../engine) |
| Progettazione scatole e nesting | [Scatole](../extensions/box-design) e [nesting](../extensions/nesting) |
| Assistente facoltativo | [src/assistant](../src/assistant) |
| Processi separati | [PDF](../pdf-runtime) e [script](../scripting-runtime) |
| Test del formato LightBurn | [Campioni](audits/lightburn-766.md) |
| Distribuzione | [Pacchetti](../packaging/README.md) e [aggiornamenti](../src/updates) |

I moduli di calcolo lavorano su copie immutabili. L’applicazione controlla
la validità dei risultati prima di modificare il documento e raggruppa
le modifiche in operazioni annullabili. Le coordinate del disegno sono in
millimetri a doppia precisione. La visualizzazione non sostituisce la geometria.
