# Contratto API

[English](api.md) · Italiano

Lo schema 3 aggiunge le zone di rispetto allo schema 2, che aveva introdotto
due misure indipendenti del materiale. Il servizio rifiuta schemi precedenti.
Usa coordinate locali alla pagina in millimetri f64, con x verso destra e y
verso il basso. Gli anelli semplici hanno chiusura implicita e almeno tre punti
finiti. Il materiale corrisponde a `Region.outer - Region.holes`.

Ogni regione usa `exact_polygon` oppure una rappresentazione conservativa con
sorgente analitica, errore massimo e impronta. Il servizio rigenera i vertici
di cerchi, ellissi e Bézier chiuse prima di iniziare. Per le Bézier usa la
suddivisione adattiva di De Casteljau e capsule sul bordo. Riduce i fori
e verifica l’inviluppo con un campionamento più fitto. Le approssimazioni
per lo schermo non sono poligoni esatti.

`NestRequest` identifica operazione, documento, revisione e lavoro e contiene
pezzi, fogli, criteri e limiti. Le quantità espandono gli identificativi in
`piece_id#1..N` e analogamente per i fogli. I membri restano solidali.

`NestOutcome` contiene trasformazioni rigide, istanze escluse, misure e verifica
indipendente, oltre all’impronta SHA-256 della richiesta JSON canonica.
Per ciascun foglio usato, `required_stock_area_mm2` somma le aree degli
ingombri trasformati con il margine su ogni lato, `(width + 2m) * (height + 2m)`.
`allocated_sheet_area_mm2` somma le aree intere dei fogli usati una sola volta.
Gli ostacoli non cambiano questi valori. Le misure non stimano costi o tempi.

## Risultato singolo

```rust
NestService.solve(
    &request,
    &CancellationToken,
    Option<&dyn ProgressSink>,
) -> Result<NestOutcome, NestError>
```

## Più proposte

```rust
NestService.solve_portfolio(
    &request,
    &NestingControl,
    Option<&dyn ProgressSink>,
) -> Result<NestPortfolioOutcome, NestError>
```

Il servizio prova da una a quattro strategie deterministiche con priorità e
rotazioni diverse. `ProgressSink::verified_proposal` pubblica solo proposte
verificate, fino a tre distinte. L’ordine considera completezza, numero
di istanze collocate, area assegnata, numero di fogli, area richiesta,
ingombro usato e numero di candidati. `max_search_time_ms = 0` elimina
la scadenza. `request_stop()` conserva i risultati verificati senza avviare
nuove prove. `request_cancel()` annulla senza restituire risultati.

Le fasi sono `prepare`, `search`, `verify` e `proposal`. Tempo e annullamento
sono controllati durante la suddivisione, la verifica, la ricerca e tra i pezzi.
Di norma un’istanza esclusa impedisce di restituire trasformazioni.

Prima di applicare i risultati l’app chiama `prepare_apply`, controlla revisione,
verifica, completezza e membri. Registra pagine, copie e trasformazioni in
una transazione annullabile e invalida il piano di lavorazione. Il modulo non
modifica il disegno né si connette alla macchina.

## Zona di rispetto del pezzo (schema 3)

`Piece.clearance` è un elenco facoltativo di regioni che si muovono
rigidamente con il pezzo senza essere materiale: ciò che il pezzo porta
fuori dal proprio contorno, per esempio una linea aperta raggruppata con
esso. Il campo è omesso nella serializzazione quando è vuoto, quindi
l’impronta di una richiesta senza rispetto dipende solo dalla versione.

- Ricerca e verificatore indipendente trattano materiale e rispetto allo
  stesso modo per collisioni, distanza fra pezzi, ostacoli e margini del
  foglio (`Piece::footprint`).
- Il rispetto non entra in `material_area_mm2` né in `shared_cut_mm`, e
  disattiva le scorciatoie per rettangoli ripetuti e triangoli accoppiati.
- Entra in `used_envelope_area_mm2` e `required_stock_area_mm2`.
- Può sovrapporsi al materiale del proprio pezzo; ogni regione deve
  comunque essere un anello valido.
- `rigid::uncovered_clearance` restituisce le regioni di rispetto che
  nessuna regione di materiale della stessa unità copre interamente.
