# ADR 0056 — O Seiva é uma framework de plataforma cloud-native: o ORM passa a nativo (`seiva-orm`), a fronteira de crates é redesenhada, e o git passa a componente de primeira classe

- Estado: Aceite (2026-12-16; construído em parte — ver «Estado da implementação»)
- Data: 2026-12-16
- Decisores: NgolaCloud
- Substitui: ADR 0030 (a camada de dados plugável)
- Emendada por: [ADR 0061](0061-four-published-crates.md) (2026-12-23; o ORM e o adaptador de git como features, não crates publicados), [ADR 0062](0062-one-persistence-contract.md) (2026-12-26; a independência do ORM volta a ser uma propriedade do produto), [ADR 0063](0063-native-orm-over-sqlx.md) (2026-12-26; D1: o ORM é um módulo sobre sqlx)
- Segue: ADR 0004 (o gateway de dados DORM), ADR 0055 (o schema do projecto, independente do ORM)

## Contexto

O Seiva é a base sobre a qual a NgolaCloud se constrói. Isso faz dele uma framework de
**plataforma**, e não só de serviço: o que entrega a uma equipa tem de chegar para pôr
de pé sistemas resilientes, idempotentes, seguros e rápidos — e tem de chegar logo no
primeiro dia.

O ADR 0030 prometia uma camada de dados plugável com três adaptadores de primeira
classe. Medido a 2026-12-16, a promessa e o artefacto não dizem o mesmo, e a diferença
cai em cima do utilizador:

| o que foi medido | número |
| --- | --- |
| crates / linhas do Seiva | 44 / 67 899 |
| crates / linhas / testes do DORM | 16 / 33 951 / 426 |
| as duas bases, fundidas | 60 crates / 101 850 linhas |
| linhas na zona em que ambos fazem o mesmo trabalho | ~24 000 |
| linhas do DORM sem equivalente nenhum no Seiva | 22 187 |
| adaptadores que o ADR 0030 diz de primeira classe e um estranho consegue instalar | 1 em 3 |

Três factos decidem este ADR, e cada um é uma medição, não uma opinião.

**Os primeiros dez minutos estão partidos em todas as camadas, não só numa.** O `seiva
db` — os nove subcomandos, o passo 3 do fluxo que o próprio CLI imprime — delega num
binário externo escolhido pela camada: `sqlx` para a omissão actual, `sea-orm-cli`, ou
`dorm`. Numa máquina limpa o passo 3 falha, portanto, escolha a equipa o que escolher,
cada um com a sua dica de instalação. A emenda de 2026-12-08 ao ADR 0030 passou a
omissão do scaffold para **sqlx** e marcou o DORM como **experimental**, por isso isto
não é um problema do DORM que uma mudança de omissão já tenha resolvido — é a forma do
comando. E ainda por cima o adaptador DORM (`seiva-data-dorm`) é `publish = false`, logo
o caminho com baterias incluídas não se consegue sequer instalar.

**Dois crates do Seiva são fronteira, não funcionalidade.** O `seiva-mcp` existe para
embrulhar o `dorm_mcp::handle_message` em HTTP e autenticação; o `seiva db` existe para
invocar o `dorm`. Tirada a fronteira entre repos, os dois encolhem para nada.

**O schema já é do Seiva.** O ADR 0055 fixou a 2026-12-14 que o
`schema/<projecto>.schema` é o descritor do Seiva e que o ORM apenas o consome. O ORM é a
última peça ainda fora de casa cuja chave já está dentro dela.

## Decisão

**O DORM passa a ser o ORM nativo do Seiva, com o nome `seiva-orm`. O grafo de crates do
Seiva é redesenhado à volta de um `seiva-core` sem E/S, de um anel de satélites
publicados e de uma orla de binários e fixtures que não são crates. A filosofia de
monólito primeiro e serviços por composição mantém-se, e o comando passa a dizer o que
faz. O git passa a port de primeira classe, o `seiva-git`. Nenhuma funcionalidade conta
como entregue enquanto um projecto vivo não a usar.**

