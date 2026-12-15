# ADR 0055 — O esquema do projecto descreve as bases de dados do projecto em qualquer camada de dados; o ORM consome-o, não o define

- Estado: Aceite
- Data: 2026-12-14
- Decisores: NgolaCloud
- Segue: ADR 0004 (o gateway da camada de dados DORM), ADR 0030 (a camada de dados intercambiável)

> Nota sobre a numeração: as ADR 0051–0054 ficam de fora de propósito. Este
> repositório já cita as ADR 0051–0054 do DORM (NATS, AMQP, Kafka, a fronteira do
> ORM), em assuntos de commits e no `seiva-messaging`, às vezes sem o qualificativo
> «DORM».

## Contexto

A ADR 0030 tornou a camada de dados intercambiável. O `[data] layer` do
`seiva.toml` escolhe sqlx, SeaORM, DORM ou `external`, e o `seiva db` delega na
ferramenta dessa camada. A descrição que o projecto faz das suas bases de dados não
acompanhou a mudança e continuou colada ao DORM:

- **O `schema/<project>.schema` só estava vivo para o DORM.** O `seiva project new`
  escrevia-o com `datasource db { provider = "postgresql" }` e sem `url`, e só o DORM
  o lia: o `seiva db init`/`dev` transformava-o em `data/dorm.schema` e injectava
  `url = env("DELONIX_ORM_DSN")`. Os projectos sqlx reais (dxmentor, dxexclusive e o
  delonix-360, com sete serviços separados) não têm `schema/` nenhum. Nada recriava o
  ficheiro, e por isso o `seiva module new` falhava ao lê-lo.
- **O `seiva module split <m>` nunca registava no esquema a base de dados do
  serviço.** A ligação só existia em `apps/<m>-service/compose.yaml`.
- **Essa ligação era sempre `DELONIX_ORM_DSN`, a variável do DORM, fosse qual fosse
  a camada.** O código sqlx e SeaORM lê `DATABASE_URL`. A mensagem do split e o README
  do serviço mandavam qualquer projecto «ligar a feature `dorm`».

O dono resumiu-o numa linha: o ORM seleccionado é uma coisa, a funcionalidade e a
configuração do projecto com DB são outra. Havia ainda um facto mais discreto: o DORM
nunca lê o `url` do esquema. O seu runtime (`dorm_core::db::DSN_ENV`) e a sua CLI
lêem o DSN só de `DELONIX_ORM_DSN`. O `url` que o Seiva injectava só descrevia a base
de dados; nunca configurou nada.

## Decisão

**O `schema/<project>.schema` é o descritor que o Seiva tem das bases de dados e dos
namespaces de módulo do projecto, em qualquer camada de dados. O ORM consome-o, mas
não o define. O `[data] layer` diz apenas em que ferramenta o `seiva db` delega.**

**A forma.** Todo o projecto `api` tem o ficheiro. Um projecto novo começa assim:

```
datasource db {
  provider = "postgresql"
  url      = env("DATABASE_URL")
}
```

O `db` é a base de dados do monólito, lida de `DATABASE_URL`, um nome neutro quanto
ao ORM. Um datasource com o nome de um módulo é a base de dados própria desse módulo
depois de separado:
`datasource orders { provider = "postgresql"  url = env("ORDERS_DATABASE_URL") }`.
A convenção para o nome é `<MODULE>_DATABASE_URL`. Cada módulo tem o seu bloco
`namespace`, como antes.

**O split e o merge mantêm-no em dia.** O `seiva module split <m>` acrescenta o
`datasource <m>`, e o `--dry-run` lista essa edição. O `compose.yaml` do serviço
define `<M>_DATABASE_URL`, o nome que o esquema lhe dá. O serviço de um projecto DORM
recebe também `DELONIX_ORM_DSN`, apontado à mesma base de dados, porque o runtime do
DORM só lê esse nome. A mensagem e o README dependem da camada: só um projecto DORM
ouve falar da feature `dorm`. O `seiva module merge <m>` retira o bloco, e por isso
um merge repõe o ficheiro byte a byte. As duas são transformações puras e
idempotentes (`add_service_datasource`, `remove_service_datasource`). Um módulo
chamado `db` não se pode separar, porque esse datasource é do monólito.

**O DORM recebe um só datasource, e é o esquema que nomeia a sua base de dados.** O
parser do DORM guarda um único datasource (ganha o último). Por isso o
`dorm_schema_from_project` retira todos os datasources excepto o `db` antes de
escrever o `data/dorm.schema` do monólito. Os namespaces dos módulos passam todos,
porque o monólito continua a servir os módulos separados. Um `url` que o esquema dê
mantém-se. Um esquema de antes desta ADR não tem `url`, e por isso recebe
`url = env("DELONIX_ORM_DSN")`, que era o que a ausência queria dizer. Quando o Seiva
lança uma ferramenta DORM (`seiva db dev/migrate/status/rollback/reset/pull/studio`),
lê a variável que o `datasource db` nomeia. Se essa variável estiver definida, o
Seiva exporta o seu valor como `DELONIX_ORM_DSN` para esse processo
(`dorm_dsn_bridge`), e assim é o esquema que decide que base de dados o DORM usa. Se
o esquema não nomear nada, ou nomear o próprio `DELONIX_ORM_DSN`, ou se a variável
nomeada não estiver definida, o DORM volta à sua própria procura. Hoje não há
sincronização DORM por serviço. Quando houver, usa só o `datasource <m>` e o
namespace `<m>`.

