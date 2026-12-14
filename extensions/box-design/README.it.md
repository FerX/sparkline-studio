# Scatole e cartotecnica

[English](README.md) · Italiano

Il modulo Rust genera pannelli, incastri e divisori, oltre a tracciati di
taglio e piega per cartoni ricavati da un foglio. Riceve dimensioni interne
e spessore in millimetri. L’applicazione verifica la proposta e la aggiunge
al documento in una sola operazione annullabile. Prima di produrre una serie,
verificare le tolleranze con un campione.

Dalla radice del progetto eseguire:

```sh
cargo test --locked --manifest-path extensions/box-design/Cargo.toml
```

La rappresentazione 3D serve per controllare la disposizione dei pannelli.
Non certifica l’assemblaggio fisico.