### D1 — O ORM passa a nativo: a família `seiva-orm`

Cada crate do DORM cai num de três sítios. Nada é deitado fora sem uma linha a dizê-lo.

| crate do DORM | passa a | porquê |
| --- | --- | --- |
| `dorm-core` | `seiva-orm` | o ORM em si; 11 695 linhas, 111 testes |
| `dorm-derive` | `seiva-orm-derive` | o `#[derive(Model)]` |
| `dorm-schema` | `seiva-orm-schema` | o parser e gerador do `.schema` que o ADR 0055 já possui |
| `dorm-migrations` | `seiva-orm-migrations` | a geração de migrações e o migrador versionado |
| `dorm-sqlite` | `seiva-orm-sqlite` | o executor SQLite |
| `dorm-eventstore` | `seiva-eventstore` | event sourcing; o Seiva não tem nenhum hoje |
| `dorm-outbox` | `seiva-orm-outbox` | o **armazém** do outbox; o `seiva-outbox-relay` continua o relay |
| `dorm-jobs` | um **backend** atrás do `seiva-jobs` | reclama com `SKIP LOCKED`, com backoff e dead-letter — mas **sem recuperação de lease**; ver a correcção abaixo |
| `dorm-rag` | funde no `seiva-rag` | ambos indexam pgvector; ganham o chunker e o embedder do DORM |
| `dorm-mcp` | funde no `seiva-mcp-server` | o embrulho desaparece com a fronteira |
| `dorm-messaging` | funde no `seiva-messaging` | um envelope CloudEvents, não dois |
| `dorm-cli` | funde no `seiva-cli` | um binário; o `seiva db` deixa de invocar outro |
| `dorm-studio` | funde no `seiva-console-admin` | uma só vista dos dados no browser |
| `dorm-models` | fixtures em `examples/` | modelos de exemplo, nunca um crate publicado |
| `dorm-shell` | `apps/seiva-shell` | um binário REPL, não uma biblioteca |
| `dorm-example` | apagado | substituído pelo projecto vivo do D6 |

O `DELONIX_ORM_DSN` é lido pelo `dorm-core` publicado, por isso continua aceite durante
uma versão menor, e o `SEIVA_ORM_DSN` passa a ser o nome que a documentação ensina.

**Correcção a esta tabela, medida a 2026-12-16 lendo o SQL.** A linha acima dizia
primeiro «**é** o ADR 0034, construído: SKIP LOCKED, leases que expiram, backoff,
dead-letter». Duas das quatro coisas estão erradas, e o erro importava: era a razão
para renomear o crate em vez de o pôr atrás de um porto.

O `dorm-jobs` tem 335 linhas, um teste `live` que precisa de um DSN e **nenhum
consumidor em toda a árvore do dorm**. Reclama mesmo com `FOR UPDATE SKIP LOCKED`,
gasta a tentativa no claim, recua e manda para a fila de mortos quando
`attempts >= max_attempts`. Mas:

- **Não há leases que expiram.** O `dequeue` só selecciona `state = 'pending'`, e o
  `locked_at` é escrito pelo `dequeue` e lido **em lado nenhum** — aparece na DDL e
  nessa escrita, e em nenhum `WHERE`. Um trabalhador que morre a meio deixa o trabalho
  em `running` para sempre. A propriedade do ADR 0034 é «pelo menos uma vez, nunca
  preso»; isto é preso.
- **O estrago sobrevive ao trabalho.** O índice único parcial cobre
  `state IN ('pending', 'running')`, por isso um trabalho entalado em `running`
  **bloqueia para sempre qualquer enfileiramento futuro com a mesma `unique_key`**. Um
  trabalhador que morre envenena essa chave em silêncio para toda a vida da base de
  dados.
- **Não há vedação.** O `complete(id)` e o `fail(id)` usam só o id e nunca verificam o
  `locked_by`.
- O par `acquire_lease`/`release_lease` é um lease **nomeado** — um mutex de líder na
  sua própria tabela — e não um visibility timeout por trabalho. Foi o nome que
  convidou ao engano.

