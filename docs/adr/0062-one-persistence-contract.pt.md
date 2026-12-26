# ADR 0062 — Um só contrato de persistência: DORM, SeaORM e sqlx atrás dos mesmos ports, e cada serviço escolhe o seu

- Estado: Aceite (2026-12-26; construído em parte — ver «Estado da implementação»)
- Data: 2026-12-26
- Decisores: NgolaCloud
- Emenda: ADR 0056 (a independência do ORM volta a ser uma propriedade do produto), ADR 0061 (decisão 4: os nomes e a pasta dos crates não publicados)
- Emendada por: [ADR 0063](0063-native-orm-over-sqlx.md) (2026-12-26; decisão 3: o DORM sai do `seiva-persistence` quando for nativo)
- Segue: ADR 0002 (ports e duplos), ADR 0030 (a camada de dados substituível), ADR 0061 (quatro crates publicados)

## Contexto

Um módulo Seiva é escrito contra ports: `UnitOfWork`, `EventPublisher`,
`IdempotencyStore`, `AuditSink`, `AuditLog`. Três camadas de dados implementam-nos: sqlx,
SeaORM e DORM. A promessa é que uma equipa escolhe uma por serviço, e que dois serviços do
mesmo sistema podem escolher de forma diferente.

As três partilhavam os traits e não o comportamento. Cada uma tinha os seus testes, por isso
nada as comparava. Medido a 2026-12-26:

| o que era diferente | efeito |
| --- | --- |
| o DORM não implementava o `abort` | uma chave cujo efeito falhou ficava ocupada até ao fim do ttl, e uma reentrega saltava o efeito |
| o SeaORM não tinha relay do outbox | os eventos de um serviço SeaORM eram escritos e nunca entregues |
| à tabela do outbox do SeaORM faltavam quatro colunas | o relay do sqlx não a conseguia ler |
| o duplo em memória ignorava o ttl | um teste não conseguia ver uma chave expirar |

Os nomes também escondiam a estrutura. `seiva-data-dorm` e `seiva-data-seaorm` dizem primeiro
a ferramenta. `seiva-mcp` e `seiva-rag-worker` parecem gerais e só servem o DORM, enquanto as
versões gerais são os módulos `mcp_server` e `rag` do `seiva`.

O ADR 0056 tinha retirado a independência do ORM como propriedade do produto, porque os
adaptadores não a cumpriam. Este ADR repõe-na, com um teste que diz o que ela significa.

## Decisão

**O contrato de persistência são os ports do `seiva-core` mais uma suite de testes que todas
as camadas de dados passam. DORM, SeaORM e sqlx são implementações dele, escolhidas para cada
serviço, e nada fora de uma implementação diz o nome de uma.**

1. **A suite faz parte do contrato.** O `seiva_core::testing::persistence` guarda as promessas
   como funções sobre os ports. Cada adaptador corre-as contra a sua base de dados, e os duplos
   em memória correm as que não precisam de rollback. Um adaptador que falhe não é suportado.
   Um adaptador escrito fora deste repositório pode correr a mesma suite.
2. **A camada de dados é escolhida para cada serviço.** Dois serviços podem usar camadas
   diferentes ao mesmo tempo, cada um com a sua base de dados, e cooperam por eventos. Num
   monólito dois módulos também podem diferir, com uma unidade de trabalho cada um. **Uma
   transacção nunca abrange duas camadas**; é para isso que existe o outbox.
3. **Os adaptadores fora do `seiva` passam a um só crate, `seiva-persistence`,** com um módulo
   e uma feature por camada: `dorm` e `seaorm`. O `seiva-outbox-relay` junta-se a ele. O nome
   diz o papel, e a ferramenta fica por trás, como em `seiva::mail::smtp`. O `seiva::sqlx` fica
   onde está até à próxima versão com quebras, e nela passa a `seiva::persistence::sqlx`.
4. **O que o sqlx tem, o SeaORM tem.** O SeaORM corre sobre um pool do sqlx, por isso o relay, a
   fila de jobs e o índice vectorial do `seiva::sqlx` servem-no pelas mesmas ligações. Não se
   escrevem duas vezes.
