# Disposizione dei pezzi sul foglio

[English](README.md) · Italiano

Il modulo Rust calcola una disposizione su fogli finiti. L’app invia una copia
delle geometrie in millimetri, verifica che il documento sia ancora aggiornato
e applica le trasformazioni rigide con un’unica operazione annullabile.

Le quantità generano istanze con identificativi stabili. Sono disponibili pezzi
composti, rotazioni per pezzo, ostacoli, distanza e margine. Si può scegliere
se riservare i fori o collocarvi altri pezzi. La ricerca esplora più fogli e
restituisce fino a tre proposte distinte, ordinate e verificate. L’area dei fogli
assegnati e il loro numero precedono l’area minima richiesta con margini.
I rettangoli di ingombro filtrano candidati. La verifica indipendente considera
il materiale, inclusi i fori, usando poligoni e distanze in doppia precisione.

Per cerchi, ellissi e regioni di Bézier chiuse il modulo genera inviluppi
conservativi, registra l’errore e identifica la sorgente. Puoi ammettere
risultati parziali, fissare una durata, fermare la ricerca conservando il
migliore risultato verificato oppure annullarla scartando le proposte.

## Compilazione e prove

```sh
cd extensions/nesting
CARGO_BUILD_JOBS=1 CARGO_TARGET_DIR="$PWD/target" cargo test --workspace
CARGO_BUILD_JOBS=1 CARGO_TARGET_DIR="$PWD/target" cargo clippy --workspace --all-targets -- -D warnings
CARGO_BUILD_JOBS=1 CARGO_TARGET_DIR="$PWD/target" cargo build --release --bin sparkline-nesting
./target/release/sparkline-nesting solve fixtures/concave-group-holes.json
```

I comandi JSON sono `solve`, `portfolio` e `verify`. Senza percorso la CLI
legge stdin. Scrive l’avanzamento NDJSON su stderr e il risultato JSON su
stdout. Per `verify` invia `{"request": ..., "outcome": ...}`.

## Limiti


Il risultato è una disposizione valida entro i limiti di ricerca, senza
garanzia di ottimalità globale. I contorni aperti non costituiscono materiale
per le collisioni. Per le curve servono inviluppi conservativi certificati.
Vedi il [protocollo](docs/api.it.md) e le [dipendenze](THIRD_PARTY.it.md).