Logo, o `dorm-jobs` é **candidato a backend** do porto `seiva-jobs`, e não um
substituto dele, e o defeito do trabalho preso é trabalho que este ADR herda em vez
de evitar.

### D2 — O que é o `seiva-core`, e a regra que o mantém honesto

O `seiva-core` é o núcleo que o **domínio** de um módulo pode nomear: os ports, os tipos
do contrato de fio e os valores transversais (ids, inquilino, principal, relógio, erro).
Mais nada.

**A regra, escrita para uma fitness function a poder verificar:** um crate pertence ao
`seiva-core` só se a sua árvore de dependências não alcançar nenhum runtime, nenhum
transporte e nenhum driver — nada de `tokio`, `axum`, `hyper`, `reqwest`, `sqlx` ou
cliente de base de dados — e não fizer E/S nenhuma. O `seiva lint` reprova um crate do
núcleo cuja árvore alcance um deles, tal como o portão do ADR 0030 reprovava uma camada
pura que nomeasse um ORM. O portão sobrevive a este ADR; só muda de assunto.

Tudo o que toca no mundo é **satélite**: transporte (`seiva-http`, `seiva-grpc`,
`seiva-realtime`), dados (`seiva-orm*`), confiança (`seiva-identity`, `seiva-auth*`,
`seiva-kms`) e o resto. Um satélite pode depender do núcleo; o núcleo não pode depender
de satélite nenhum.

### D3 — O que é crate, e o que de propósito não é

Crate é tudo aquilo de que uma aplicação pode depender em tempo de compilação. Um
binário, um fixture e um exemplo não são crates, e mantê-los fora de `crates/` é o que
evita o acidente que este ADR está a corrigir.

**Duas regras de publicação, ambas verificáveis por portão:** um crate publicado não
pode depender de um caminho que seja `publish = false`, nem de uma revisão git. O
`seiva-data-dorm` não quebrava nenhuma das duas e mesmo assim foi marcado impublicável à
mão — e é exactamente por isso que a regra tem de ser portão e não hábito.

### D4 — O verbo: `seiva service add`, não `seiva module split`

O `seiva module split` nomeia uma divisão que não acontece, e a ajuda do próprio comando
tem de gastar uma frase a desfazer a palavra: *«this adds a deployment shape, it moves no
code»*. O módulo continua a correr no monólito; o que aparece é o `apps/<nome>-service` e
um datasource. A árvore já contém o nome melhor — o `seiva generate service` é hoje um
alias do `split`.

Por isso o par canónico passa a ser **`seiva service add <módulo>`** e **`seiva service
remove <módulo>`**: um substantivo para a coisa criada e verbos que correspondem ao que
acontece em disco. O `module split` e o `module merge` continuam a funcionar como aliases
obsoletos durante uma versão menor, e o `generate service` fica a forma curta natural. A
filosofia não se mexe um milímetro — monólito modular primeiro, serviços por composição —
apenas a palavra deixa de mentir sobre ela.

### D5 — `seiva-git`: o git como port, não como invocação de processo

Uma framework de plataforma escreve repositórios: um scaffold quer o seu primeiro
commit, o GitOps quer manifestos renderizados e commitados, uma migração quer
proveniência, e a NgolaCloud vai querer um repositório por aplicação. Fazer isso a
lançar o `git` como processo torna cada um desses caminhos impossível de testar.

O `seiva-git` é, por isso, um **port** no `seiva-core` — `init`, `commit`, `branch`,
`tag`, `diff`, `push` sobre um handle de repositório — com um satélite adaptador de
biblioteca (`seiva-git-gix`) e um duplo in-memory no `seiva-testing`, como todos os
outros ports desde o ADR 0002. O CLI consome o port em vez de um subprocesso, e assim o
scaffolding e o GitOps passam a ser testáveis unitariamente.

### D6 — A prova ao vivo: um projecto que usa tudo

