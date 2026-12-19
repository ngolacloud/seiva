# ADR 0057 — DuckDB nativo: um porto analítico de leitura, um executor embebido e o motor de dados em massa, num crate excluído (`seiva-duckdb`) que nunca escreve num store que não criou

- Estado: Aceite (2026-12-19; nada construído — ver «Estado da implementação»)
- Data: 2026-12-19
- Decisores: NgolaCloud
- Segue: ADR 0045 (a guarda de egress/SSRF), ADR 0055 (o schema do projecto, independente do ORM), ADR 0056 (o Seiva é uma framework de plataforma cloud-native)

## Contexto

Toda a pergunta analítica que um projecto Seiva faz hoje é respondida pelo motor
que também está a servir pedidos: um agregado da consola, um relatório, a
exportação de dados de um inquilino, um «quantos destes por dia» numa página de
administração. A camada de dados tem forma de Postgres e vai ter cada vez mais —
a ADR 0056 torna o ORM nativo como `seiva-orm`, e a ADR 0055 faz do
`schema/<project>.schema` o descritor das bases de dados do projecto. Nada nessa
pilha é mau a transacções. Tudo nela é a ferramenta errada para uma varredura
colunar sobre um ano de linhas, e o custo de a usar na mesma é pago pelos pedidos
que ficam atrás da varredura.

