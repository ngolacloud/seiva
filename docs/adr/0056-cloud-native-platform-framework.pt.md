# ADR 0056 — O Seiva é uma framework de plataforma cloud-native: o ORM passa a nativo (`seiva-orm`), a fronteira de crates é redesenhada, e o git passa a componente de primeira classe

- Estado: Aceite (2026-12-16; nada construído — ver «Estado da implementação»)
- Data: 2026-12-16
- Decisores: NgolaCloud
- Substitui: ADR 0030 (a camada de dados plugável)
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
| `dorm-jobs` | `seiva-jobs` | **é** o ADR 0034, construído: SKIP LOCKED, leases que expiram, backoff, dead-letter |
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

O ADR 0034 é substituído pela chegada do `dorm-jobs` como `seiva-jobs`; o gateway do ADR
0004 passa a costura interna em vez de fronteira entre repositórios. Os dois precisam da
sua própria entrada de estado, não de uma redefinição em silêncio.

Os 62 ADRs do próprio DORM não viajam. As decisões que ainda obrigam passam a ADRs aqui,
por número, e o resto fica arquivado com o repositório.

## Estado da implementação (medido a 2026-12-16)

**Nada desta Decisão está construído.** A medição por trás do Contexto é real e
reproduzível; a Decisão não está começada. O `crates/seiva-orm` não existe, o `seiva db`
continua a invocar o `dorm`, o `seiva module split` continua a ser a única grafia, não há
`seiva-git` nem `examples/ngolacloud-mini`.

O que já aponta neste sentido, e está construído: o schema do projecto do ADR 0055 (o ORM
consome-o), as fitness functions do `seiva lint` que o D2 reutiliza, e a adoption canary
que o D6 estende.