Uma funcionalidade não está entregue quando o seu crate compila; está entregue quando um
projecto a correr a usa. Este ADR cria o **`examples/ngolacloud-mini`**: um projecto
Seiva que exercita todas as capacidades que a framework afirma ter — módulos, o ORM e
uma migração, o outbox e o relay, jobs, eventos, webhooks, tempo real, identidade e
autorização, o KMS, RAG, MCP, observabilidade, e um módulo servido à parte pelo comando
do D4.

```
seiva new ngolacloud-mini
seiva service add orders        # D4: o monólito continua a correr
```

O CI constrói-o e põe-no a correr, e a regra que lhe dá dentes é esta: **uma capacidade
nova tem de aparecer no `examples/ngolacloud-mini` no mesmo pull request que a
acrescenta.** É a irmã da adoption canary — a canary prova os primeiros dez minutos a
partir do crates.io, esta prova a superfície inteira a partir da árvore.

## Consequências

O projecto duplica de tamanho: 60 crates e ~102 000 linhas debaixo de uma versão, um CI
e um release. É esse o preço de os primeiros dez minutos funcionarem, e paga-se uma vez.

O ADR 0030 é substituído, não emendado: a promessa de agnosticismo em relação ao ORM
enquanto *propriedade do produto* é retirada, e com ela a emenda de 2026-12-08 que
acabara de pôr o sqlx como omissão do scaffold e o DORM como experimental — oito dias de
idade, e invertida aqui de propósito e não por esquecimento. Os ports mantêm-se e o adaptador sqlx
continua publicado, por isso uma equipa que traga a sua própria camada de consultas
continua servida — mas o Seiva passa a entregar um ORM, a dizê-lo, e a deixar de
apresentar um omisso que não se consegue instalar.

O ADR 0034 **não** é substituído pelo `dorm-jobs` — ver a correcção do D1; o gateway do ADR
0004 passa a costura interna em vez de fronteira entre repositórios. Os dois precisam da
sua própria entrada de estado, não de uma redefinição em silêncio.

Os 62 ADRs do próprio DORM não viajam. As decisões que ainda obrigam passam a ADRs aqui,
por número, e o resto fica arquivado com o repositório.

## Estado da implementação (medido a 2026-12-16, a substituir a entrada anterior)

**As duas regras de publicação do D3 estão construídas como portão. Mais nada
desta Decisão está.** A ordem é deliberada: mover 33 951 linhas por dezasseis
crates sem um portão na fronteira dos crates é exactamente como o acidente que
este ADR corrige aconteceu da primeira vez.

### Construído

- **O portão de publicação do D3** — o `check_publication_rules` no `cargo-seiva`,
  com o `crates/cargo-seiva/tests/publication_rules.rs` a corrê-lo sobre os
  quarenta e seis crates em cada passagem do CI. Um crate publicado não pode
  depender de um caminho `publish = false` nem de uma revisão git. A árvore de hoje
  passa nas duas; o `seiva-mcp` e o `seiva-rag-worker` dependem mesmo do `dorm` por
  revisão git e são eles próprios `publish = false`, por isso estão correctamente
  limpos — que é precisamente o argumento do ADR sobre o `seiva-data-dorm` ter sido
  marcado à mão.
- **O portão tem uma fixture que distingue**, e não só uma árvore limpa: um
  workspace construído à mão com cada violação, mais as duas formas que **não**
  podem ser acusadas (um crate não publicável, que pode depender do que quiser, e um
  crate publicado cuja *dev*-dependency não é publicável, coisa que o `cargo
  publish` não repara). Sem ela, o teste provaria só que hoje está limpo, o que uma
  função que devolve lista vazia também prova.
- **Um caminho que não resolve é acusado, não saltado.** Um portão que ignora em
  silêncio o que não consegue resolver deixa de funcionar na primeira vez que uma
  pasta muda de sítio.
- **Uma correcção medida ao D1**, acima: o `dorm-jobs` não tem recuperação de
  lease, por isso é candidato a backend do porto `seiva-jobs` (ADR 0034, construído
  a 2026-12-16) e não um substituto dele.