5. **A pesquisa e o MCP não pertencem a nenhum ORM.** O índice é o port
   `seiva::rag::VectorIndex`, e o worker que o mantém actual lê as alterações do outbox, seja
   qual for a camada que as escreveu. O MCP serve as fachadas de um módulo
   (`seiva::mcp_server`), que não conhecem base de dados nenhuma. O `seiva-rag-worker` e o
   `seiva-mcp`, que só conhecem o DORM, são retirados quando o caminho geral fizer o trabalho
   deles.
6. **A pasta diz o que é publicado.** `crates/` fica com os quatro crates do ADR 0061. Os outros
   passam para `adapters/`: `seiva-persistence`, `seiva-analytics` (hoje `seiva-duckdb`) e
   `seiva-passkeys` (hoje `seiva-auth-webauthn`). O `seiva-mcp` e o `seiva-rag-worker`
   ficam lá com os seus nomes até a decisão 5 os retirar.

O DORM pode ainda vir a ser o ORM nativo do ADR 0056. Seria então a camada que o Seiva traz
consigo, obrigada à mesma suite que as outras duas.

## Alternativas consideradas

- **Uma só interface de consultas sobre as três.** Um módulo escreveria as consultas uma vez.
  Seria também um quarto ORM, limitado ao que os três partilham. Um repositório é o port do
  próprio módulo, e o seu adaptador usa a ferramenta que a equipa escolheu naquilo que ela faz
  bem.
- **Só o DORM, como o ADR 0056 planeava.** Menos para manter. Pede a uma equipa que já usa
  SeaORM ou sqlx que reescreva as consultas antes de poder adoptar o Seiva.
- **Um crate por adaptador: `seiva-persistence-dorm`, `seiva-persistence-seaorm`.** Seria
  preciso se as dependências entrassem em conflito. Não entram: as três resolvem num só
  lockfile (302 pacotes, medido a 2026-12-26).
- **Deixar a cada adaptador os seus testes.** É o que havia. Deixou passar quatro diferenças.

## Consequências

**Mais fácil.** Mudar a camada de dados de um serviço muda a sua `infrastructure` e a sua raiz
de composição, e mais nada. Uma promessa nova escreve-se uma vez e chega a todas as camadas. Um
serviço SeaORM entrega os seus eventos.

**Mais difícil.**

- **Uma promessa custa três implementações.** Um port não pode crescer só para uma camada.
- **O isolamento por tenant continua a não ser igual.** O DORM filtra cada consulta pelo âmbito.
  O sqlx e o SeaORM expõem o âmbito e deixam o filtro à consulta, ou à segurança ao nível da
  linha (ADR 0044, só no sqlx). A suite não o cobre, e a documentação tem de o dizer.
- **Um subscritor que escreve pelo SeaORM corre pelo menos uma vez.** A transacção do relay é a
  do sqlx. Um efeito numa transacção própria tem de poder repetir-se sem dano, como com
  qualquer outra base de dados.
- **As tabelas do outbox continuam a ser duas.** O DORM fica com a `dorm_outbox` e o seu relay.
  Um serviço tem uma camada, por isso as duas nunca se encontram numa base de dados.
- **O lint conhece os adaptadores pelo prefixo `seiva-data-`.** A fatia que lhes muda o nome
  muda também a regra, com uma fixture que a quebra. Sem isso, uma `application` poderia
  depender do `seiva-persistence` sem ninguém dar por isso.

**Ordem de trabalho.** Cada fatia deixa o `main` verde.

1. A suite, as três camadas a passá-la, e a entrega de eventos para o SeaORM.
2. O `seiva-persistence` e a pasta `adapters/`, com o lint, os portões e a CI.
3. `seiva service add <module> --data <layer>`, e um serviço gerado para cada camada.
4. O worker do índice sobre o outbox; depois saem o `seiva-rag-worker` e o `seiva-mcp`.
5. `seiva::persistence::sqlx`, na próxima versão com quebras.

## Estado da implementação (2026-12-26)

**Construído em parte.**

### Construído

- **Fatia 1.** O `seiva_core::testing::persistence` tem três suites: `transactions`,
  `idempotency` e `audit`. O sqlx, o SeaORM e o DORM correm-nas contra o PostgreSQL, e os
  duplos correm as duas últimas. Antes das correcções, o DORM falhava no `abort` e o duplo no
  `purge_expired`; agora ambos passam.
