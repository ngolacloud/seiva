# Modelos e esquema

Dois ficheiros descrevem os dados de um módulo. O `schema/<project>.schema` lista as
bases de dados do projecto e os modelos de cada módulo, em qualquer camada de dados
(ADR 0055). As **tabelas** vêm das migrações. Em sqlx escreve-las ou gera-las a
partir do esquema; em SeaORM escreve-las; em DORM são geradas.

## O ficheiro de esquema

O `seiva new` cria-o com uma datasource; o `seiva module new <m>` acrescenta um bloco
`namespace <m>` com um modelo inicial:

```
datasource db {
  provider = "postgresql"
  url      = env("DATABASE_URL")
}

namespace notes {
  model NotesRecord {
    id      Uuid   @id
    title   String
    version Int    @version

    @@map("notes_records")
  }
}
```

- **`datasource db`** — a base de dados do monólito, lida de `DATABASE_URL`. Um
  datasource com o nome de um módulo (`datasource notes`, lido de
  `NOTES_DATABASE_URL`) é a base de dados própria desse módulo depois de o
  `seiva service add notes` lhe ter dado um serviço; o `seiva service remove` desfá-lo.
- **`namespace <module>`** — a fronteira do módulo. Só identificadores a atravessam: os
  dados de um módulo nunca se relacionam com as tabelas de outro.
- **`model`** — uma tabela. Os campos são `name Type [@attr …]`. Os tipos incluem
  `Uuid`, `String`, `Int`, `BigInt`, `Float`, `Boolean`, `DateTime`, `Decimal`, `Json`,
  `Bytes`.

## Em sqlx: a partir do esquema

O `seiva schema sync` escreve a migração a partir do que mudou no esquema
([Migrações](migrations.md#a-partir-do-esquema)), e o lado em Rust do módulo:

- **criado com `--persist`,** uma struct `*Row` para cada modelo, em `model.rs`. Muda lá um
  campo e o esquema acompanha;
- **com a feature `orm` na sua dependência `seiva`,** as structs do `seiva::orm`, em
  `models.rs` ao lado do repositório. Seguem o esquema e não se editam. O `mod models;` és tu
  que o acrescentas.

```
namespace orders {
  enum Status { open paid }

  model Order {
    id        Int      @id @default(autoincrement())
    tenant    String   @db.VarChar(63)
    status    Status   @default(open)
    total     Decimal
    version   Int      @version
    createdAt DateTime @default(now())
    lines     Line[]

    @@tenantScoped
    @@index([tenant, createdAt])
    @@check("total >= 0")
  }

  model Line {
    id    Uuid  @id
    order Order @relation(onDelete: Cascade)
    sku   String
    @@unique([order, sku])
  }
}
```

- Os campos aceitam `@id`, `@default(…)`, `@unique`, `@index`, `@updatedAt`, `@version`,
  `@ignore`, `@map("column")`, `@db.VarChar(n)` e `@relation(onDelete: …)`. Os modelos aceitam
  `@@map`, `@@id`, `@@unique`, `@@index`, `@@check`, `@@tenantScoped` e `@@softDelete`.
- **O `@ignore` deixa uma coluna só na base de dados.** O Rust não a vê, por isso tem de ser
  opcional ou ter um valor por omissão.
- Tudo o resto é um erro com a sua linha. Nada é saltado em silêncio.
- **Os nomes dos modelos e das tabelas são únicos no projecto**, entre módulos.
- **Uma relação não sai do seu módulo.** Para apontar para outro módulo, guarda o id num
  campo simples.

## Em sqlx: à mão

Enquanto não correres o `seiva schema sync` num módulo, o seu esquema é só uma descrição:
nada verifica se concorda com as tabelas. Escreve a tabela numa [migração](migrations.md):

```sql
CREATE TABLE notes_records (
    id    text PRIMARY KEY,
    title text NOT NULL
);
```

- **Prefixa a tabela com o nome do módulo.** Os módulos partilham a base de dados do
  monólito, e o prefixo mantém as tabelas de cada um separadas.
- **Os ids são `u128` no domínio do scaffold**, maiores do que um `bigint`. Guarda-os
  como `text`, ou converte para `uuid`.
- **Acrescenta `tenant_id text NOT NULL`** às tabelas com dados de inquilinos, e
  indexa-a.

O tipo de domínio continua livre da base de dados: o repositório mapeia as linhas.

## Em DORM: a tabela é gerada

O `seiva db dev` reescreve o `data/dorm.schema` a partir do esquema do projecto, gera o
código dos modelos e redige a migração. Os nomes seguem a convenção do DORM: `Record`
passa à tabela `records`. Os atributos e os tipos estão na
[página de esquema do DORM](../../dorm/schema-and-models.md).

> **Nota sobre `@version`.** O scaffold marca a coluna de concorrência com `@version`.
> O parser do DORM não aceita esse atributo, por isso a sincronização descarta-o: a
> coluna `version` é criada, e nada a impõe.

## Uma base de dados existente

Em DORM, o `seiva db pull --dsn <dsn>` escreve um ficheiro de esquema a partir de uma
base de dados viva; em SeaORM gera as entidades. O sqlx não lê o esquema de volta:
extrai-o com a ferramenta da tua base de dados (`pg_dump --schema-only`) para a primeira
migração.

## Relacionado

- [Migrações](migrations.md) · [Fazer consultas](queries.md) · [A camada de dados](index.md)

---

*Parte da [documentação do Seiva](../../index.md).*