- **D4 — o verbo (2026-12-17).** O `seiva service add <module>` e o `seiva
  service remove <module>` são o par canónico. O `module split` / `module merge`
  continuam a funcionar durante uma versão menor e imprimem um aviso de
  depreciação **no stderr**, a nomear o substituto e este ADR; o `generate
  service` fica como atalho, como a D4 diz que deve. Três coisas ficam provadas
  através do binário verdadeiro:
  - **A grafia nova faz o que a antiga fazia, byte a byte no disco.** Dois
    projectos novos, um por cada grafia, são comparados ficheiro a ficheiro e
    conteúdo a conteúdo — não pelas partes de que um teste se lembrou. A ida e
    volta (`add` e depois `remove`) devolve o projecto exactamente a onde
    começou, resíduos incluídos.
  - **O aviso vai para o stderr e o stdout fica igual.** Um aviso de depreciação
    no stdout partia todo o script que canaliza a saída do comando: uma mudança
    quebradora vestida com a palavra «depreciado». O teste compara os dois fluxos
    das duas grafias.
  - **A ajuda deixa de desfazer a própria palavra.** A queixa do ADR era que a
    ajuda tinha de gastar uma frase a dizer «isto acrescenta uma forma de deploy,
    não move código nenhum». O `seiva service add --help` já não leva essa
    retractação, e já nem precisa da palavra «split», continuando a dizer ao
    leitor que o módulo continua a servir no monólito — como informação, e não
    como correcção.

  Veio um portão com isto, porque um comando depreciado que continua a funcionar
  é uma depreciação de que ninguém dá conta: o `docs_teach_the_living_verb` falha
  se uma página virada ao leitor ensinar uma grafia retirada. Doze páginas
  ensinavam, nas duas línguas, e já não ensinam. Uma linha que *diz* que a grafia
  está depreciada não é falta — por isso a referência da CLI pode documentar a
  depreciação na página com mais probabilidade de derivar, em vez de ser isentada
  por inteiro — e um teste unitário com casos dos dois lados mantém essa isenção
  estreita. O `audits/` e o `releases/` **não** estão isentos de propósito: o
  portão recusa uma isenção que ninguém usa, pelo que acrescentar uma «por
  segurança» falha em vez de cobrir em silêncio páginas que ninguém verifica.
- **D2 — a regra passou a propriedade (2026-12-21).** A entrada de estado acima
  dizia que o conjunto proibido do portão era «uma lista de nomes e não uma
  propriedade: um crate que faça E/S por algo que não está na lista passa». Está
  fechado, por duas regras que são vermelhas por omissão onde a lista de recusa
  era verde:
  - **`CORE_ALLOWED` — tudo o que o núcleo alcança está aprovado.** Uma
    dependência que não esteja em lista nenhuma é uma **violação**, por isso uma
    chegada à árvore do núcleo é uma decisão que alguém toma num diff e não uma
    resolução que acontece. A `CORE_FORBIDDEN` fica, porque diz *porquê* em
    categorias que o leitor reconhece e dá a melhor mensagem quando a resposta é
    mesmo um runtime; as duas correm juntas. A primeira passagem mediu quatro
    crates que a lista à mão nunca mencionou e que o `cargo tree --all-features`
    não mostra, todos pelas arestas opcionais do `tracing`: `log`, `valuable`,
    `portable-atomic` e `critical-section`. Cada um está agora na lista **com a
    razão de ser puro**, que é o artefacto que a lista de recusa nunca podia
    produzir.
  - **`CORE_FORBIDDEN_IN_SOURCE` — e não faz E/S.** O D2 di-lo como cláusula
    separada da árvore, e uma lista de aprovados não a consegue ver por
    construção: o `std` não aparece em grafo de dependências nenhum alguma vez
    escrito, por isso um crate com `[dependencies]` vazio consegue abrir um
    ficheiro e todas as regras de grafo dão-no verde. Um fixture prova
    exactamente essa forma — as duas regras de grafo passam-no, a regra da fonte
    apanha-o na linha que abre o ficheiro. Um comentário que *nomeie* o
    `std::fs` para dizer que o crate não o usa não é ofensa, e a isenção é
    estreita: um comentário no fim de uma linha que abre um ficheiro não isenta
    nada. Um satélite abre o que lhe apetecer; é para isso que serve.

  Uma só travessia serve as duas regras e a lista de recusa, para que três regras
  não possam discordar em surdina sobre o que é «a sua árvore de dependências» — e
  continua a partir do **manifesto** e não do lockfile, porque o `Cargo.lock` não
  tem coluna para uma dev-dependency e partir de lá reporta `seiva-git → tokio`
  pelo `#[tokio::test]`, o falso positivo que faz desligar um portão. Nove sondas
  matam nove afirmações, entre elas: aprovar o `nix` põe a verde dos dois lados o
  teste que diz que a lista de recusa é verde e a de aprovados é vermelha;
  descer para lá de um relato transforma uma chegada em quatro; e semear a
  travessia a partir do lockfile traz o falso positivo da dev-dependency de volta.
