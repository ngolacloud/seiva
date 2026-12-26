# Parte 4: A camada de dados

Até agora cada módulo mantém os seus dados em memória. Nesta parte um módulo ganha uma
tabela Postgres a sério, através do sqlx, a camada de dados por omissão. O código em
`examples/shop` continua em memória, para correr sem nada instalado; o que se segue é o
que acrescentas ao teu projecto. O percurso completo, de uma tabela vazia a um serviço a
correr, está em [persistir um módulo em Postgres](../../howto/persist-a-module.md).

## Preparar e migrar

```console
$ cargo install sqlx-cli --no-default-features --features rustls,postgres   # once
$ export DATABASE_URL=postgres://seiva:seiva@127.0.0.1:5432/shop
$ seiva db init                    # creates the database
$ seiva db dev create_products     # writes an empty up/down pair in migrations/
```

Preenche o par à mão. Cada módulo fica pelas suas próprias tabelas, aqui com o nome do
módulo como prefixo:

```sql
-- the up file
CREATE TABLE catalog_products (
  id          text   PRIMARY KEY,   -- a u128 does not fit a bigint
  name        text   NOT NULL,
  price_cents bigint NOT NULL CHECK (price_cents > 0)
);
```

Depois aplica-o, e confirma:

```console
$ seiva db migrate
$ seiva db status
```

Um módulo lê e escreve apenas as suas próprias tabelas; refere-se aos dados de outro
módulo **por id** (`product_id`), nunca por um join nem por uma chave estrangeira para as
tabelas do outro. É a mesma fronteira que o código impõe — levada até à camada de dados.

## Escrever o adaptador

O domínio já define a porta, `ProductRepository`. O adaptador vai para a
`infrastructure` do módulo, e uma escrita junta-se à transacção que o caso de uso abriu:

```rust
impl ProductRepository for SqlxProductRepository {
    async fn save_product(&self, product: &Product) -> Result<(), RepositoryError> {
        let (id, name) = (product.id.to_string(), product.name.clone());
        let price = i64::try_from(product.price_cents).map_err(failed)?;
        with_current_tx(move |tx| {
            Box::pin(async move {
                sqlx::query("INSERT INTO catalog_products (id, name, price_cents) VALUES ($1, $2, $3)")
                    .bind(id)
                    .bind(name)
                    .bind(price)
                    .execute(&mut **tx)
                    .await?;
                Ok(())
            })
        })
        .await
        .map_err(failed)
    }
    // list_products and get_product read through the pool
}

fn failed(error: impl std::fmt::Display) -> RepositoryError {
    RepositoryError(error.to_string())
}
```

O `with_current_tx` encontra essa transacção sozinho, e falha se não houver nenhuma, por
isso uma escrita não consegue escapar-lhe.

## Uma transacção, uma outbox

Cada caso de uso corre numa `UnitOfWork::transaction` e publica o seu evento dentro dela
(Parte 3). O `SqlxOutboxPublisher` escreve o evento na tabela `seiva_outbox` nessa mesma
transacção, por isso o `orders.placed.v1` nunca pode ser publicado para uma encomenda que
não confirmou. (A tabela vem do `seiva::persistence::sqlx::outbox_migrations()`; põe essas
instruções numa migração tua.) Um worker entrega-o depois aos subscritores que registaste:

```rust
let relay = SqlxOutboxRelay::new(pool.clone(), "shop-api", registry, RelayPolicy::default());
let worker = WorkerConfig::new("outbox", Duration::from_millis(500)).drain_fast_at(1);
tokio::spawn(run_worker(worker, shutdown_signal(), move || {
    let relay = relay.clone();
    async move { relay.pass().await }
}));
```

Um evento que continua a falhar é repetido com um atraso crescente, e depois posto de
parte, onde o podes inspeccionar e voltar a entregar. Ver
[Mensagens e eventos](../../topics/messaging-and-events.md).

## Trocar o adaptador

Na raiz de composição, passa o `SqlxProductRepository`, o `SqlxUnitOfWork` e o
`SqlxOutboxPublisher` onde estavam os adaptadores em memória. Os casos de uso não mudam —
já programam contra as suas **portas**.

Preferes outra camada de dados? O SeaORM e o experimental [DORM](../../dorm/index.md)
encaixam nas mesmas portas; ver [a camada de dados](../../topics/data-layer/index.md).

## Seguinte

[Parte 5: Autorização entre módulos](part-5-authorization.md).

---

*Parte da [documentação do Seiva](../../index.md).*
