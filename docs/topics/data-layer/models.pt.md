# Modelos e esquema

Dois ficheiros descrevem os dados de um módulo. O `schema/<project>.schema` lista as
bases de dados do projecto e os modelos de cada módulo, em qualquer camada de dados
(ADR 0055). As **tabelas** vêm das migrações: em sqlx e SeaORM és tu que as escreves,
em DORM são geradas a partir do esquema.

## O ficheiro de esquema

O `seiva new` cria-o com uma datasource; o `seiva module new <m>` acrescenta um bloco
`namespace <m>` com um modelo `Record` inicial:

```
datasource db {
  provider = "postgresql"
  url      = env("DATABASE_URL")
}

namespace notes {
  model Record {
    id      Uuid   @id
    title   String
    version Int    @version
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
  `Uuid`, `String`, `Int`, `BigInt`, `Boolean`, `DateTime`, `Decimal`, `Json`.

## Em sqlx: a tabela está na migração

Aqui o esquema é uma descrição; nada o lê para criar tabelas, e nada verifica se os
dois concordam. Escreve a tabela numa [migração](migrations.md):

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