- **D5 — o porto e o duplo (2026-12-17).** O `crates/seiva-git`: o `GitRepo` com
  `init`, `stage`, `remove`, `commit`, `branch`, `tag`, `diff` e `push`,
  object-safe, mais o repositório em memória atrás de uma feature `testing`
  desligada por omissão. Não liga biblioteca de git nenhuma nem arranca processo
  nenhum. A D5 põe o porto no `seiva-core`; esse crate ainda não existe (D2) e
  cada porto daqui vive ao lado do seu próprio contrato (o `JobQueue` no
  `seiva-jobs`, o `Mailer` no `seiva-mail`), por isso aterra em crate próprio e
  muda-se no dia em que o `seiva-core` for montado.

  São três propriedades a sustentá-lo, e uma sonda mata cada uma:
  - **Uma credencial nunca chega a uma renderização.** Um URL de push é
    rotineiramente `https://x-access-token:ghp_…@host/org/repo`. O `Remote` parte
    o userinfo fora na construção: o URL guardado não leva nada dele, o `Display`
    e um `Debug` escrito à mão imprimem o utilizador com o segredo como `***`, e
    o segredo só se alcança pelo `Remote::credential`, pedindo-o pelo nome. O
    `PushRejected` — o erro que um trabalho de CI tem mais probabilidade de
    registar por inteiro — rende por esse mesmo `Display`. Derivar o `Debug` em
    vez disso faz cair três testes. O duplo em memória grava o URL sem
    credencial, porque um duplo que guardasse o autenticado punha o token na
    saída de falha do próprio teste.
  - **Um nome que o git recusaria é recusado aqui, pela regra que o recusou.** O
    `check_ref_name` aplica as regras do próprio git para um componente único, e
    um `-` inicial tem variante **própria** em vez de ser reportado como carácter
    proibido: tudo o que alguma vez invoque um processo lê `--force` como opção,
    pelo que validar aqui é também o que impede um futuro adaptador por
    subprocesso de transformar um nome de ramo numa flag. A regra viaja até quem
    chamou pelo `source` do `GitError::BadRefName`.
  - **As recusas em que um chamador pode falhar são recusas.** Sem segundo `init`
    (um segundo é quase sempre um ciclo que não deu conta de o primeiro ter
    resultado), sem commit vazio, sem commit sem autor, sem etiqueta movida —
    mover uma é como uma release que foi testada se torna uma que não foi — e um
    push de um ramo que não existe é recusado antes da rede.

  Duas coisas que a medição achou ao escrever:
  - **O `Diff::removed` era um campo que nada podia preencher.** O porto não
    tinha verbo que removesse, por isso um escritor de GitOps cujo manifesto
    renderizado desaparecesse não tinha como o dizer: um framework que só sabe
    acrescentar ficheiros transforma um recurso apagado num recurso que ninguém
    apaga. O `remove` existe porque o teste do `Diff` não havia maneira de passar
    sem ele.
  - **«Staged» não é «diferente».** Pôr em stage um ficheiro com o conteúdo que
    já tem não põe nada, e um framework que transformasse isso num commit enchia
    um histórico de registos de mudança nenhuma. O duplo calcula a diferença e
    recusa o commit.

