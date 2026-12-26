# Esquema e modelos

Descreves as tabelas de cada módulo em `schema/<project>.schema`. A partir dele, o `seiva schema sync`
escreve a migração e as structs do ORM.

## Um esquema

```
namespace blog {
  enum Status { draft published }

  model Author {
    id    Int    @id @default(autoincrement())
    name  String @unique @db.VarChar(120)
    posts Post[]
  }

  model Post {
    id        Int      @id @default(autoincrement())
    tenant    String   @db.VarChar(63)
    author    Author   @relation(onDelete: Cascade)
    slug      String   @db.VarChar(80)
    title     String
    status    Status   @default(draft)
    views     Int      @default(0)
    version   Int      @version
    createdAt DateTime @default(now())

    @@tenantScoped
    @@unique([tenant, slug])
  }
}
```

Um `namespace` guarda os modelos de um módulo. Uma relação nunca sai dele: para apontar para outro
módulo, guarda o id num campo simples.

## Tipos

| Esquema | Rust | PostgreSQL |
|---|---|---|
| `Int` | `i32`, ou `i64` com `autoincrement()` | `integer`, `bigint` |
| `BigInt` | `i64` | `bigint` |
| `Float` | `f64` | `double precision` |
| `Decimal` | `Decimal` | `numeric` |
| `String` | `String` | `text`, ou `varchar(n)` com `@db.VarChar(n)` |
| `Boolean` | `bool` | `boolean` |
| `DateTime` | `DateTime<Utc>` | `timestamptz` |
| `Uuid` | `Uuid` | `uuid` |
| `Json` | `serde_json::Value` | `jsonb` |
| `Bytes` | `Vec<u8>` | `bytea` |
| `Inet`, `Cidr`, `MacAddr` | `IpAddr`, `IpNet`, `MacAddress` | `inet`, `cidr`, `macaddr` |
| um `enum` | `String` | um tipo enumerado |
| outro modelo | `ForeignKey<Model>` | o tipo da chave dele |

Um `?` depois do tipo deixa-o aceitar nulos, e dá um `Option` em Rust. Os tipos que não estão na
biblioteca padrão estão em `seiva::orm::types`.

## Atributos

| Atributo | Efeito |
|---|---|
| `@id`, `@@id([a, b])` | A chave primária |
| `@default(…)` | Um valor dado pela base de dados: `autoincrement()`, `now()`, ou um literal |
| `@updatedAt` | A hora da última escrita |
| `@version` | [A segunda de duas gravações é recusada](transactions.md#escritas-concorrentes) |
| `@unique`, `@@unique([a, b])` | Não há duas linhas iguais |
| `@index`, `@@index([a, b])` | Um índice |
| `@map("column")`, `@@map("table")` | Outro nome na base de dados |
| `@relation(onDelete: …)` | `Cascade`, `Restrict`, `SetNull` ou `NoAction` |
| `@@check("sql")` | Uma condição que todas as linhas cumprem |
| `@@tenantScoped` | Todas as consultas são filtradas por inquilino |
| `@@softDelete` | Apagar esconde a linha, e não a remove |

Um atributo que não está nesta tabela é um erro, com a sua linha.

## O modelo gerado

O `models.rs` é reescrito de cada vez, por isso muda o esquema e não o ficheiro. Para `Post` dá:

- **`Post`**, a struct, com `Post::objects()`, `save` e `delete`;
- **`post`**, um módulo com um acessor tipado por coluna: `post::title.eq("Rust")`;
- **`NewPost`**, a linha a inserir. As colunas que a base de dados preenche sempre não estão lá.
  Uma com um valor literal por omissão é um `Option`: `None` deixa o valor à base de dados.

## Escrever a struct à mão

O esquema é opcional. O derive funciona numa struct tua:

```rust
use seiva::orm::prelude::*;

#[derive(Model, Debug, Clone)]
#[model(table = "authors", ordering = "name")]
pub struct Author {
    #[field(primary_key)]
    pub id: i64,
    #[field(unique, max_length = 120)]
    pub name: String,
}
```

O `#[model]` aceita `table`, `ordering`, `tenant_scoped`, `soft_delete`, `unique_together`,
`index_together` e `check`. O `#[field]` aceita `primary_key`, `unique`, `index`, `max_length`,
`column`, `default`, `auto_now`, `auto_now_add`, `version`, `foreign_key`, `on_delete` e
`related_name`. Criar a tabela fica então por tua conta.

## Relacionado

- [Fazer consultas](queries.md) · [Relações](relations.md) · [Migrações](migrations.md)
- [Modelos e esquema](../topics/data-layer/models.md), em qualquer camada de dados

---

*Parte da [documentação do Seiva](../index.md).*
