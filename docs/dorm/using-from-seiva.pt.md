# O DORM num módulo

O `seiva::orm` pertence à camada `infrastructure`. O caso de uso programa contra as suas portas,
como em qualquer outra camada de dados, e o `seiva lint` recusa o ORM noutro sítio.

## O que o comando escreve

```console
$ seiva module new notes --data dorm --field title:string
```

| Onde | O quê |
|---|---|
| `schema/<project>.schema` | O modelo `NotesRecord`, no `namespace notes` |
| `migrations/` | A tabela `notes_records` e, da primeira vez, a outbox e as chaves de idempotência |
| `modules/notes/infrastructure/src/models.rs` | A struct do ORM, gerada a partir do esquema |
| `modules/notes/infrastructure/src/lib.rs` | O `OrmRecordRepository` |
| `apps/<project>-api/src/main.rs` | O pool, a unidade de trabalho e o relay dos eventos |

Num projecto criado com `seiva new <name> --data dorm`, dispensa o `--data` e passa `--persist`:
sem ele, um módulo começa em memória. As duas opções escrevem o mesmo.

## O repositório

```rust
use seiva::orm::prelude::*;

pub struct OrmNoteRepository {
    database: Database,
}

impl NoteRepository for OrmNoteRepository {
    async fn list(&self) -> std::result::Result<Vec<Note>, RepositoryError> {
        let rows = NotesRecord::objects().order_by([notes_record::id.asc()]).all();
        let rows = self.database.scope(rows).await.map_err(failed)?;
        rows.into_iter().map(note_from).collect()
    }
}
```

- **O `Database` diz para onde vão as consultas.** `database.scope(future)` corre nele um future.
- **Uma escrita não precisa de mais nada.** Dentro da transacção do caso de uso, entra nela.
- **O prelude traz um `Result` seu**, para os erros do ORM.
- **Guarda os modelos dentro de `infrastructure`.** O domínio tem os seus próprios tipos.

## Ligá-lo

Na raiz de composição, um pool serve para tudo:

```rust
let pool = PgPoolOptions::new().connect(&dsn).await?;
let notes = OrmNoteRepository::new(seiva::orm::Database::new(pool.clone()));
let uow = SqlxUnitOfWork::new(pool.clone());
let events = SqlxOutboxPublisher;
```

O `Database::install` faz de um deles a base por omissão de todo o processo. Prefere um `Database`
em cada repositório: assim dois módulos podem usar duas bases de dados.

## Que base de dados usa uma consulta

Por esta ordem:

1. a transacção que está aberta, da unidade de trabalho ou do `atomic`;
2. o `Database` do `scope` que a envolve;
3. o que o `install` deixou.

Sem nenhum deles, a consulta falha com `Error::NoDatabase`. Um `Database` diferente do da
transacção aberta é recusado com `Error::AnotherDatabase`.

## O manifesto

O `seiva` precisa da feature `orm`, que traz consigo a `sqlx`. Ambas precisam do Rust 1.94 ou mais
recente.

## Relacionado

- [Transacções e concorrência](transactions.md) · [Esquema e modelos](schema-and-models.md)
- [Como mudar um módulo para DORM](../howto/switch-to-dorm.md) ·
  [Uma camada de dados por serviço](../topics/data-layer/multiple-databases.md#uma-camada-de-dados-por-servico)

---

*Parte da [documentação do Seiva](../index.md).*