- **D2 — a regra, como portão, antes do crate (2026-12-17).** O
  `check_core_layer` no `cargo-seiva`, com o
  `crates/cargo-seiva/tests/core_layer_stays_pure.rs` a corrê-lo sobre cada membro
  do workspace e sobre o lockfile resolvido em cada passagem de CI. Um crate
  declara o seu lado da linha com `[package.metadata.seiva] layer = "core"` ou
  `"satellite"`; o portão recusa então quatro coisas: um crate do núcleo cuja
  árvore de dependências alcance um runtime, um transporte ou um driver (`tokio`,
  `axum`, `hyper`, `reqwest`, `sqlx`, `sea-orm`, um cliente de base de dados —
  dezasseis nomes), um crate do núcleo que dependa de um satélite declarado, um
  valor de `layer` mal escrito e **um núcleo vazio**.

  Esta última responde à objecção que este próprio ADR levantou contra escrever o
  portão — «uma função de aptidão sobre um conjunto vazio é um no-op, e seria pior
  do que não haver portão, porque dá verde». Aqui o conjunto vazio é uma
  *violação*, por isso o no-op não pode acontecer em silêncio; e o núcleo não tem
  de esperar por uma directoria, porque uma declaração já chega para julgar. O
  `seiva-ports`, o `seiva-contract` e o `seiva-git` declaram-se núcleo hoje, e o
  portão nomeia-os numa asserção, pelo que tirar a declaração a um crate para pôr
  verde uma build vermelha também falha.

  Três coisas que a medição decidiu:
  - **A pertença é declarada, não derivada — porque as duas discordam.** Vinte e
    um crates deste workspace já satisfazem a *regra*, entre eles o
    `seiva-identity`, o `seiva-auth`, o `seiva-oauth` e o `seiva-scim`, enquanto a
    *taxonomia* do próprio D2 põe a confiança nos satélites e diz do núcleo «Nada
    mais». A regra e a taxonomia não escolhem o mesmo conjunto. **Onde cai de
    facto a fronteira é decisão de quem mantém**; o portão segura a fronteira que
    foi declarada e recusa-se a inventá-la.
  - **A travessia parte do manifesto, nunca da entrada do lockfile.** O
    `Cargo.lock` regista as dependências de *desenvolvimento* de um membro do
    workspace ao lado das verdadeiras, por isso uma travessia semeada pelo lock
    fazia o `seiva-git` «alcançar o `tokio`» pelo seu próprio executor de testes.
    Contam as dependências normais e de build, as opcionais incluídas; as de
    desenvolvimento não. Passado o primeiro salto, um crate externo é percorrido
    pelo grafo resolvido, que é a única maneira de se ver sequer um `tokio`
    transitivo a três crates de distância.
  - **O relatório nomeia o caminho.** `fake-core → fake-middle → tokio`, e não
    «este crate é impuro»: uma violação sobre a qual o leitor não consegue agir
    acaba dispensada em vez de corrigida. Onze sondas matam cada uma pelo menos
    dois testes, e duas delas só foram mortas depois de os fixtures ganharem um
    salto que atravessa para o lockfile — os testes originais percorriam só
    membros do workspace e por isso não provavam nem que o lock era lido nem que
    uma entrada com versão (`"tokio 1.49.0"`, o aspecto de 224 das entradas deste
    lockfile) fica sem a versão antes da comparação.

### Por construir

- **D1 — nada se mexeu.** Não há `seiva-orm`, nem `seiva-orm-derive`, nem
  `seiva-orm-schema`; o `seiva db` continua a chamar um binário externo para cada
  camada de dados, por isso o passo 3 do fluxo que a própria CLI imprime continua a
  falhar numa máquina limpa. O `SEIVA_ORM_DSN` não é lido em lado nenhum.
