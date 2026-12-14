# Fixture dei formati `.lbrn` e `.lbrn2`

[English](README.md) · Italiano

Esempi XML sintetici originali di SparkLine. Contengono solo disegni e dati
creati per i test del lettore. Si applica la licenza del progetto.

- `compact.lbrn2` contiene un gruppo affine annidato asimmetrico, geometria
  condivisa definita dopo il primo utilizzo, una cubica aperta e impostazioni
  separate per immagine e vettore dello stesso colore.
- `legacy.lbrn` usa record V/P espliciti per un contorno composto chiuso con foro.
- `smooth.lbrn2` contiene due cubiche con giunzione morbida in (10, 5) e
  ingombro di 20 × 5 mm. È un esempio sintetico del 12 dicembre 2026.
- `interface.lbrn2` contiene un rettangolo di 30 × 10 mm, un’ellisse di
  20 × 10 mm, una cubica aperta e un PNG rosso/blu di 2 × 2 pixel su
  20 × 20 mm. L’ingombro sorgente è x = 5…90 e y = 15…60 mm. Il
  test attende una pagina di 85 × 45 mm con x′ = x − 5 e y′ = 60 − y.
- `composition.lbrn2` è un esempio della 766. Pagina di 92 × 52 mm con
  rettangolo raccordato di raggio 9 mm, cerchio a sinistra e contorno
  a L a destra, raggruppati su un livello ordinario.
- [recovery.lbrn2](recovery.lbrn2) aggiunge allo stesso gruppo il tracciato
  di `smooth.lbrn2` e un PNG di 3 × 2 pixel ruotato, con due pixel ad
  alfa 128. Il recupero fra versioni
  verifica che sopravvivano tutti e cinque gli oggetti, senza lavorazioni.

Le [prove del lettore](../../src/lbrn_import/tests.rs) controllano le coordinate.
Le [provenienze dei campioni](../../docs/audits/lightburn-766.it.md) sono disponibili a parte.

| Fixture | SHA-256 |
| --- | --- |
| `smooth.lbrn2` | `a32f9f48279fce4264aae2381104b47e9c4e0525c2c20a36ba71770188b14ffc` |
| `compact.lbrn2` | `dc1590553be74979025eb20327acc1e9f18ba8a61a9a4e16464ba2b14c95c810` |
| `interface.lbrn2` | `6b4031a4ed826884f0b6082b4c1dcb921b392982bf453806e25ccf32f35e1b0b` |
| `legacy.lbrn` | `35b66838b5409080865705416d0511882695ffa165127ec5d7fa4c9c72860e82` |
| `composition.lbrn2` | `f2f1bce361dd3ec8c3233b88e0769eda2325b3bc11cc837731ff875209ff39ae` |
| `recovery.lbrn2` | `aeaa27dafcc87069b5f5930b13d972d59fa7aa2f918a6d52997e3a82ff581b86` |