**Um esquema em falta repara-se; não é fatal.** O
`repair_project_schema(existing, layer, modules, split)` é uma função pura e
idempotente que faz quatro mudanças:

1. Escreve o modelo quando falta o ficheiro.
2. Dá o `url` a um `datasource db` antigo. Um projecto DORM recebe
   `env("DELONIX_ORM_DSN")`, o que a ausência queria dizer. Qualquer outra camada
   recebe `env("DATABASE_URL")`.
3. Acrescenta um `namespace` vazio para cada módulo que os manifestos nomeiem.
4. Acrescenta o `datasource <m>` de cada módulo separado.

Os manifestos são as tabelas `[modules.*]` do `seiva.toml` mais cada módulo cujo
`module.toml` diga `mode = "service"`. A reparação nunca retira nada. Um namespace
reparado fica vazio: os modelos reais do módulo são desconhecidos, e um modelo de
exemplo faria o DORM criar uma tabela. O `seiva module new`, o `seiva module split`
e os comandos `seiva db` criam o ficheiro quando ele falta. O `seiva upgrade` faz a
reparação completa e lista-a com `--dry-run`.

## Alternativas consideradas

- **Manter o esquema só para o DORM e não escrever nada para as outras camadas.**
  Rejeitada, porque é o próprio defeito. Um projecto sqlx fica sem um sítio único que
  diga que bases de dados tem, a base de um serviço separado fica só num ficheiro
  compose, e o `seiva module new` parte-se num projecto que nunca teve o ficheiro.
- **Dar à variável o nome da camada (`DATABASE_URL` para sqlx, `DELONIX_ORM_DSN`
  para DORM).** Rejeitada. Voltaria a prender a descrição ao ORM, que é o acoplamento
  que esta ADR retira. Um só nome neutro, mais uma ponte no único sítio onde o DORM
  precisa do seu próprio nome, mantém o ORM como consumidor.
- **Reescrever um esquema DORM antigo para `DATABASE_URL` no upgrade.** Rejeitada. O
  ambiente de um projecto DORM define `DELONIX_ORM_DSN`, e a reescrita poria o
  descritor a mentir sobre onde está a base de dados. O upgrade escreve o que o
  ficheiro já queria dizer, como o `seiva upgrade` faz com o `[data] layer`.
- **Ler a base de dados do serviço separado de `DATABASE_URL` dentro do seu
  contentor.** Os serviços escritos à mão do delonix-360 fazem isto hoje. Rejeitada
  como omissão gerada: a partir da raiz do projecto, cada base de dados precisa do seu
  próprio nome, e o esquema é a vista ao nível do projecto. Um projecto pode continuar
  a mapear `<M>_DATABASE_URL` para `DATABASE_URL` no seu próprio ficheiro compose.

## Consequências

- Um projecto sqlx, SeaORM ou externo tem o mesmo descritor que um projecto DORM, e
  as ferramentas e as pessoas lêem as bases de dados do projecto num só ficheiro.
- O `seiva module split` num projecto sqlx deixa de dar ao serviço a variável do DORM
  e de mandar quem lê ligar o DORM.
- O DORM continua a funcionar nos projectos existentes. Os seus esquemas não têm
  `url`, o `data/dorm.schema` derivado continua a dizer `DELONIX_ORM_DSN`, e a ponte
  deixa a procura do DORM em paz. Um projecto DORM novo define `DATABASE_URL`, e o
  `seiva db` passa-o ao DORM.
- **Mudanças de comportamento** (nenhuma assinatura Rust muda). O `compose.yaml`
  gerado de um serviço separado lê `<M>_DATABASE_URL`, e não `DELONIX_ORM_DSN`, a não
  ser que o projecto esteja em DORM. O `service_files`/`service_files_with_port`
  produzem esse resultado; o novo `service_files_for_layer` recebe a camada. O
  `dorm_schema_from_project` retira os datasources que não sejam o `db`. Os comandos
  `seiva db` podem escrever um `schema/<project>.schema` em falta.
- **Adoptá-lo** custa um comando: `seiva upgrade` (primeiro com `--dry-run`). Os
  projectos com serviços separados passam depois a definir `<M>_DATABASE_URL` onde
  quer que corram esses serviços a partir da raiz do projecto.
- **Dívida que aceitamos:** o descritor ainda não é validado contra o código. Nada
  verifica que um serviço lê de facto `<M>_DATABASE_URL`, nem que um namespace
  corresponde às tabelas que um módulo possui. Uma regra do `seiva lint` pode fechar
  essa lacuna mais tarde.