O [DuckDB](https://duckdb.org/) é um motor OLAP embebido: em processo, colunar,
vectorizado, com Parquet e armazenamento de objectos de primeira classe, e com a
capacidade de fazer `ATTACH` a outra base de dados e lê-la. É licenciado em MIT,
tal como o seu cliente de Rust. Adoptá-lo é adoptar quatro factos medidos, e três
deles são restrições e não características.

- **O modelo de concorrência dele é um processo, e isso é uma posição de desenho
  e não uma lacuna.** Dentro de um processo, várias escritoras são suportadas — as
  adições nunca entram em conflito, e duas que editem a mesma linha entram, com a
  perdedora a repetir. Entre processos é um processo leitor-escritor **ou** muitos
  só-leitura; a documentação diz que escrever a partir de vários processos não é
  suportado automaticamente nem é objectivo primário de desenho. A resposta
  estável para leitura-escrita concorrente entre instâncias é o DuckLake com
  catálogo em PostgreSQL — ou seja, Postgres outra vez — e o protocolo
  cliente-servidor que mudaria isto, o Quack, ainda estava beta no DuckDB 1.5.2.
  Um serviço replicado não pode partilhar um ficheiro DuckDB para escrita, e uma
  framework que ofereça um como store primário vai ser implantada assim.
- **O cliente de Rust compila o DuckDB.** O `duckdb` com a feature `bundled`
  constrói a fonte C++ através do crate `cc`, o que são minutos de C++ em cada
  máquina que o construa. A alternativa, uma `libduckdb` do sistema, tira-nos a
  versão das mãos e pede a cada adoptante que instale pacotes de desenvolvimento
  antes de o crate sequer compilar. A construção por omissão deste workspace não
  liga C++ nenhum hoje.
- **O alcance dele passa para lá do sistema de ficheiros.** As extensões `httpfs`
  e `postgres` abrem rede: um caminho `s3://`, um `ATTACH 'host=… dbname=…'`. A
  ADR 0045 diz que não há caminho suportado para um cliente de saída não
  protegido nesta framework, e um vector de SSRF em que o atacante escreve o URL
  de uma *fonte de dados* é o mesmo vector daquele em que escreve o URL de um
  webhook. É também o mais difícil de ver, porque a ligação é aberta por C++
  dentro do motor e não por Rust nenhum à frente do qual a guarda se possa pôr.
- **O repositório já tem uma forma para isto.** Um adaptador pesado e ligado em
  runtime é um crate *excluído* do workspace com `Cargo.lock` próprio e job de CI
  próprio — `seiva-auth-webauthn`, `seiva-data-dorm`, `seiva-data-sqlx`,
  `seiva-mail-smtp`, `seiva-mail-dns`. O padrão existe precisamente para que uma
  dependência que ninguém pediu seja uma dependência que ninguém liga.

Logo a pergunta a que esta ADR responde não é «deve o Seiva falar DuckDB». É
**quais das capacidades do DuckDB a framework adopta, e sob que invariante**,
dado que uma delas — ser a base de dados — é aquela contra a qual o próprio
modelo de concorrência dele argumenta, para as implantações que o Seiva serve.

## Decisão

**O `seiva-duckdb` é um crate, excluído do workspace, com três superfícies atrás
de três features, e uma invariante acima de todas elas: o DuckDB nunca escreve
num store que não criou, e nunca chega a um destino que a guarda de egress
partilhada não tenha aprovado.**

### D1 — Um crate, três superfícies, e não três crates

O porto analítico de leitura, o executor embebido e o motor de dados em massa
ligam todos a mesma `libduckdb`. Três crates compilariam o DuckDB três vezes, e a
construção em C++ é o custo dominante de o ter sequer. São antes três features de
cargo de um crate.

O nome é `seiva-duckdb` e não `seiva-orm-duckdb`, porque duas das três
superfícies não são o ORM, e um nome que diga o contrário convida um leitor a
procurar `#[derive(Model)]` num crate cujo trabalho principal é ler Parquet.

### D2 — O porto analítico de leitura (feature `analytics`)

O `seiva-ports` ganha um porto de consulta analítica: uma superfície estreita e
só-leitura para as perguntas que um relatório faz, declarada em termos que as
camadas puras podem nomear e honrada aqui. O adaptador responde-lhes de uma de
duas maneiras:

- faz `ATTACH` ao store do próprio projecto com `READ_ONLY`, para a consulta
  analítica correr no DuckDB sobre dados que continuam a viver no Postgres; ou
- lê Parquet que uma exportação já escreveu, localmente ou de armazenamento de
  objectos.

O caminho OLTP fica intocado. O `seiva-orm` mantém o caminho de escrita e as
leituras transaccionais; este porto existe para que uma varredura não as peça
emprestadas.

### D3 — O executor embebido (feature `executor`)

Um executor ao lado do `seiva-orm-sqlite` que a ADR 0056 nomeia e que ninguém
construiu ainda: implantações de processo único, ferramentas de linha de comandos,
instalações em edge e embebidas, e os produtos analíticos cujo conjunto de dados
inteiro é um ficheiro. O ficheiro `.duckdb` dele é o store dele, criado e possuído
por ele.

**A restrição de uma escritora por processo está documentada como propriedade
desta superfície e não escondida atrás dela.** Um projecto que escolha o executor
está a escolher um store que um processo escreve; a framework di-lo onde a escolha
é feita, na mesma voz com que diz que a guarda não tem escotilha de fuga.

### D4 — O motor de dados em massa (feature `bulk`)

`COPY TO` e `COPY FROM` sobre Parquet e CSV: exportação de dados de inquilino,
importação em massa, o «descarregar isto como ficheiro» da consola de
administração, os despejos analíticos que alimentam o caminho de Parquet do D2.
Isto é o DuckDB usado como ferramenta de dados e não como base de dados, e é a
superfície com menos risco novo — lê e escreve ficheiros que o chamador nomeou.

### D5 — Só-leitura sobre tudo o que não criou

As duas metades disto, que juntas são a invariante:

- **Qualquer store que o DuckDB não tenha criado é montado em `READ_ONLY`.** O
  Postgres do projecto, a base de dados de outro serviço, um ficheiro Parquet que
  outrem escreve: ler, nunca escrever. Não há opção, não há anulação e não há
  «permite este»; a ADR 0045 argumenta a forma geral disto e o argumento
  transfere-se sem mudança.
- **Os ficheiros dele próprio pode escrevê-los**, porque sob o D3 e o D4
  escrevê-los é o trabalho. O ficheiro `.duckdb` que o executor criou, o Parquet
  que uma exportação produziu, uma cache local: estes são do DuckDB e ele
  possui-os.

Isto reconcilia duas decisões que, à face, se lêem como contraditórias — «um
executor embebido» e «nunca escreve» — e a reconciliação fica escrita aqui em vez
de deixada para um leitor inferir. A linha é a **posse, não a direcção**: a
pergunta nunca é «isto é uma escrita» mas «este store existia antes de o
fazermos». Uma implantação que tenha genuinamente de escrever no seu store
primário através do DuckDB fá-lo fora da framework, com ligação própria, e assume
a decisão onde um leitor a consegue ver.

**É uma invariante testada e não uma convenção.** Uma convenção é o que o
`check_ip` da ADR 0045 teve durante uma fatia inteira: uma regra em que toda a
gente acreditava e que nada afirmava, até a medição mostrar que não lia nenhuma
das listas que estava documentado a ler. O portão aqui tem a mesma forma — um
teste de que um store estrangeiro montado recusa uma escrita, e uma sonda que
tira o `READ_ONLY` e o mata.

### D6 — Todo o destino passa primeiro pela guarda de egress

O `httpfs` e o `postgres` ficam cada um atrás da sua feature, e uma construção por
omissão não liga nenhuma. Quando são ligadas, **o host ou endereço é verificado
contra o `EgressPolicy` antes de o DuckDB ser informado dele** — `check_host` para
um alvo de `ATTACH`, `check_url` para uma fonte `s3://` ou `https://`, e
`check_ip` para um endereço resolvido, exactamente como o `seiva-mail-dns` faz a
um exchanger.

A verificação acontece do nosso lado da fronteira porque não pode acontecer do
outro: o socket é aberto por C++ dentro do motor, depois de a string ter sido
entregue. O que significa que a guarda aqui é um *portão sobre a string*, e a ADR
di-lo com todas as letras em vez de insinuar uma verificação no momento de discar
que não consegue fazer. Isso é mais fraco do que a ligação de resolver-e-fixar que
a ADR 0045 pede, e é a razão de o D6 ser uma regra sobre o que a framework entrega
e não uma afirmação sobre o que o DuckDB faz com isso.

### D7 — Como é distribuído

Excluído dos `members` do workspace, `duckdb` com `bundled`, `Cargo.lock` próprio,
job de CI próprio construído por `--manifest-path`. A construção por omissão do
workspace não liga C++, não compila DuckDB e não custa nada, que é o mesmo negócio
que o `seiva-mail-smtp` e o `seiva-mail-dns` já fazem.

## Alternativas consideradas

- **O DuckDB como quarto adaptador OLTP de um serviço replicado.** Recusado pelo
  modelo de concorrência medido: um processo leitor-escritor ou muitos só-leitura,
  e escrita multi-processo explicitamente fora dos objectivos de desenho. Uma
  framework a distribuir isto como adaptador normal estaria a distribuir um
  ficheiro que se corrompe ou tranca assim que alguém escale a implantação para
  duas réplicas — e escalar para duas réplicas é para o que serve uma framework
  cloud-native. O D3 mantém a capacidade e nomeia a restrição em vez de a esconder.
- **Três crates, um por superfície.** Recusado: três construções em C++ da mesma
  biblioteca, por uma fronteira que não compra nada. As features já dão a um
  chamador o direito de ligar só o que usa.
- **Uma `libduckdb` do sistema em vez de `bundled`.** Recusado: compila em
  segundos e não custa nada ao CI, mas um adoptante não consegue construir o crate
  enquanto não tiver instalado os pacotes de desenvolvimento do DuckDB, e a versão
  em jogo passa a ser a da distribuição em vez da que o lockfile nomeia.
- **Um membro do workspace atrás de uma feature.** Recusado: poria uma construção
  em C++ do DuckDB no caminho de toda a gente que corra `cargo test
  --all-features`, que é o comando que os portões deste repositório correm.
- **Deixar o DuckDB resolver e discar por si.** Recusado contra o «não há caminho
  suportado para um cliente de saída não protegido» da ADR 0045. A nota honesta
  está no D6: o que fica é um portão sobre a string, não uma ligação protegida, e
  esse limite é dito em vez de disfarçado.
- **O DuckDB como base de testes, no lugar do contentor de Postgres.** Recusado
  pelo dono, e a razão sobrevive à decisão: os testes da framework existem para
  dizer o que a produção faz, e o SQL do DuckDB não é o SQL do Postgres. Uma suite
  que fica verde num motor que o serviço nunca vai correr é uma suite que mente no
  único sentido que ninguém verifica. A dor em tempo de teste é real — este
  workspace corre a sua própria suite com `RUST_TEST_THREADS=4` por causa do pool
  do Postgres — e não vale a pena comprá-la com um sinal falso.

## Consequências

- **Desempenho.** O caminho analítico deixa de pedir emprestado CPU ao motor
  OLTP, que é a questão toda; uma varredura colunar sobre Parquet ou sobre um
  store montado não fica em fila atrás, nem à frente, de um pedido. Em
  contrapartida, um `ATTACH` de Postgres lê através do Postgres no momento da
  consulta, por isso uma varredura grande e repetida é melhor servida por exportar
  uma vez para Parquet (D4) do que por reler as tabelas continuamente — a própria
  documentação do DuckDB faz essa recomendação.
- **Segurança.** O D5 fecha o sentido da escrita por construção, e o D6 põe a
  política de egress única da framework à frente de cada string de destino. O que
  **não** fica fechado, e está escrito no D6 em vez de descoberto mais tarde: a
  discagem em si acontece dentro de C++, por isso isto é prevenção na fronteira e
  não a garantia de resolver-e-fixar que a ADR 0045 especifica. Uma string de
  `ATTACH` de `postgres` carrega também credenciais; elas pertencem a um segredo,
  nunca a uma string de ligação montada a partir de configuração, e nunca a uma
  linha de registo.
- **Custo de construção.** Um job de CI novo que compila o DuckDB de fonte C++.
  Esse é o preço do `bundled`, é pago uma vez por job em vez de na máquina de toda
  a gente, e o número pertence à fatia que acrescenta o job — **medido no runner,
  não estimado aqui**.
- **O MSRV não está sob portão para este crate, e isso é uma lacuna a sério.** O
  job `msrv` corre `cargo check --workspace --locked`, e um crate excluído não
  está no workspace, por isso nada no CI lê o MSRV deste crate. O `duckdb-rs`
  mantém um MSRV deliberadamente rolante e está na edition 2024 do Rust, que pede
  1.85 — abaixo do 1.88 medido deste workspace hoje, e nada anunciaria o dia em
  que subisse acima dele. O precedente é o `seiva-auth-webauthn`, que está
  excluído *porque* o `webauthn-rs` pede 1.89; a diferença é que aquele era um
  número conhecido e este mexe-se. Uma fatia que acrescente o crate deve
  acrescentar a verificação que o lê.
- **O semver também não está sob portão para ele**, pela mesma razão: o
  `cargo semver-checks --workspace` cobre os membros. Qualquer superfície
  publicada que este crate crie fica fora dessa rede até algo ser acrescentado
  para a cobrir.
- **Licenciamento.** O DuckDB e o `duckdb-rs` são MIT, e o `cargo deny` corre
  contra o manifesto do próprio crate no job dele, como faz para todos os outros
  crates excluídos.
- **Âmbito que a framework não assume.** Não é um segundo caminho de escrita, não
  é um substituto do `seiva-orm`, não é um planeador de consultas que as camadas
  puras consigam ver, e não é razão para um crate de `domain` nomear um tipo de
  coluna. O porto analítico é um porto; o motor por trás dele fica do lado de lá.

## Estado da implementação (2026-12-19)

**Nada nesta Decisão está construído.** Não há crate `seiva-duckdb`, não há porto
analítico no `seiva-ports`, não há job de CI e não há dependência de `duckdb` em
lado nenhum do repositório — medido, não assumido: o `duckdb` não aparece em
manifesto nenhum nem em lockfile nenhum.

Duas das três coisas sobre que esta Decisão assenta estão elas próprias por
construir, o que define a ordem em vez de a bloquear. A ADR 0056 está construída
em parte, e a família `seiva-orm` que ela renomeia — incluindo o
`seiva-orm-sqlite` ao lado do qual o D3 se senta — ainda não existe; o
`crates/seiva-ports` existe, por isso o porto do D2 tem onde aterrar. A guarda da
ADR 0045 existe e é o que o D6 chama.

As fatias que esta Decisão implica, a prova mais pequena primeiro:

- **O crate e o motor em massa (D1, D4, D7).** Um crate excluído, `bundled`,
  lockfile e job de CI próprios, e `COPY TO`/`COPY FROM` sobre Parquet e CSV
  locais. Não precisa de porto, nem de feature de rede, nem de store montado, por
  isso é a fatia que prova a construção e o job sem provar mais nada — e é onde o
  custo de compilação é medido no runner.
- **A invariante de só-leitura (D5).** O auxiliar de montagem, a recusar uma
  escrita a um store estrangeiro, com a sonda que tira o `READ_ONLY`.
- **O porto analítico (D2).** O porto no `seiva-ports`, o adaptador por trás dele,
  e um duplo em memória, para um produto poder provar as suas próprias decisões
  analíticas sem um DuckDB.
- **Os destinos protegidos (D6).** O `httpfs` e o `postgres` atrás das features
  deles, cada string de destino pelo `EgressPolicy` primeiro.
- **O executor embebido (D3).** Por último, porque é a superfície que espera que a
  família `seiva-orm` da ADR 0056 exista de todo.
