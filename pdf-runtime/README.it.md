# Processo PDF di SparkLine

[English](README.md) · Italiano

Il processo PDF separato usa Rust 1.96 come l’applicazione.

Compilazione locale: `cargo +1.96.0 build --locked --manifest-path pdf-runtime/Cargo.toml`.
Test: `cargo +1.96.0 test --locked --manifest-path pdf-runtime/Cargo.toml`.
Il normale gate del workspace non compila questo worker: deve essere verificato e
incluso esplicitamente dai packager prima di qualsiasi consegna PDF.

Il protocollo 2 riceve su stdin un oggetto JSON fino a EOF,
`{ "version":2, "pdf_base64":"..." }`. Il processo risponde in NDJSON.
Gli eventuali messaggi `progress` precedono un solo `report` oppure
`error`. Ogni messaggio include `"version":2`. I tipi di messaggio
e i limiti sono definiti in [src/protocol.rs](src/protocol.rs).
Il report contiene hash SHA-256 originale e pagine ordinate. Ogni pagina espone
geometrie vettoriali f64mm, bitmap RGBA con matrice pixel→mm, conteggio glifi in
contorni e motivi di incompatibilità. Una pagina con problemi non contiene oggetti
parziali adottabili. Il parent deve validare nuovamente il report e il documento.

Dominio corrente: linee/cubiche/riempimenti nonzero/evenodd, stroke solidi butt/miter
con scala uniforme, immagini RGB/grigio e stencil con alpha compatibile, glifi da
font incorporati, Form annidati e clip convessi dimostrati ridondanti. Elementi
con clip effettivi, gradienti, pattern, trasparenza vettoriale, colori ICC/CMYK,
font mancanti/Type3 e annotazioni hanno un errore esplicito per pagina.
Nessun font di sistema, sostituto implicito o rasterizzazione globale.
I colori ammessi vengono rappresentati nel formato RGB8 del documento.

I limiti su file, istruzioni, elementi, risorse e pixel non costituiscono una
promessa di limite RSS del decoder. Il parent deve chiudere stdin, controllare
progresso/scadenza/annullamento, terminare e raccogliere il processo e rifiutare
risultati obsoleti. Il parent src/pdf_io/process.rs applica questi controlli.

Le due dipendenze vendorizzate conservano licenze e manifesti originali della versione 0.9.0.
`vendor/patch-provenance.json` e la patch registrano tutte le differenze; eseguire
`scripts/check_pdf_vendor.py` dalla radice. Il progetto engine/ non viene modificato.

Il report di ogni pagina include intervalli di primitive e parent per Form e
contenuti marcati. Ogni invocazione di un Form riusato ha una propria identità;
l’host valida la gerarchia e crea contenitore pagina e sottogruppi senza applicare
nuovamente le trasformazioni. I livelli opzionali non supportati sono rifiutati
con motivo esplicito. Identità: `SparkLine PDF worker protocol2 Hayro0.9.0 source-preserve3`.
