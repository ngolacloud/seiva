# Fazer consultas

Todas as consultas começam em `Model::objects()`. São preguiçosas: chegam à base de dados quando
esperas por um método terminal. Cada método devolve uma consulta nova, por isso uma base pode ser
reutilizada.

```rust
use seiva::orm::prelude::*;

let rust = Post::objects().filter(post::title.icontains("rust"));
let count = rust.clone().count().await?;
let newest = rust.order_by([post::created_at.desc()]).limit(5).all().await?;
```

Estes exemplos usam os modelos de [Esquema e modelos](schema-and-models.md).

## Ler

| Método | Dá |
|---|---|
| `all()` | Todas as linhas, num `Vec` |
| `first()`, `last()` | Um `Option`, pela ordem da consulta |
| `get()` | Exactamente uma linha. Nenhuma é `Error::DoesNotExist`, e mais do que uma é `Error::MultipleObjectsReturned` |
| `count()`, `exists()` | Quantas, e se há alguma |
| `fetch_page(size)` | [Uma página](#paginas) |
| `stream()` | Uma linha de cada vez, para um resultado que não cabe em memória. Não dentro de uma transacção |

`Post::objects().get(post::id.eq(42))` é a forma curta de um `filter` seguido de `get()`.

Sem nada para filtrar, `Post::objects().all()` é a consulta sobre a tabela toda, e ainda não as suas
linhas: `Post::objects().all().count()`, ou `.all().all()` para ler tudo.

## Filtrar

O `filter` fica com as linhas que correspondem, e o `exclude` deixa-as de fora. Junta condições com
`&`, `|` e `!`:

```rust
let q = (post::title.icontains("rust") | post::title.icontains("ferris"))
    & !post::slug.startswith("draft-");
Post::objects().filter(q).all().await?;
```

| Condição | Métodos |
|---|---|
| Comparar | `eq`, `gt`, `gte`, `lt`, `lte` |
| Um de vários, ou entre dois | `is_in([a, b])`, `range(low, high)` |
| Sem valor | `isnull(true)` |
| Texto | `contains`, `startswith`, `endswith`, `regex`, e `iexact`, `icontains`, `iendswith`, `iregex` para ignorar maiúsculas |

`filter_str("title__icontains", "rust")` é a mesma consulta a partir de um nome num texto. Um nome
que não está no modelo é um erro, por isso é seguro com um nome que vem de um pedido.

## Ordenar e limitar

```rust
Post::objects()
    .order_by([post::created_at.desc(), post::id.asc()])
    .limit(10)
    .offset(20)
    .all()
    .await?;
```

Um segundo `order_by` substitui o primeiro. Sem nenhum, aplica-se o `ordering` do modelo.

## Páginas

Para uma lista que uma pessoa percorre, usa `fetch_page` e não `offset`: uma página funda custa o
mesmo que a primeira, e uma linha acrescentada entretanto não desloca as outras.

```rust
let mut query = Post::objects().order_by([post::created_at.desc()]);
if let Some(cursor) = &request.cursor {
    query = query.after(cursor)?;
}
let page = query.fetch_page(20).await?;
// page.items, and page.next for the following request
```

O cursor é assinado, e só serve para a consulta que o fez. Dá a chave uma vez, no arranque, a partir
de um segredo do serviço: `seiva::orm::cursor::set_cursor_key(secret)`. Sem chave, o `fetch_page`
falha quando há uma página seguinte.

## Criar

```rust
let post = Post::objects()
    .create(NewPost {
        tenant: "acme".into(),
        author: ada.as_fk(),
        slug: "on-engines".into(),
        title: "On engines".into(),
        status: None, // the default of the schema
        views: None,
    })
    .await?;
```

- O `create` devolve a linha tal como ficou guardada.
- `bulk_create(rows)` insere muitas, todas ou nenhuma.
- `get_or_create(condition, new)` e `update_or_create(condition, new, changes)` também dizem se
  criaram a linha. Precisam de uma restrição de unicidade sobre o que a condição compara: com ela,
  quem chega ao mesmo tempo deixa uma só linha.
- Uma restrição de unicidade que recusa uma escrita é `Error::Unique`.

## Mudar

```rust
Post::objects()
    .filter(post::id.eq(42))
    .update(vec![post::views.set(F::col("views") + 1)])
    .await?;
```

O `update` muda todas as linhas que correspondem e devolve quantas. O `F` calcula na base de dados,
por isso não se perde nenhum incremento quando dois correm ao mesmo tempo.

Para mudar uma linha que leste, muda a struct e chama `save().await?`. Com uma coluna `@version`,
gravar por cima de uma linha que outra pessoa mudou é
[um `Error::Conflict`](transactions.md#escritas-concorrentes).

## Apagar

```rust
let removed = Post::objects().filter(post::slug.startswith("draft-")).delete().await?;
```

Num modelo com `@@softDelete` as linhas ficam, escondidas. O
`seiva::orm::db::with_deleted(future)` mostra-as, e o `with_hard_delete(future)` remove-as de vez.

## Agregados

```rust
let total = Post::objects()
    .all()
    .aggregate(vec![Aggregate::new("views", AggKind::Sum, "views")])
    .await?;

let posts_per_author = Author::objects()
    .annotate(Aggregate::new("n", AggKind::Count, "posts"))
    .values(&["name", "n"])
    .rows()
    .await?;
```

Há `Count`, `Sum`, `Avg`, `Min` e `Max`. O `values(…)` escolhe colunas, e lê-se com `rows()`, que dá
um mapa de nome para `Value` por linha.

## Inquilinos

Num modelo `@@tenantScoped`, cada leitura, mudança e remoção fica limitada ao inquilino da unidade de
trabalho, e uma linha nova leva-o consigo. Para ler fora de uma transacção, diz qual é o inquilino:

```rust
let newest = Post::objects().order_by([post::created_at.desc()]).all();
let posts = with_scope(scope, newest).await?;
```

O filtro cobre o modelo de onde a consulta parte. Não cobre as tabelas que ela junta, nem o SQL que
escreves. A [segurança ao nível da linha](../topics/data-layer/transactions.md#seguranca-ao-nivel-da-linha)
cobre ambos.

## Ver o SQL

`query.sql()?` dá o texto e os parâmetros, e não precisa de base de dados. Mostra a consulta antes dos
filtros de inquilino e de remoção suave.

## Relacionado

- [Relações](relations.md) · [Transacções e concorrência](transactions.md) · [SQL cru](raw-sql.md)

---

*Parte da [documentação do Seiva](../index.md).*
