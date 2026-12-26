# ADR 0063 — O DORM passa a `seiva::orm`: a API de consultas do Django, sobre sqlx, na transacção da unidade de trabalho

- Estado: Aceite (2026-12-26; construído em parte — ver «Estado da implementação»)
- Data: 2026-12-26
- Decisores: NgolaCloud
- Emenda: ADR 0056 (D1: o ORM entra como um módulo sobre sqlx, e não como um porte de todos os crates do DORM), ADR 0062 (decisão 3: o DORM sai do `seiva-persistence` quando for nativo)
- Segue: ADR 0030 (sqlx como camada de dados por omissão), ADR 0044 (segurança ao nível da linha), ADR 0061 (quatro crates publicados), ADR 0062 (um só contrato de persistência)

## Contexto

O DORM é um produto à parte, com o seu repositório, os seus crates e o seu driver
(`tokio-postgres` e `deadpool`). A camada de dados por omissão do Seiva é o sqlx. Um serviço
que queira os dois tem dois pools, dois tipos de transacção, duas tabelas de outbox e dois
relays, e nenhuma transacção pode conter uma escrita de cada um.

O DORM também tem defeitos com concorrência. O primeiro foi reproduzido em PostgreSQL 16, a
2026-12-26:

| defeito | efeito | como se sabe |
| --- | --- | --- |
| uma actualização por consulta escolhe as linhas numa subconsulta que não bloqueia | duas gravações concorrentes da versão 1 dizem ambas que correram bem, e uma perde-se | reproduzido: as duas actualizaram 1 linha, com `n = 2`, `version = 3` |
| o `add` de um muitos-para-muitos lê e depois insere | dois chamadores podem inserir ambos, ou um falha | lido no código |
| a ordem perde-se numa actualização ou remoção com limite | pode tocar noutras linhas que não as pedidas | lido no código |
| uma chave estrangeira é sempre lida como `BIGINT` | um alvo com chave de texto precisa de `column_type`, e a sua linha não se descodifica | visto num teste do porte |

A parte que vale a pena guardar é a API. `Account::objects().filter(…).order_by(…)` é a que o
Django tornou familiar, e no DORM o compilador verifica-lhe os nomes e os tipos.

## Decisão

**O DORM deixa de ser um crate à parte e passa a `seiva::orm`, um módulo atrás da feature
`orm`. Mantém a estrutura do ORM do Django. O sqlx é o seu único motor, e corre na transacção
que o `seiva::sqlx` abre.**

1. **Um módulo e uma feature.** O `#[derive(Model)]` vive no `seiva-macros`. Não há nenhum crate
   publicado novo (ADR 0061). A documentação mantém o nome DORM.
2. **sqlx por baixo.** O pool, o protocolo, os tipos e o TLS são os do sqlx. O compilador de
   consultas continua puro: transforma uma consulta em texto e parâmetros, e não abre ligações.
3. **Uma transacção para tudo.** O ORM junta-se à transacção ambiente do `SqlxUnitOfWork`. A
   outbox, o relay, a idempotência, a auditoria e a fila de trabalhos são os do `seiva::sqlx`, e
   o ORM não tem nenhum seu. Um repositório pode misturá-lo com sqlx puro.
4. **Async, sem ligação na chamada.** Uma consulta corre na transacção aberta, ou então na base
   de dados do `Database::scope`, ou então na que o `Database::install` deixou. Fora de uma
   transacção cada instrução usa uma ligação do pool, por isso o `join!` corre-as ao mesmo
   tempo. O `stream()` lê sem guardar todas as linhas.
5. **As escritas concorrentes têm cada uma a sua ferramenta**:
   - o `F` para aritmética na base de dados, e o `#[field(version)]` para uma linha lida e depois gravada;
   - o `select_for_update`, com `nowait` e `skip_locked`;
   - o `get_or_create` e o `add`, que resolvem uma corrida na restrição de unicidade;
   - o `serializable`, que volta a correr a transacção quando o PostgreSQL o pede.

   Uma actualização avalia as suas condições na linha que bloqueou, e nunca no instantâneo.
6. **Um `atomic` aninhado é um savepoint dono da ligação.** Os outros futuros da transacção
   esperam por ele, por isso nenhuma das suas escritas desaparece quando ele é desfeito. Se for
   largado a meio, toda a transacção é desfeita e o commit falha.
7. **As leituras concorrentes podem usar réplicas.** O `Database::with_readers` recebe-as, e o
   `on_writer` é para a leitura que não pode vir atrasada. Uma transacção nunca sai do escritor.
