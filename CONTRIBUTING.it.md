# Contribuire a SparkLine Studio

[English](CONTRIBUTING.md) · Italiano

In una [segnalazione](https://github.com/FerX/sparkline-studio/issues) indica
revisione, sistema, risultato atteso e passi per riprodurre il problema.
Usa esempi sintetici. Per le vulnerabilità segui [SECURITY.md](SECURITY.it.md).

Mantieni ogni intervento circoscritto. Conserva la compatibilità dei progetti,
l’annullamento e la precisione numerica. Aggiungi prove di regressione e aggiorna
entrambi i cataloghi per le modifiche all’interfaccia. Usa un profilo isolato.
Non azionare macchine fisiche nei test automatici. Prima di proporre la modifica
verifica le aree interessate.

```sh
cargo test --locked --workspace
cargo test --locked --manifest-path extensions/box-design/Cargo.toml
cargo test --locked --manifest-path extensions/nesting/Cargo.toml
python3 -B -m unittest discover -s scripts
```

Consulta la [mappa dei sorgenti](docs/README.it.md) e le [licenze](NOTICE.it.md). Proponi solo contributi che hai il diritto di distribuire alle condizioni del componente.

## Primo contributo

Parti dai [prerequisiti e dalla demo isolata](README.it.md#avvio-dai-sorgenti).
Lavora in un ramo di un fork. Per una modifica ampia descrivi prima in una
segnalazione il caso d’uso e il comportamento atteso.

| Attività | File | Verifica |
| --- | --- | --- |
| Migliora una traduzione | [Inglese](assets/i18n/en.json) e [italiano](assets/i18n/it.json) | Conserva chiavi e segnaposto. Prova la stessa schermata nelle due lingue |
| Aggiungi un esempio di importazione | [Campioni](fixtures/lbrn/README.it.md) e [prove del lettore](src/lbrn_import/tests.rs) | Usa `cargo test --locked --bin sparkline-studio lbrn_import::` e confronta le dimensioni |
| Chiarisci un comando | [Pacchetti](packaging/README.it.md) | Ripeti il comando da una copia pulita e indica il sistema operativo |

## Ambito delle prove e revisione

Il workspace principale comprende app e motore. Scatole e nesting hanno prove separate.
Per modifiche ai processi segui le guide [PDF](pdf-runtime/README.it.md) e
[script](scripting-runtime/README.it.md). Usa Python 3.11 o successivo per le
prove degli strumenti. Alcune richiedono programmi specifici della piattaforma.
Il [rapporto della beta](docs/releases/783.it.md) distingue prove eseguite e aperte.

Per Rust esegui `cargo fmt --all -- --check` e
`cargo clippy --locked --workspace --all-targets` nel workspace interessato.
Evita riformattazioni estranee e spiega le prove omesse. Per l’interfaccia
mostra il risultato nell’app avviata con dati sintetici.

Apri una pull request verso main. Descrivi effetto per l’utente, problema
precedente, comandi di prova e dubbi residui. La revisione è asincrona e verifica
ambito, compatibilità, annullamento, traduzioni e provenienza. Escludi percorsi
locali, chiavi, documenti personali e registri non controllati.

## Collaborazione

Discuti le modifiche con rispetto ed esempi riproducibili. Molestie, attacchi
personali e diffusione di dati privati sono inaccettabili. Per segnalazioni
sensibili usa il canale riservato indicato in [SECURITY.md](SECURITY.it.md).
