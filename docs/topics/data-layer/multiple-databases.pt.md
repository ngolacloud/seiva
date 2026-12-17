# Múltiplas bases de dados e backends

> Este é o tópico das **múltiplas bases de dados** do Seiva — a história é moldada
> pelo DORM, a camada de dados.

## O Seiva é agnóstico de base de dados na junção

Nada no Seiva fixa em código uma base de dados. Os comandos de dados passam uma DSN
directamente ao DORM, e o `connect` do gateway também recebe a DSN:

- `seiva db dev` / `migrate` lêem a variável que o `datasource db` do esquema do
  projecto nomeia (`DATABASE_URL` num projecto novo) e passam-na ao DORM como
  `DELONIX_ORM_DSN`; um esquema sem `url` quer dizer o próprio `DELONIX_ORM_DSN`;
- `seiva db pull` / `studio` recebem `--dsn` (ou a mesma variável);
- o `DormConfig.dsn` do gateway `seiva-data-dorm` é a DSN do módulo.

Portanto, com que base de dados um serviço Seiva fala é uma escolha de deployment
(a DSN), não uma escolha de código. O *alcance* dessa escolha é definido pelo
runtime do DORM.

## Escolher um backend

`seiva db init --backend <postgres|mysql|sqlite>` (por omissão `postgres`) define a
feature do DORM e o `provider` do esquema; `seiva db dev`/`migrate` passam então a
visar esse backend, lendo a DSN da variável que o `datasource db` nomeia.

## Uma base de dados por serviço separado

O esquema do projecto lista todas as bases de dados que o projecto lê, seja qual for
a camada de dados (ADR 0055). O `seiva service add orders` acrescenta
`datasource orders { provider = "postgresql"  url = env("ORDERS_DATABASE_URL") }`,
e o `compose.yaml` do serviço define `ORDERS_DATABASE_URL` apontado ao seu próprio
`orders-db`. Em DORM define também `DELONIX_ORM_DSN` para a mesma base de dados. O
`seiva service remove orders` retira o bloco. A camada de dados DORM do monólito
(`data/dorm.schema`) leva só o `datasource db`, porque o DORM guarda um único
datasource.

## O que funciona hoje

O **PostgreSQL** é o backend principal, de primeira classe.

O **MySQL** funciona através do driver `mysql` do DORM. Provado ao vivo de ponta a
ponta através do Seiva:

```console
$ seiva db init --backend mysql
$ DELONIX_ORM_DSN='mysql://root:pw@127.0.0.1:3306/app' seiva db dev initial
```

criou a tabela `records` do módulo (`id char(36)` chave primária — `Uuid` mapeia
para `CHAR(36)` — `title text`, `version int`) e o livro-razão de migrações no
MySQL 8, a partir do modelo do módulo sem SQL escrito à mão.

O **CockroachDB** funciona com **zero configuração além da DSN** — é compatível ao
nível do wire com o PostgreSQL, por isso o backend `postgres` serve-o. Provado ao
vivo: `seiva db init` + `seiva db dev` contra um nó CockroachDB criou lá a mesma
tabela `records`. Qualquer base de dados PostgreSQL-wire (CockroachDB, e Postgres
geridos como o Neon/Supabase) é alcançável por esta via.

O **SQLite** está disponível da mesma forma (`--backend sqlite`), para uso
local/embebido.

## O que ainda não está ao vivo

**SQL Server, Oracle e MongoDB** estão no roadmap do DORM (ADR 0011): o compilador
de consultas carrega perfis de dialecto, e a junção do backend-trait (`Driver`) que
tornou o MySQL/SQLite vivos estende-se a eles à medida que o DORM acrescenta cada
driver. Quando o DORM entregar um driver, o Seiva alcança-o através do mesmo
`--backend`/DSN sem alteração aqui — o lado do Seiva já é agnóstico de backend.

## Relacionado

- [A camada de dados (DORM)](index.md) · [Migrações](migrations.md)
- [Panorama competitivo](../../competitive-landscape.md) (a linha das múltiplas bases de dados)

---

*Parte da [documentação do Seiva](../../index.md).*
