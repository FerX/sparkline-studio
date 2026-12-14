# Sicurezza di SparkLine Studio

SparkLine Studio è in beta. Le correzioni riguardano il ramo di sviluppo
corrente. Non sono ancora garantiti tempi di risposta o un periodo di
supporto per una versione stabile. Le vecchie copie di prova non ricevono
automaticamente correzioni di sicurezza.

## Come segnalare una vulnerabilità

1. Apri la scheda **Security and quality** del
   [repository di distribuzione](https://github.com/FerX/sparkline-studio).
   Se è disponibile **Report a vulnerability**, usa il
   [modulo riservato](https://github.com/FerX/sparkline-studio/security/advisories/new).
2. Se il modulo non è disponibile, apri una segnalazione pubblica per
   chiedere soltanto un recapito privato. Attendi la risposta prima di
   condividere dettagli. Non allegare file e non descrivere la vulnerabilità
   in pubblico.
3. Sul canale riservato indica revisione o commit, sistema operativo,
   impatto osservato e un esempio minimo con dati sintetici. Escludi
   credenziali, progetti personali, dati di clienti e registri della
   macchina. Per un problema di aggiornamento indica la versione di
   partenza, quella proposta, la piattaforma e la fase interessata.

Il 13 dicembre 2026 la lettura dell’impostazione di
`FerX/sparkline-studio` ha restituito `enabled: false`. Questa pagina
non attiva la funzione di GitHub. Prima di aprire i sorgenti occorre
verificare un canale riservato e la sua effettiva disponibilità.
Per la procedura aggiornata consulta la
[guida di GitHub](https://docs.github.com/en/code-security/how-tos/report-and-fix-vulnerabilities/report-privately).

Per gli altri difetti segui le [istruzioni per contribuire](CONTRIBUTING.md).
Gli archivi ZIP di feedback non sono cifrati e possono contenere allegati
scelti dall’utente. Controllali prima di condividerli. Per chiedere un
recapito privato non servono né un archivio né la modalità di debug.

## Aggiornamenti

Le versioni beta possono ricevere aggiornamenti dal canale GitHub del progetto.
La verifica usa una chiave pubblica Ed25519 incorporata e controlla piattaforma,
versione, scadenza, dimensioni e impronte prima dell’attivazione. La chiave
privata non è inclusa. Per le versioni portatili e i pacchetti DEB aggiorna
manualmente mantenendo una copia dei dati. Non allegare mai chiavi, file
privati o registri integrali alle segnalazioni pubbliche.
