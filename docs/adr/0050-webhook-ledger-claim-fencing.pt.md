# ADR 0050 — As escritas no ledger de webhooks ficam vedadas pelo claim que as fez

- Status: Aceite
- Data: 2026-12-04
- Decisores: NgolaCloud
- Segue: ADR 0033 (motor de entrega de webhooks)

## Contexto

O motor de entrega de webhooks (ADR 0033) corre em N réplicas sobre um só
`DeliveryLedger`. Um tick faz *claim* das linhas devidas sob um lease (30 s por
omissão): o `claim_due` marca-as `in_flight` com `lease_until = now + lease`, e
uma linha cujo lease expirou volta a poder ser reclamada. É assim que se
recuperam as linhas de um worker que caiu. Desde a 0.2.6, o tick só começa um
POST enquanto este ainda puder acabar dentro de três quartos do lease, e devolve
o resto a `Pending`.

O último quarto é folga para as escritas no ledger, e nada mais.
`DeliveryLedger::record(id, update)` não verificava o dono: escrevia a linha
fosse o que fosse que lhe tivesse acontecido desde o claim. Se uma escrita
demorasse mais do que a folga (uma base de dados lenta, uma espera pelo pool,
uma pausa), o lease expirava, outra réplica reclamava a linha e começava a
enviá-la, e a escrita tardia sobrescrevia depois a linha dessa réplica. Uma
*libertação* tardia punha uma linha em voo de volta a `Pending`, e um terceiro
claim enviava o webhook outra vez enquanto o segundo ainda o estava a enviar. Um
*retry* tardio transformava uma linha que a segunda réplica já marcara
`Delivered` num retry devido, e o webhook era enviado mais uma vez. A segurança
do lease dependia da rapidez com que a base de dados respondia.

## Decisão

**Cada claim dá à linha um token de vedação (fencing), e uma escrita no ledger só
é aplicada se a linha continuar em voo sob esse token.**

- O `ClaimToken` é um contador por linha. O `claim_due` incrementa-o em cada
  linha que reclama e devolve-o no campo novo `Delivery::claim`. Uma linha que
  nunca foi reclamada tem `ClaimToken::UNCLAIMED` (0).
- O `DeliveryLedger::record` recebe o token:
  `record(&self, id, claim: ClaimToken, update)`. Só escreve se a linha estiver
  `InFlight` **e** o seu token actual for igual a `claim`; a verificação e a
  escrita são um único passo atómico. Caso contrário devolve o novo
  `LedgerError::Fenced` e não altera nada. Um id desconhecido continua a dar
  `NotFound`.
- O motor passa a cada escrita o token do claim sob o qual está a trabalhar,
  tanto nos resultados como nas libertações. Uma escrita vedada fica registada
  em `warn` e é contada no novo `TickReport::fenced`; nunca é contada como o
  resultado que teria registado.
- Um lease expirado, por si só, não veda a escrita. Se nenhum outro claim
  levou a linha, a escrita é aplicada, o que evita um reenvio inútil.
- O ledger DORM guarda o token numa coluna nova, `claim_token BIGINT NOT NULL
  DEFAULT 0`. O `claim_due` faz `claim_token = claim_token + 1` no seu
  `UPDATE … RETURNING`, e o `record` acrescenta `AND claim_token = $7 AND status
  = 'in_flight'` ao `WHERE`. Quando nenhuma linha corresponde, uma segunda
  consulta distingue `NotFound` de `Fenced`; só corre nesse caso. O
  `delivery_migrations()` acrescenta a coluna a uma tabela existente com
  `ADD COLUMN IF NOT EXISTS`.

## Alternativas consideradas

- **Vedar pelo `lease_until`** (a coluna já existe): escrever só enquanto o
  `lease_until` for ainda o valor deste claim. Não precisa de coluna nova, mas
  dois claims podem produzir o mesmo `lease_until` quando os relógios das
  réplicas divergem ou o `now` é injectado, e liga a correcção a valores de
  relógio. Um contador não colide.
- **Um token aleatório (UUID) por claim.** Igualmente correcto, mas precisa de
  uma fonte aleatória no ledger e de uma coluna mais larga, e não é ordenado. A
  ordem é útil nos testes e nos logs ("o claim mais recente").
- **Um id de dono por réplica mais o `lease_until`.** Precisa de uma identidade
  estável da réplica na configuração, e continua a falhar quando a mesma réplica
  reclama uma linha duas vezes (a sua própria escrita tardia de um tick
  anterior).
- **Recusar qualquer escrita depois de o lease expirar.** Mais simples, mas deita
  fora resultados que mais ninguém substituiu. Um `Delivered` que chega um
  segundo atrasado causaria um reenvio sem razão.
- **Manter a API e verificar no motor** (reler a linha antes de escrever). É uma
  corrida entre ler e escrever: a linha pode ser reclamada entre a leitura e a
  escrita. A verificação tem de acontecer onde acontece a escrita.

## Consequências

- Uma escrita lenta no ledger já não sobrescreve uma linha que outro claim
  detém. A corrida da libertação que enviava um webhook duas vezes desaparece.
  Um resultado tardio já não desfaz o `Delivered` de outra réplica.
- O webhook ainda pode ser enviado duas vezes quando um lease expira **durante**
  um POST. Esse é o contrato at-least-once do ADR 0033, e o receptor
  deduplica-o pelo `webhook-id`. A vedação só garante que o ledger reflecte o
  claim mais recente.
- **Quebra de API (0.3):** o `DeliveryLedger::record` ganha um parâmetro, o
  `Delivery` ganha o campo público `claim`, o `LedgerError` ganha `Fenced` e o
  `TickReport` ganha `fenced`. Toda a implementação de `DeliveryLedger` tem de
  guardar e verificar um token. Um ledger próprio que ignore o token compila,
  mas não fica vedado. A documentação do trait enuncia o contrato, e os ledgers
  em memória e DORM são as implementações de referência.
- A tabela DORM precisa da coluna `claim_token`. O `delivery_migrations()`
  acrescenta-a com um `ALTER TABLE` idempotente. As linhas que já existem
  começam no token 0, por isso uma linha que um worker anterior à 0.3 tem em voo
  é reclamada normalmente quando o seu lease expira. Durante uma actualização
  progressiva, as escritas dos workers anteriores à 0.3 não ficam vedadas até
  estes serem substituídos.
- Garantido por testes de regressão que falham sem a vedação: os testes de
  vedação do ledger em memória e dois testes do motor em
  `crates/seiva-webhooks/tests/delivery.rs`, e o teste DORM ao vivo
  `dorm_ledger_fences_a_write_from_a_superseded_claim` contra PostgreSQL.
  Os testes do motor são:
  - `a_late_release_cannot_free_a_row_another_replica_is_sending`
  - `a_late_outcome_cannot_overwrite_the_newer_claims_result`