- **Entrega de eventos para o SeaORM.** O `outbox_relay` devolve o relay do `seiva::sqlx` sobre
  o pool da própria ligação, o `pg_pool` dá esse pool à fila de jobs e ao índice vectorial, e a
  migração do outbox actualiza uma tabela mais antiga.
- **Fatia 2.** O `adapters/seiva-persistence` tem as features `dorm` e `seaorm`, nenhuma
  ligada por omissão, e o relay do outbox do DORM é o `dorm::relay`. A CI compila e testa cada
  feature sozinha e depois as duas juntas. `crates/` tem os quatro crates publicados, e um
  portão di-lo. O lint recusa o `seiva-persistence` em `application`, `domain` e `facade`.
- **Duas camadas ao mesmo tempo.** O `two_layers_at_once.rs` corre um serviço de encomendas em
  SeaORM e um de inventário em sqlx, cada um com as suas tabelas, através de um evento.
- **Fatia 3, para o sqlx e o SeaORM.** O `seiva service add <module> --data <layer>` regista a
  camada do serviço no `module.toml`. Num módulo que persiste, o `seaorm` escreve um
  repositório no serviço, sobre as tabelas das migrações do módulo; o módulo e o monólito não
  mudam. O `service_data.rs` gera um projecto, compila-o, e corre o monólito em sqlx e o serviço
  em SeaORM ao mesmo tempo, cada um com a sua base de dados.

- **Fatia 4.** O `seiva::rag::IndexSubscriber` mantém um índice em dia a partir do outbox. É um
  `EventSubscriber`, por isso os relays das três camadas alimentam-no, e não há um worker
  próprio. O evento diz qual é o documento; o texto é lido do módulo depois do evento e outra
  vez depois da escrita, porque um relay entrega duas vezes e fora de ordem. Provado contra o
  PostgreSQL: sqlx com quatro réplicas e pgvector, SeaORM com pgvector sobre a sua própria
  ligação (`pg_pool`), e DORM. O `seiva-rag-worker` e o `seiva-mcp` saíram. O `Ingestor` ficou
  com duas das garantias deles: não volta a pedir vectores de texto que não mudou (`refresh`),
  e recusa os vectores de outro modelo (`pin_upstream`).
- **O que saiu com eles.** As ferramentas do DORM para modelos da base de dados deixam de ser
  servidas por HTTP; o `seiva::mcp_server` serve fachadas. O `DormRagIndex` decidia o acesso
  juntando as linhas do modelo, por isso uma permissão perdida ou um apagamento valiam logo. O
  índice geral guarda o acesso ao lado do pedaço, e a mudança vale quando o evento é tratado.
- **Fatia 5.** A camada é `seiva::persistence::sqlx`, e os ficheiros também. O `seiva::sqlx` é um
  módulo obsoleto com os mesmos itens, durante uma versão: é o que pede a política em
  [estabilidade](../stability.md), por isso a mudança não parte o código de ninguém. O
  `seiva upgrade` reescreve um projecto, e um projecto que ainda tenha o caminho antigo fica com
  uma só pool quando outro módulo é persistido. O lint recusa os dois caminhos fora da
  `infrastructure`.

- **O DORM saiu do `seiva-persistence` (2026-12-26).** É o `seiva::orm`, sobre a camada sqlx (ADR 0063),
  por isso o contrato tem agora duas implementações, sqlx e SeaORM. As entradas acima sobre a outbox, o
  relay e a suite do DORM descrevem o que existia até então.

### Não construído

- O `--data dorm` num módulo que persiste é recusado. O DORM está a ser refeito sobre o
  `SqlxUnitOfWork`, por isso o código gerado para o antigo seria substituído em breve.
- O `--data seaorm` num módulo desses precisa do framework tirado do git ou de um checkout,
  porque o `seiva-persistence` não está publicado.
- O `seiva::sqlx` ainda existe, obsoleto. Sai na versão a seguir à 0.7.
- O DORM está na suite comum e não está no teste das duas camadas ao mesmo tempo.
- A fila de jobs não foi corrida sobre uma ligação SeaORM.
- Uma chave expirada que não foi purgada continua a responder como se fosse válida, nas três
  camadas e no duplo. A suite só pede que o `purge_expired` a liberte.
- Um payload que não é JSON é recusado pelo DORM quando é publicado, e pelo relay do sqlx só
  quando é entregue.