8. **O isolamento entre inquilinos falha fechado.** O âmbito da unidade de trabalho filtra cada
   modelo `tenant_scoped`, e uma consulta sem âmbito é um erro.
9. **As migrações são do sqlx, e é o esquema que as escreve.** O `seiva schema sync` (ADR 0064)
   compara o esquema do projecto com um registo dele, e escreve um par de ficheiros SQL. Não há um
   segundo migrador nem um segundo registo: o do DORM não dava por uma migração aplicada que fosse
   editada depois, e o sqlx dá. O comando não compila nada e não toca em nenhuma base de dados.
10. **Só PostgreSQL, por agora.** O DORM também compila para SQLite e MySQL. Esse código não veio,
   porque nada aqui poderia provar que cumpre as decisões 5 e 6.

## Alternativas consideradas

- **Manter o DORM à parte e mudar só o driver.** Os dois repositórios continuariam a precisar de
  um gateway, e a versão de um esperaria pela do outro.
- **Usar o SeaORM como ORM nativo.** Já corre sobre sqlx, e continua suportado. Não tem a API do
  Django, e não filtra por inquilino.
- **O driver `Any` do sqlx, para as três bases de dados de uma vez.** Perde os tipos próprios do
  PostgreSQL, como arrays, `JSONB`, `INET` e enums.
- **Trazer o migrador do DORM.** Um projecto teria dois históricos, e o SQL puro e o ORM não
  poderiam partilhar um. O seu `migrate dev` também compila o projecto para ler os modelos.
- **Um objecto cliente, como o do Prisma: `db.account.find(…)`.** Precisa de um cliente gerado, e
  cada repositório teria de o transportar. A transacção ambiente já diz onde corre uma consulta.
- **Deixar uma transacção aninhada partilhar a ligação com as irmãs.** É mais simples, e a
  escrita de uma irmã desaparece então com um savepoint que não é o seu.

## Consequências

**Mais fácil.** Um pool, uma transacção e uma outbox, quer o repositório escreva SQL quer use o
ORM. Um módulo passa de um para o outro consulta a consulta. O que o sqlx ganha, o ORM tem.

**Mais difícil.**

- **Quem usa o DORM com SQLite ou MySQL perde-os**, até uma fatia os trazer de volta.
- **Dentro de uma transacção há uma só ligação.** O `join!` é permitido, e as instruções correm
  à vez.
- **Uma tarefa criada com `tokio::spawn` está fora da transacção e do âmbito.** Os task-locals
  não a acompanham. Falha então com um erro, e não escreve noutro sítio.
- **O filtro por inquilino cobre o modelo de onde a consulta parte.** Não cobre as tabelas que
  junta nem o SQL escrito à mão. A segurança ao nível da linha (ADR 0044) cobre.
- **O ORM precisa de Rust 1.94**, tal como o sqlx.
- **Entre as fatias 1 e 4 houve dois DORM**: este, e os crates publicados atrás de
  `seiva_persistence::dorm`.
- **O Seiva deixa de ter um navegador de dados e um comando que leia uma base de dados para um
  esquema.** O `seiva db studio` e o `seiva db pull` eram do DORM publicado.

**Ordem do trabalho.** Cada fatia deixa o `main` verde.

1. O `seiva::orm` com o seu derive, e a prova sob concorrência.
2. Schema e migrações: o `.schema` do DORM, e migrações escritas a partir dele, no `seiva db`.
3. O `--data dorm` gera `seiva::orm`, com um módulo de exemplo e as páginas de `docs/dorm/`.
4. Sai o `seiva_persistence::dorm` (o `seiva-rag-worker` e o `seiva-mcp` saíram com o ADR 0062), e o
   repositório do
   DORM é arquivado com uma nota aos seus utilizadores.
5. SQLite, se alguém precisar.

## Estado da implementação (2026-12-26)

**Construído em parte.**

### Construído

- **Fatia 1.** O `seiva::orm` tem a API de consultas, relações, agregados, cursores assinados,
  prefetch, muitos-para-muitos, remoção lógica e versões.
- **SQL compilado.** Vieram do DORM 43 resultados esperados. Só mudaram, de propósito, os cinco
  que actualizam ou removem linhas.
- **Fatia 2.** A migração a partir do esquema, com `--rename` e `--baseline`. O esquema é lido com
  rigor: um atributo desconhecido é um erro. Também escreve as structs do ORM para um módulo que
  tenha a feature `orm`.
- **Um só comando (2026-12-26).** Esta fatia foi primeiro o `seiva db dev --from-schema`, com uma
  cópia em JSON. A ADR 0064 tinha construído ao mesmo tempo o `seiva schema sync`, com um leitor, um
  escritor de SQL e um lock próprios. Antes de qualquer deles ser publicado passaram a um só: o
  leitor e o SQL desta ADR, com o comando e o lock daquela.
