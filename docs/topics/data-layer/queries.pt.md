# Fazer consultas

Um módulo consulta através da sua **porta de repositório**, não de um handle global de
base de dados: o caso de uso mantém-se testável, e o SQL fica no adaptador.

## A porta é do domínio

O `domain` do módulo declara o que precisa, com o seu próprio erro:

```rust
pub trait RecordRepository {
    fn save(&self, record: &Record) -> impl Future<Output = Result<(), RepositoryError>> + Send;
    fn list(&self) -> impl Future<Output = Result<Vec<Record>, RepositoryError>> + Send;
}
```

Acrescenta as leituras de que os teus casos de uso precisam, como `find_by_id`. O caso
de uso invoca o trait; a `infrastructure` implementa-o.

## As escritas entram na transacção

Em sqlx, uma escrita corre por `with_current_tx`, que encontra a transacção aberta pelo
caso de uso. Fora de uma `UnitOfWork::transaction` devolve um erro em vez de escrever:

```rust
async fn save(&self, record: &Record) -> Result<(), RepositoryError> {
    let (id, title) = (record.id.to_string(), record.title.clone());
    seiva::persistence::sqlx::with_current_tx(move |tx| {
        Box::pin(async move {
            sqlx::query("INSERT INTO notes_records (id, title) VALUES ($1, $2)")
                .bind(id)
                .bind(title)
                .execute(&mut **tx)
                .await?;
            Ok(())
        })
    })
    .await
    .map_err(|error| RepositoryError(error.to_string()))
}
```

A closure é dona do que usa, e é por isso que os valores são clonados antes dela.

## As leituras vão pela pool

Uma leitura simples não precisa de transacção, por isso usa a `PgPool` que o
repositório guarda. Uma leitura que tenha de ver as escritas ainda não confirmadas do
próprio caso de uso passa também por `with_current_tx`.

## Paginação

Prefere a paginação por **keyset** (um cursor sobre uma ordem estável) ao `OFFSET`: é
estável enquanto se escrevem linhas, e a página 1000 custa o mesmo que a página 1.

```rust
let rows: Vec<(String, String)> = sqlx::query_as(
    "SELECT id, title FROM records \
     WHERE tenant_id = $1 AND ($2::text IS NULL OR id > $2) \
     ORDER BY id LIMIT $3",
)
.bind(tenant)
.bind(after)
.bind(limit)
.fetch_all(&self.pool)
.await?;
```

A página seguinte começa depois do último `id` devolvido. A
[Paginação](../pagination.md) explica como os parâmetros viajam no pedido.

## Filtra por inquilino

Cada consulta sobre dados de inquilinos nomeia o inquilino, como acima. O valor vem do
contexto de quem chama, nunca do corpo do pedido (ver
[Autorização](../authorization.md)).

## Evita uma consulta por linha

Carrega uma colecção e os seus filhos com um `JOIN`, ou com uma segunda consulta usando
`= ANY($1)`. Uma consulta dentro de um ciclo sobre linhas é o problema N+1.

## Em DORM

O adaptador constrói consultas tipadas com o `QuerySet` em vez de SQL. Ver
[a página de consultas do DORM](../../dorm/queries.md).

## Relacionado

- [Modelos e esquema](models.md) · [Transacções](transactions.md) · [SQL cru](raw-sql.md)
- [A camada de dados](index.md)

---

*Parte da [documentação do Seiva](../../index.md).*