- **D2 — o crate `seiva-core` não existe.** A regra está aplicada (ver
  «Construído»), mas sobre crates que se declaram a si próprios e não sobre um
  crate guarda-chuva, e os três que a declaram são um núcleo por afirmação, não
  por montagem. Nada move ainda o `seiva-ports`, o `seiva-contract` e o porto
  `GitRepo` para um único `seiva-core`. *(Duas objecções antigas estão agora
  respondidas em vez de esperadas: a da «função de aptidão sobre um conjunto
  vazio» — um núcleo vazio é ele próprio uma violação — e a da «lista de nomes e
  não uma propriedade», ver «Construído».)*
- **D4 — o verbo não mudou.** *(Fechado a 2026-12-17; ver «Construído» acima.)*
- **D5 — sem adaptador.** O porto e o duplo existem (ver «Construído»); o
  `seiva-git-gix` não, nem a troca do subprocesso pelo porto na CLI. Até o
  adaptador aterrar, o porto torna testáveis os *chamadores* e não escreve
  repositório nenhum.

  **A decisão de dependência está agora medida em vez de adiada** (2026-12-21,
  `gix` 0.91.0, `cargo tree --edges normal` sobre um crate de rascunho fora deste
  workspace). As três coisas que a entrada acima perguntava:

  | | medido |
  | --- | --- |
  | Licença | `MIT OR Apache-2.0`, como o próprio Seiva |
  | MSRV | **1.95**, contra os **1.88** deste workspace |
  | Peso | depende inteiramente das features, abaixo |

  | features do `gix` | crates no fecho normal | o que chega |
  | --- | --- | --- |
  | `default-features = false` | **83** | nada pesado, e TLS nenhum |
  | por omissão | 127 | o `uluru`, que é **MPL-2.0** |
  | `blocking-network-client` | 101 | ssh e `git://`; ainda sem pilha de TLS |
  | `blocking-http-transport-reqwest-rust-tls` | **174** | `tokio`, `hyper`, `reqwest`, `rustls`, `aws-lc-rs` |

  Daquela tabela saem três consequências, e nenhuma delas é uma preferência:

  - **O adaptador é um crate excluído com job de CI próprio**, por duas razões
    independentes. O MSRV 1.95 está acima dos 1.88 do workspace — exactamente o
    precedente do `seiva-auth-webauthn`, que está excluído *porque* o
    `webauthn-rs` pede 1.89 — e o transporte https liga o `reqwest` e o `rustls`,
    que é exactamente a razão de o `seiva-llm-reqwest`, o `seiva-mail-smtp` e o
    `webhook-delivery-e2e` estarem excluídos. Qualquer uma das razões sozinha
    decide.
  - **O `push` por https é feature própria, não faz parte do adaptador.** Os
    verbos locais — `init`, `stage`, `remove`, `commit`, `branch`, `tag`, `diff`
    — custam 83 crates e TLS nenhum. Deixar entrar o transporte por omissão
    duplicava a árvore e punha uma pilha de TLS atrás de um crate cujo trabalho é
    escrever um commit.
  - **O `default-features = false` não é uma optimização, é a resposta da
    licença.** O `uluru` (MPL-2.0) só chega pelo `pack-cache-lru-static` do
    `gix-pack`, que as features por omissão ligam. O `deny.toml` permite MPL-2.0
    por crate para a pilha do WebAuthn e para mais nada; com as features por
    omissão desligadas não é preciso excepção nova. Uma cache de desempenho que
    valha uma excepção de licença é uma troca que alguém deve fazer de propósito,
    e isto regista que ninguém a fez.

  O que continua a ser decisão e não medição: se o `push` entra sequer na
  primeira fatia, ou se a CLI continua a invocar o processo só para esse verbo
  enquanto os verbos locais passam pelo porto.
- **D6 — o `examples/ngolacloud-mini` não existe**, e o portão que exigiria que uma
  capacidade nova lá aparecesse também não. As três fatias fundidas hoje (ADR 0038,
  0034, 0036) saíram todas sem lhe tocar, que é a regra que este ADR vai aplicar
  retroactivamente.

O estado é **Aceite (2026-12-16; construído em parte — ver «Estado da
implementação»)**.