- **Migrações, em PostgreSQL.** Mudar passo a passo dá o mesmo catálogo que criar o último esquema
  de uma vez, nomes incluídos, e o caminho de volta dá o primeiro. Outros testes cobrem etiquetas de
  um enum, uma falha a meio, uma migração editada, um esquema que não é o `public`, seis execuções
  ao mesmo tempo, e as structs geradas sobre as tabelas geradas. Seis garantias foram quebradas de
  propósito, e falhou sempre um teste.
- **O `@default` é opcional ao criar.** `NewOrder { status: None, … }` deixa-o à base de dados. No
  DORM a coluna não estava lá para ser definida.
- **Fatia 3.** O `seiva module new --data dorm` escreve um módulo em `seiva::orm`: o seu modelo no
  esquema, a migração, o `models.rs`, um repositório, e o pool, a unidade de trabalho e o relay do
  `--persist`. Um serviço pode estar no ORM com o seu módulo em sqlx, e o contrário é recusado, porque
  esse repositório já corre em sqlx. No PostgreSQL, correram ao mesmo tempo um monólito com módulos dos
  dois tipos, um serviço em SeaORM e um no ORM, cada um com os seus eventos entregues. Um segundo
  arranque não duplicou nenhum registo.
- **O exemplo, `examples/books`**: uma biblioteca que empresta os seus livros. Os seus testes, no
  PostgreSQL, emprestam cinco exemplares a vinte leitores ao mesmo tempo, e fazem um só autor a partir
  de cinco pedidos. Está fora do workspace, porque o sqlx precisa de um Rust mais recente do que a
  framework. O job `orm-example` corre-o.
- **As páginas de `docs/dorm/`** descrevem o `seiva::orm`. Os seus exemplos em Rust foram compilados uma
  vez, à mão; nenhum gate o faz.
- **Encontrado pelo caminho, e corrigido.** Duas migrações podiam ficar com o mesmo número quando se
  criavam módulos com segundos de intervalo. Uma coluna que o módulo nunca lê dava um aviso num
  ficheiro que não é para editar. O `set(None)` não compilava.
- **Comportamento.** 16 testes correm contra o PostgreSQL. Cobrem cada tipo de coluna, gravações
  em corrida, contadores, trabalhadores sobre uma fila, uma regra sobre várias linhas,
  transacções aninhadas e largadas a meio, inquilinos, réplicas, e uma transacção partilhada com
  a outbox e com sqlx puro. Cinco garantias foram quebradas de propósito, e falhou sempre o teste
  respectivo.

- **Fatia 4, neste repositório.** O `seiva_persistence::dorm`, o `apps/dorm-e2e` e a feature `dorm`
  saíram, e nenhum crate daqui depende dos do DORM. A CLI não chama o comando `dorm`: um projecto com
  `data/dorm.schema` é recusado e enviado para o guia. Duas aplicações mudaram: o serviço de webhooks,
  para o novo `SqlxDeliveryLedger`, sobre a mesma tabela, e a demonstração de administração, para o
  `seiva::orm`.
- **Encontrado ao mudar a demonstração, e corrigido.** O `save()` não escrevia uma coluna que tem um
  valor por omissão. Dizia que tinha corrido bem, e a alteração perdia-se.
- **Um trace atravessa a outbox.** Só o relay do DORM publicado levava o trace do pedido até ao
  subscritor. A outbox do sqlx, que o `seiva::orm` usa, agora também o faz (ADR 0027).

### Por construir

- O resto da fatia 4: o repositório do DORM não está arquivado, e os seus utilizadores ainda não têm
  uma nota.
- A fatia 5.
- Nenhum comando passa um projecto no DORM publicado para o `seiva::orm`. Os passos estão em
  `docs/howto/switch-to-dorm.md`, e ninguém os seguiu num projecto real.
- O job `orm-example` ainda não correu no GitHub, e o `cargo deny` não foi corrido no seu lockfile.
- Das ferramentas de esquema do DORM, não vieram: o `@@rag`, ler uma base de dados para um esquema, o
  formatador, as partições, e a criação de índices sem bloqueio (a migração explica como fazer).
- O comando `sqlx migrate run` não pede nenhum bloqueio. Execuções ao mesmo tempo aplicam cada
  migração uma vez, e algumas param com um erro.
- A segurança ao nível da linha com o ORM não tem teste. Deve funcionar, porque o
  `RlsUnitOfWork` abre a mesma transacção.
- Não há nenhuma medição de velocidade, nem contra o DORM nem contra sqlx puro.
