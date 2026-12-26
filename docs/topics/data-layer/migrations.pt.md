# Migrações

O `seiva db` é um só conjunto de comandos sobre a ferramenta de migração da tua camada
de dados. Esta página segue o sqlx, a camada por omissão, e termina com o que muda nas
outras.

## O fluxo em sqlx

Precisa do comando `sqlx` (`cargo install sqlx-cli --no-default-features --features
rustls,postgres`; o `seiva doctor` avisa se faltar).

```console
$ export DATABASE_URL=postgres://seiva:seiva@127.0.0.1:5432/shop
$ seiva db init                 # create the database
$ seiva db dev create_notes     # an empty pair: migrations/<timestamp>_create_notes.{up,down}.sql
$ seiva db migrate              # apply what is pending, after you fill the pair in
```

O `seiva db dev` cria os dois ficheiros e pára: o SQL é teu. O `up` faz a alteração, e
o `down` desfá-la.

```sql
-- <timestamp>_create_notes.up.sql
CREATE TABLE notes_records (
    id    text PRIMARY KEY,
    title text NOT NULL
);

-- <timestamp>_create_notes.down.sql
DROP TABLE notes_records;
```

Faz commit dos dois. O `seiva db migrate` regista o que aplicou, por isso é seguro
corrê-lo em cada deploy: as migrações aplicadas são saltadas.

## A partir do esquema

Em vez de preencheres o par, deixa o esquema escrevê-lo. Altera o
`schema/<project>.schema` ([Modelos e esquema](models.md)), e depois:

```console
$ seiva schema sync --name add_total   # the pair, from what changed in the schema
$ seiva db migrate                     # after you read it
```

O comando não toca em nenhuma base de dados. Compara o esquema com o `schema/<project>.lock`,
que guarda o esquema tal como estava da última vez; faz commit desse ficheiro com a migração.
Cada módulo que mudou recebe um par só seu, e o serviço de um módulo recebe uma cópia. Uma
mudança num campo de uma struct `*Row` em Rust também é levada ao esquema:
[Como persistir um módulo](../../howto/persist-a-module.md#4-muda-a-tabela).

| Quando | O que fazer |
|---|---|
| O módulo ainda está em memória | O `seiva schema sync --module notes` cria as suas tabelas, uma só vez |
| As tabelas já existem, num projecto sem `.lock` | O `seiva schema sync --baseline` regista o esquema e não escreve SQL |
| Uma tabela ou uma coluna tem um nome novo | `--rename orders=purchases`, `--rename purchases.amount=total`. Sem isso, uma alteração que parece uma mudança de nome é recusada |
| Perdem-se dados | É recusado sem `--allow-drop`. A migração di-lo então no topo, e o seu `down` falha e explica porquê |
| Uma coluna nova é obrigatória | É recusado: as linhas que já existem não têm valor para ela. Dá-lhe um `@default`, ou torna-a opcional |
| Muda a chave de uma tabela, ou um enum perde uma etiqueta | É recusado: escreve essa migração à mão, e depois usa o `--baseline` |
| A tabela é grande | Passa o `CREATE INDEX` para um par próprio que comece por `-- no-transaction`, e fá-lo `CONCURRENTLY` |

É só para PostgreSQL.

**Corre o `seiva db migrate` uma vez por deploy.** O comando `sqlx` não pede nenhum bloqueio.
Se correrem vários ao mesmo tempo, cada migração continua a ser aplicada uma só vez e por
inteiro, mas alguns podem parar com um erro. Para migrar a partir de cada réplica ao
arrancar, usa o `sqlx::migrate!` no serviço, que pede esse bloqueio.

## As tabelas do próprio framework

Alguns adaptadores precisam de uma tabela: a outbox, as chaves de idempotência, a
auditoria, as sessões, as notificações. O `seiva::persistence::sqlx` devolve o DDL, que colas
numa migração:

```rust
for statement in seiva::persistence::sqlx::outbox_migrations() {
    println!("{statement};");
}
```

| Função | Para |
|---|---|
| `outbox_migrations` | Eventos (`SqlxOutboxPublisher` e `SqlxOutboxRelay`) |
| `idempotency_migrations` | `SqlxIdempotencyStore` |
| `audit_migrations` | `SqlxAuditSink` |
| `chained_audit_migrations` | O registo de auditoria com linhas encadeadas por hash |
| `refresh_token_migrations` | `SqlxRefreshTokenStore` |
| `notification_migrations` | A caixa de entrada (feature `notifications`) |

Podem correr de novo sobre uma tabela de uma versão anterior: o `outbox_migrations`
acrescenta então as colunas de que o relay precisa.

Uma outbox criada pela 0.6 ou antes não tem colunas para o trace de um pedido. Os eventos são entregues na
mesma; para guardar o trace, corre `sqlx migrate add -r seiva_outbox_trace` e escreve na migração:

```sql
ALTER TABLE seiva_outbox
    ADD COLUMN IF NOT EXISTS traceparent text,
    ADD COLUMN IF NOT EXISTS tracestate text;
```

## Estado e rollback

```console
$ seiva db status                         # what is applied
$ seiva db rollback                       # undo the last one
$ seiva db rollback --to 20261208120000   # undo down to a version, and keep it
```

## Nas outras camadas

| | sqlx | DORM | SeaORM |
|---|---|---|---|
| `db init` | Cria a base de dados | O mesmo | Cria o crate de migração |
| `db dev` | Escreve um par vazio; o `seiva schema sync` escreve um completo | Corre o `seiva schema sync`: um completo | Escreve um ficheiro de migração |
| `db rollback` | A última, ou `--to` | O mesmo | A última |

O DORM usa as migrações do sqlx: vê a [sua página de migrações](../../dorm/migrations.md).

## Relacionado

- [Como persistir um módulo](../../howto/persist-a-module.md) · [Modelos e esquema](models.md)
- [Múltiplas bases de dados](multiple-databases.md) · [O CLI `seiva`](../../reference/cli.md)

---

*Parte da [documentação do Seiva](../../index.md).*
