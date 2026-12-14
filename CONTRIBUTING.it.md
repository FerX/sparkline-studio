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
