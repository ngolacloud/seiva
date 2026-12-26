# Transacções e concorrência

Um caso de uso abre a sua transacção pela porta `UnitOfWork`, e as consultas do ORM que correm lá
dentro entram nela. O evento que o caso de uso publica vai na mesma. Vê
[transacções e a unidade de trabalho](../topics/data-layer/transactions.md).

## Uma parte que pode falhar

O `atomic` dentro de uma transacção é um savepoint: se falhar, só o seu trabalho é desfeito.

```rust
use seiva::orm::prelude::*;

let tagged = atomic(|| async {
    Tag::objects().create(NewTag { name: "rust".into() }).await
})
.await;
// `Err` here leaves the rest of the transaction as it was.
```

Fora de uma transacção, o `atomic` abre uma. Confirma com `Ok`, e desfaz com `Err`, com um pânico e
quando é largado a meio.

Não ignores o erro de uma instrução dentro de uma transacção: nessa altura o PostgreSQL já a abortou. A
confirmação falha com `Error::TransactionAborted`. Um savepoint é a forma de continuar.

## Escritas concorrentes

| Para proteger | Usa |
|---|---|
| Um contador ou um saldo | `update` com `F`, e a regra no `filter` |
| Uma linha lida, mudada e gravada | `@version`: a segunda gravação é um `Error::Conflict` |
| Uma linha enquanto decides | `select_for_update()`, e `nowait()` para falhar em vez de esperar |
| Uma fila com vários workers | `select_for_update().skip_locked()` |
| Uma linha por chave | Uma restrição de unicidade, e `get_or_create` |
| Uma regra sobre várias linhas | `serializable` |

A primeira é a que deves tentar primeiro. Isto nunca empresta um exemplar que não existe:

```rust
let taken = Book::objects()
    .filter(book::id.eq(id) & book::available.gt(0))
    .update(vec![book::available.set(F::col("available") - 1)])
    .await?;
if taken == 0 {
    // no copy left
}
```

Ler `available`, verificá-lo em Rust e gravá-lo emprestaria o último exemplar duas vezes.

## Serializable

Para uma regra que nenhum trinco cobre, como «fica sempre um médico de serviço»:

```rust
serializable(5, || async {
    let on_call = Doctor::objects().filter(doctor::on_call.eq(true)).count().await?;
    if on_call > 1 {
        Doctor::objects()
            .filter(doctor::id.eq(id))
            .update(vec![doctor::on_call.set(false)])
            .await?;
    }
    Ok(())
})
.await?;
```

Quando o PostgreSQL encontra um conflito, volta a correr do início, até 5 vezes neste caso. O fecho pode
então correr mais do que uma vez, por isso não envies correio a partir dele. Abre a sua própria
transacção, e é recusado dentro de outra.

## Consultas ao mesmo tempo

Fora de uma transacção, cada consulta leva uma ligação do pool, por isso estas correm juntas:

```rust
let (posts, authors) = tokio::try_join!(
    Post::objects().all().count(),
    Author::objects().all().count(),
)?;
```

Dentro de uma há uma só ligação, e elas vão à vez.

O `tokio::spawn` deixa para trás a transacção e o `Database`. Passa à tarefa o que ela precisa, ou
mantém o trabalho na mesma tarefa com `join!`.

## Réplicas de leitura

```rust
let database = Database::new(writer).with_readers([replica_1, replica_2]);
```

As leituras fora de uma transacção vão às réplicas, à vez. Uma réplica pode estar um pouco atrasada:
para uma leitura que tem de ver a última escrita, usa `on_writer()`. Uma transacção nunca sai do
servidor de escrita.

## Relacionado

- [Fazer consultas](queries.md) · [O DORM num módulo](using-from-seiva.md) · [SQL cru](raw-sql.md)

---

*Parte da [documentação do Seiva](../index.md).*
