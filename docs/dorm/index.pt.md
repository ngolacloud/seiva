# DORM, o ORM nativo

O **DORM** é o ORM do próprio Seiva: a API de consultas do Django, verificada em tempo de
compilação, assíncrona, sobre sqlx e PostgreSQL. É o módulo `seiva::orm`, atrás da feature `orm`
([ADR 0063](../adr/0063-native-orm-over-sqlx.md)).

```rust
use seiva::orm::prelude::*;

// Nothing runs until a terminal method is awaited.
let newest = Post::objects()
    .filter(post::author.name().eq("Ada"))
    .order_by([post::created_at.desc()])
    .limit(10)
    .all()
    .await?;
```

É experimental: o sqlx, com SQL escrito por ti, continua a ser a camada por omissão de um
projecto novo.

## Começar

```console
$ seiva module new notes --data dorm --field title:string
$ export DATABASE_URL=postgres://seiva:seiva@127.0.0.1:5432/shop
$ seiva db init && seiva db migrate
$ seiva start
```

O primeiro comando escreve a tabela, o modelo e o repositório. [O DORM num
módulo](using-from-seiva.md) percorre o que ele escreveu.

## O que faz por ti

- **É uma só camada com o `seiva::persistence::sqlx`.** O ORM corre no mesmo pool e entra na transacção da
  unidade de trabalho, por isso a outbox, o seu relay, a idempotência e a auditoria são as que já
  tens. Um repositório pode misturá-lo com SQL próprio.
- **Os valores nunca são escritos no SQL.** São ligados como parâmetros, e um nome que não está
  num modelo é um erro.
- **As escritas concorrentes têm ferramentas**: `F`, versões, trincos de linha e `serializable`.
  Vê [transacções e concorrência](transactions.md#escritas-concorrentes).
- **Os inquilinos são filtrados.** Uma consulta a um modelo `tenant_scoped` sem inquilino no
  âmbito é recusada.
- **O esquema escreve as migrações**, em ficheiros SQL que lês antes de os aplicar.

## O que não faz

- Só fala PostgreSQL.
- Não há navegador de dados, nem comando para ler uma base de dados de volta para um esquema.
- Ainda não foi medido: não há números do seu custo sobre o sqlx.

## Nesta secção

- **[O DORM num módulo](using-from-seiva.md)**: onde fica, e como se liga
- **[Esquema e modelos](schema-and-models.md)**: o ficheiro `.schema` e as structs que gera
- **[Fazer consultas](queries.md)**: ler, filtrar, paginar, criar, mudar, apagar
- **[Relações](relations.md)**: chaves estrangeiras, muitos-para-muitos, e nenhuma consulta por linha
- **[Transacções e concorrência](transactions.md)**: escritas atómicas, trincos, réplicas
- **[Migrações](migrations.md)**: de uma mudança no esquema até à base de dados
- **[SQL cru](raw-sql.md)**: quando uma consulta não cabe

Há um módulo completo no repositório, em `examples/books`: uma biblioteca que empresta os seus
livros.

## O DORM publicado

O DORM era um produto à parte, com os crates `dorm-core` e `dorm-cli`. O Seiva já não tem uma camada
para ele. Num projecto cuja camada é `dorm` e que tem o ficheiro `data/dorm.schema`, o `seiva db`
pára e diz porquê. Para o mudar, vê
[como mudar um módulo para DORM](../howto/switch-to-dorm.md#a-partir-do-dorm-publicado).

---

*Parte da [documentação do Seiva](../index.md).*
