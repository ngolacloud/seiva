# Transacções e a unidade de trabalho

Um caso de uso que altera dados corre dentro de **uma transacção**, através da porta
`UnitOfWork`, por isso a aplicação diz o que é atómico sem nomear uma base de dados.

## A porta `UnitOfWork`

```rust
unit_of_work
    .transaction(scope, || async {
        repository.save(&record).await?;                // the change
        events.publish("notes.created", &data).await?;  // its event, same transaction
        Ok(())
    })
    .await?;
```

`Ok` faz commit; `Err` desfaz tudo, incluindo o evento.

## O âmbito

O primeiro argumento diz de quem são os dados em que a transacção mexe:

- `Scope::tenant("acme")` — um inquilino. Devolve `None` para um nome vazio.
- `Scope::Global` — nenhum inquilino: uma tabela de sistema, um trabalho sobre tudo.

Num pedido, tira-o de quem chama: `ctx.scope()` é o inquilino do principal autenticado,
e `None` quando não há inquilino. Nesse caso recusa o pedido, em vez de recorrer a
`Global`. O `seiva lint` rejeita um `Scope::Global` literal num caso de uso, a menos
que a linha leve `// seiva:allow-global`.

## Em sqlx

O `SqlxUnitOfWork::new(pool)` abre uma transacção real e disponibiliza-a ao repositório
por `with_current_tx` ([fazer consultas](queries.md)). O repositório não recebe nenhum
handle de transacção, por isso a sua porta fica livre de tipos da base de dados.

**Uma instrução que falha perde a transacção toda, mesmo que ignores o erro.** O PostgreSQL
não guarda nada depois dela, por isso `transaction` responde com um erro e não com `Ok`.
Quando a falha é esperada, corre a instrução num savepoint:

```rust
let mut savepoint = sqlx::Acquire::begin(&mut **tx).await?;
let saved = sqlx::query(INSERT).bind(id).execute(&mut *savepoint).await;
match saved {
    Ok(_) => savepoint.commit().await?,
    Err(_) => savepoint.rollback().await?, // the rest of the transaction goes on
}
```

O mesmo vale em SeaORM, onde o savepoint é `txn.begin()`.

## A outbox transaccional

O `SqlxOutboxPublisher` escreve o evento na tabela `seiva_outbox` na mesma transacção: a
alteração e o seu evento ficam guardados juntos, ou nenhum fica. Publicar fora de uma
transacção é um erro. O `SqlxOutboxRelay` entrega os eventos depois; sem ele ficam na
tabela. Ver [mensageria e eventos](../messaging-and-events.md).

## Segurança ao nível da linha

Um `WHERE tenant_id` esquecido mostra as linhas de um inquilino a outro. O PostgreSQL
pode recusá-lo por si:

```rust
use seiva::persistence::sqlx::rls::{tenant_policy_sql, BypassAccess, RlsConfig, RlsUnitOfWork};

let config = RlsConfig::new();
// paste these statements into a migration
for statement in tenant_policy_sql("orders", "tenant_id", None, BypassAccess::None, &config)? {
    println!("{statement};");
}
// and use this unit of work instead of `SqlxUnitOfWork`
let unit_of_work = RlsUnitOfWork::new(pool, config)?;
```

O `RlsUnitOfWork` diz à base de dados a que inquilino pertence cada transacção, e a
política esconde as linhas de todos os outros. Um superutilizador, ou um papel com
`BYPASSRLS`, ignora as políticas: liga-te com um papel normal, ou nomeia um com `RlsConfig::role`. As
leituras têm de passar
também pela unidade de trabalho, porque uma leitura directa da pool não leva inquilino e
não encontra nada.

## Mantém a transacção curta

Não chames outro serviço nem envies email dentro dela: os bloqueios de linha duram tanto
como a chamada mais lenta. Publica um evento e reage a ele, ou
[põe um trabalho na fila](../durable-jobs.md).

## Quando a rede ou o primário desaparecem

O `connect` espera 30 segundos por uma ligação e, por uma resposta, tanto como o sistema
operativo. O `connect_with` recebe os dois limites:

```rust
let limits = PoolLimits::default()
    .acquire_timeout(Duration::from_secs(5))
    .network_timeout(Duration::from_secs(10));
let pool = connect_with(&config, limits).await?;
```

O limite da rede fecha uma ligação cujo servidor deixou de responder, e a instrução termina com
um erro. Uma instrução lenta num servidor que responde não é cortada. As ligações passam então
por um retransmissor dentro do processo, por isso usa-o onde perder a rede é um caso real.

- Um commit que não teve resposta é um `CommitOutcomeUnknown`: os dados podem lá estar ou não.
  Verifica antes de repetir o trabalho. Qualquer outro erro da unidade de trabalho significa que
  nada foi guardado.
- Depois de uma troca de primário, a pool fecha as ligações ao antigo, que já não aceita
  escritas. Uma pool sobre uma réplica de leitura mantém as suas.

## Relacionado

- [Fazer consultas](queries.md) · [Mensageria e eventos](../messaging-and-events.md)
- [A camada de dados](index.md) · [ADR 0044 — RLS nativo](../../adr/0044-native-rls.md)

---

*Parte da [documentação do Seiva](../../index.md).*
