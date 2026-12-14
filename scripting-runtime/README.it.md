# Processo Python di SparkLine

[English](README.md) · Italiano

La chat esegue gli script interni in un processo locale separato per ogni
richiesta. Il processo usa Monty 1.4.0 (MIT) e la stessa toolchain Rust
1.96.0 di Studio. Il workspace principale non lo compila automaticamente.

## Compilazione e verifiche locali

Dalla radice del progetto, su macOS o Linux, esegui le prove del processo
e poi l’integrazione con Studio. Se usi `CARGO_TARGET_DIR` o un bersaglio
esplicito, adegua il percorso all’eseguibile generato.

```sh
cargo +1.96.0 build --locked --manifest-path scripting-runtime/Cargo.toml
cargo +1.96.0 test --locked --manifest-path scripting-runtime/Cargo.toml
SPARKLINE_PYTHON_WORKER_TEST="$PWD/scripting-runtime/target/debug/sparkline-python-worker" \
  cargo test --locked --bin sparkline-studio assistant::python:: -- --ignored
```

Usa un percorso assoluto e un eseguibile locale verificato. Su Windows
il nome termina in `.exe`. Le prove usano richieste sintetiche senza
interrogare un modello. La prova del limite
copre anche il rifiuto della chiamata successiva all’ultima consentita.

## Protocollo 1

Ogni messaggio è un oggetto JSON su una riga terminata da LF. Studio
invia `{"version":1,"source":"app.read_scene()"}`. Il processo risponde
con messaggi `call` che contengono `sequence` e la richiesta SDK.
Per ogni chiamata Studio risponde con lo stesso numero e un campo
`result`, ad esempio `{"sequence":0,"result":{"active_page_id":42}}`.
Il processo distingue un risultato esplicito `null` dalla sua assenza.
Una risposta con il solo campo `error` oltre alla sequenza interrompe
lo script e ne riporta il motivo.

Sono ammesse al massimo 1.024 chiamate, numerate da 0 a 1.023. Il
messaggio conclusivo è `complete` oppure `error`. Il processo rifiuta
sequenze errate, risposte contraddittorie e richieste oltre il limite.
Le chiamate SDK e i passi di una proposta sono conteggi distinti.

## Bozza privata e isolamento

Studio valida metodi e parametri. `app.apply(steps)` chiede di preparare
i passi applicativi sulla bozza privata. Studio risolve gli alias su tutta
la sequenza e assegna gli identificativi. Gli errori scartano la bozza.
La pubblicazione passa dai controlli dell’app e forma una sola operazione
annullabile. Il prefisso SDK precede il codice dello script e incide sui
numeri di riga diagnostici. La chat ordinaria non mostra un editor del
sorgente. La stampa dall’interprete è disabilitata.

Studio svuota l’ambiente ereditato, limita le dimensioni dei messaggi e
controlla scadenza e annullamento. Alla fine termina il processo e ne
attende l’uscita. L’interprete non riceve accesso al filesystem o funzioni
del sistema operativo. Questi limiti non garantiscono l’isolamento a
livello di sistema operativo. Il conteggio della memoria dell’interprete
non misura tutta la memoria residente del processo.
