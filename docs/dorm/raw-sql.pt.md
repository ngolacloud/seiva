# SQL cru

Quando uma consulta não cabe no ORM, escreve-a. Corre no mesmo sítio que as outras: na transacção que
está aberta, ou então no `Database` do âmbito.

## Linhas de qualquer forma

```rust
use seiva::orm::{db, Value};

let rows = db::sql(
    "SELECT title, views FROM posts WHERE tenant = $1 ORDER BY views DESC LIMIT 3",
    &[Value::Text(tenant)],
)
.await?;
for row in &rows {
    let title: String = row.try_get(0)?;
    let views: i32 = row.try_get(1)?;
}
```

O `db::execute` é para uma instrução sem linhas, e devolve em quantas tocou.

## Linhas de um modelo

```rust
let posts = Post::objects()
    .raw("SELECT * FROM posts WHERE title % $1", &[Value::Text(term)])
    .await?;
```

As colunas têm de vir pela ordem do modelo.

## Com o próprio sqlx

O `seiva::persistence::sqlx::with_current_tx` dá a um repositório a transacção que o ORM está a usar, por isso o
`query_as!`, o `COPY` e o resto do sqlx estão à mão. Vê [SQL cru](../topics/data-layer/raw-sql.md) em
sqlx.

Não chames o ORM dentro desse fecho: ele tem a única ligação da transacção, e a consulta falha com
`Error::Config`. Usa o `tx` que ele te dá, ou corre a consulta antes ou depois dele.

## A que estar atento

- **Liga os valores**: `$1` no texto e o valor na lista. Nunca `format!`.
- **Nenhum filtro é acrescentado.** Escreve tu o inquilino e o `deleted_at`, como acima.
- Tanto o `sql` como o `execute` correm no servidor de escrita, e não numa réplica.

## Relacionado

- [Fazer consultas](queries.md) · [Transacções e concorrência](transactions.md)

---

*Parte da [documentação do Seiva](../index.md).*
