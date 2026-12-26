# Como mudar um módulo para DORM

O [DORM](../dorm/index.md) é o ORM nativo, `seiva::orm`. Corre no pool e na transacção do sqlx, por
isso um módulo pode mudar o seu repositório e mais nada: as tabelas, as migrações, os eventos e os
casos de uso ficam. É experimental.

Num módulo novo não há nada a mudar: `seiva module new <name> --data dorm`.

## A partir de SQL próprio

Para um módulo criado com `--persist`, aqui o `tags`:

1. **Liga o ORM.** No manifesto de `infrastructure`, acrescenta `orm` às features do `seiva`.

2. **Gera as structs.** O modelo do módulo em `schema/<project>.schema` tem de descrever a tabela como
   ela está, o que num módulo feito com `--persist` já acontece:

   ```console
   $ seiva schema sync
   ```

   Escreve o `models.rs` ao lado do repositório. Acrescenta `mod models;` ao `lib.rs`.

3. **Muda o repositório, uma consulta de cada vez.** Dá-lhe um `seiva::orm::Database` feito do mesmo
   pool:

   ```rust
   let database = seiva::orm::Database::new(pool.clone());
   ```

   O SQL e o ORM trabalham na mesma transacção, por isso o módulo corre em cada passo. Vê
   [o repositório](../dorm/using-from-seiva.md#o-repositorio).

4. **Corre os testes do módulo**, contra o PostgreSQL.

O repositório que o `seiva module new` escreve é um bom modelo para copiar: cria um módulo num
projecto temporário com `--data dorm`, e vê o seu `lib.rs`.

## A partir da memória

Segue [um módulo que já existe](persist-a-module.md#um-modulo-que-ja-existe), com `--data dorm` em vez
de `--persist`.

## A partir do DORM publicado

Um projecto com o ficheiro `data/dorm.schema` usa o DORM que era um produto à parte. O Seiva já não
tem uma camada para ele, por isso o `seiva db`, o `seiva schema` e o `seiva module new --data dorm`
recusam-se a correr lá. Até mudares, há duas coisas que o mantêm a funcionar:

- **as migrações**: o seu próprio comando, `dorm migrate`, dentro de `data/`, com a base de dados em
  `DELONIX_ORM_DSN`;
- **o código**: o `seiva_persistence::dorm` da última revisão que o tem. No `Cargo.toml`, vai buscar o
  framework por git com `rev = "6019baf"`.

Os dois guardam histórias de migrações separadas, e nenhum comando passa de um para o outro. À mão:

1. Lê as tabelas como estão, com `pg_dump --schema-only`.
2. Faz com que `schema/<project>.schema` as descreva, e tira `data/` do projecto.
3. Regista-o com `seiva schema sync --baseline`.
4. Cria as tabelas `seiva_outbox` e `seiva_idempotency`, a partir
   [das tabelas do próprio framework](../topics/data-layer/migrations.md#as-tabelas-do-proprio-framework).
5. Muda `dorm_core::prelude` para `seiva::orm::prelude`, `DormUnitOfWork` para `SqlxUnitOfWork`,
   `DormOutboxPublisher` para `SqlxOutboxPublisher`, e o relay para o `SqlxOutboxRelay`.

Entrega o que resta na outbox antiga antes da mudança: o relay novo não a lê. O SQLite e o MySQL não têm
caminho, porque o `seiva::orm` só fala PostgreSQL.

## Relacionado

- [O DORM num módulo](../dorm/using-from-seiva.md) · [Migrações](../topics/data-layer/migrations.md)
- [A camada de dados](../topics/data-layer/index.md) · [Como persistir um módulo](persist-a-module.md)

---

*Parte da [documentação do Seiva](../index.md).*
