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

**Emendado a 2026-12-21: o Postgres sai do âmbito.** Esta decisão dizia primeiro
`httpfs` e `postgres`, e construir o D4 e o D5 mediu que as duas metades não podem
ser ambas verdadeiras. Não há feature `postgres` nenhuma atrás da qual pôr uma
guarda — lido nos manifestos do `duckdb` 1.20001.0 e do `libduckdb-sys` 1.20001.0,
nenhum deles menciona Postgres em sítio nenhum. O scanner é uma extensão
**carregável**, por isso a única estrada até ao `ATTACH … (TYPE postgres)` é
`INSTALL`/`LOAD` em tempo de execução, e é precisamente a porta que a fatia do D4
fechou e trancou (`autoinstall_known_extensions` e `autoload_known_extensions`
desligados, `lock_configuration` ligado) depois de medir o DuckDB a ir buscar uma
extensão à rede a meio de uma consulta, em silêncio.

Portanto um dos dois tinha de ceder, e o cadeado fica. O DuckDB no Seiva lê
Parquet, CSV e stores que são dele ou que lhe entregaram só para ler; não estica o
braço para dentro de outra base de dados viva. O Postgres do projecto é lido pelo
`seiva-orm`, que é onde as leituras transaccionais já vivem (a nota do próprio D2
sobre o caminho OLTP diz o mesmo). Uma aplicação que precise mesmo de DuckDB sobre
Postgres pode construir o seu crate com o seu motor — o que não pode é lá chegar
por este enquanto a configuração estiver trancada, e essa é a resposta pretendida
e não um descuido.

O que resta do D6 é o `httpfs`, atrás da sua feature, com uma construção por
omissão a não ligar nada. Quando é ligada, **o host ou endereço é verificado
contra o `EgressPolicy` antes de o DuckDB ser informado dele** — `check_url` para
uma fonte `s3://` ou `https://` e `check_ip` para um endereço resolvido,
exactamente como o `seiva-mail-dns` faz a um exchanger.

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

## Estado da implementação (2026-12-20)

**Três fatias estão construídas: o crate com o motor em massa, a invariante de
só-leitura, e o porto analítico de leitura.** O D3 e o D6 não estão construídos.

### Construído

- **`seiva-duckdb`, o crate excluído (D1, D7).** Um crate com uma feature até
  agora, `bulk`; `Cargo.lock` próprio; job de CI próprio, construído por
  `--manifest-path`. Uma construção por omissão dele depende do `thiserror` e de
  mais nada — quatro crates na árvore inteira, zero `duckdb`, zero C++.
  - **O job de CI afirma esse negócio em vez de o descrever.** Um passo corre
    `cargo tree --edges normal` sem features e reprova se o `duckdb` ou o
    `libduckdb-sys` aparecer em qualquer parte da saída. Afirmado sobre o grafo de
    dependências e não sobre o log da construção, porque uma construção em cache
    não imprime linha `Compiling` nenhuma e um grep ao log passaria pela razão
    errada. **O controlo está dentro do passo**: a seguir corre o mesmo padrão
    sobre `--all-features` e reprova se *não* encontrar nada, de modo que a
    verificação não pode passar por o padrão ter deixado de casar. O próprio
    padrão é `duckdb v[0-9]` e não um `duckdb` simples, porque o `cargo tree`
    imprime o caminho do crate na primeira linha e esse caminho acaba em
    `seiva-duckdb` — um padrão mais solto reprova o passo para sempre, por uma
    razão que ninguém adivinharia pela mensagem. Medido: 0 e 2.
  - **O custo de compilação, medido nesta máquina a frio** (22 núcleos, `-j 4`):
    **24 min 24 s** de relógio, cerca de **47 minutos de CPU**, **7,0 GB de pico
    de RSS**. É este o número que a exclusão existe para manter fora do `check`,
    e é por isso que o job leva o `Swatinem/rust-cache` com chave só para este
    crate.
  - **`default-features = false` é carga, não arrumação.** O conjunto de features
    por omissão do `libduckdb-sys` é `capi-v1, vcpkg, pkg-config, download-lib`, e
    o `download-lib = ["dep:ureq"]` mete um cliente HTTP com pilha de TLS própria
    — `ureq`, `rustls`, `ring`, `aws-lc-rs`, `aws-lc-sys` — num crate cujo
    trabalho inteiro é ler ficheiros locais. Medido: **160 pacotes com as
    omissões, 128 sem elas.** O `capi-v1` sobrevive ao corte porque o crate
    `duckdb` já o pede pelo nome; sem um de `capi-v1`/`capi-v2` o `libduckdb-sys`
    é um `compile_error!`, e o crate `duckdb` não reexporta nenhum dos dois — por
    isso há exactamente uma grafia correcta aqui, e é esta.
  - **A construção `bundled` não chega à rede.** O `bundled` descomprime o
    `duckdb.tar.gz` que o crate traz e compila-o com o `cc`; o caminho de
    descarregamento no build script do `libduckdb-sys` está atrás de
    `all(not(feature = "bundled"), feature = "download-lib")`, e este crate não
    satisfaz nenhuma das duas metades. Lido no build script, não assumido.
  - **A versão escreve-se `1.20001` e não `1.2`.** O duckdb-rs numera as suas
    versões `1.2<upstream>`, por isso um requisito `1.2` quer dizer em silêncio
    «o 1.x mais recente que houver». Um requisito deve nomear a versão que foi
    testada.
- **O motor em massa (D4)** — `crates/seiva-duckdb/src/bulk.rs`. `export`
  (`COPY (consulta) TO`), `import` (`COPY tabela FROM`, a acrescentar a uma tabela
  que o chamador moldou) e `create_from` (`CREATE TABLE AS SELECT * FROM read_…`,
  a tirar colunas e tipos do próprio ficheiro, que é como uma importação de
  Parquet evita converter em silêncio). O `Format` é um enum fechado de `Parquet`
  e `Csv`, nunca uma string do chamador, porque o formato chega ao SQL como
  palavra-chave e um `&str` aí seria o único buraco que as regras abaixo não
  fecham. Vinte e nove testes ao todo, vinte e três deles sobre ficheiros a sério
  num `tempfile::TempDir`.
  - **O DuckDB vai buscar sozinho as extensões que lhe faltam, e isso teve de
    ser fechado.** É o achado mais útil desta fatia e veio de uma sonda que se
    destinava a provar outra coisa, bem mais aborrecida. A afirmação em teste era
    «sem `features = ["parquet"]`, um `COPY` de Parquet falha». Não falha: uma
    construção sem a feature exporta Parquet alegremente, porque o DuckDB repara
    na extensão em falta e **vai buscá-la a `extensions.duckdb.org` a meio da
    consulta**. Medido: a exportação levou **571 ms** em vez de uns poucos, o
    `duckdb_extensions()` passou de **uma extensão carregada para duas**, o
    `parquet` voltou com `installed = true`, e o programa não imprimiu nada.
    - Ou seja: um crate que declara que extensões *liga* não decide que extensões
      *corre*. O `Engine::in_memory` emite
      `SET autoinstall_known_extensions = false` e
      `SET autoload_known_extensions = false`, e as duas metades são precisas: só
      com a primeira desligada, o DuckDB ainda carrega uma cópia já pousada em
      `~/.duckdb/extensions` pelo descarregamento de outro programa qualquer — que
      é como isto passaria no CI numa máquina quente e reprovaria numa fria.
      Sondado: desligar qualquer uma das linhas reprova dois testes.
    - **E depois tranca a configuração, porque a porta tinha maçaneta por
      dentro.** A primeira versão desta entrada afirmava que, com as definições
      desligadas, «o que este crate pode fazer é exactamente aquilo com que foi
      compilado». Era uma afirmação a mais, e a medição di-lo: um chamador que
      tenha o motor na mão corre `SET autoload_known_extensions = true` pelo
      `Engine::execute`, **passa**, o valor vira, e o DuckDB volta a ir buscar
      extensões a meio da consulta. «As definições estão desligadas» era uma
      afirmação sobre o que o construtor fez, não sobre o que o motor pode fazer.
      O `SET lock_configuration = true` é o que a torna na segunda: medido, a
      reabertura passa a falhar e o valor fica em `false`.
    - **A tranca custa todos os outros botões de execução, e é por isso que há o
      `Limits`.** Um motor trancado recusa um `memory_limit`, por isso o
      `Engine::in_memory_with(Limits { memory_mib, threads })` aplica os botões
      que valem a pena **antes** da tranca — e a ordem é ela própria sondada:
      trocar as duas chamadas reprova dois testes. O `Limits` é uma estrutura
      fechada de **números** e não um `&[(&str, &str)]` de definições, porque
      `autoload_known_extensions` é um nome de definição: a forma óbvia devolvia
      ao chamador a chave da porta.
    - Seis testes seguram isto tudo. Um afirma o
      `install_mode = 'STATICALLY_LINKED'` que o próprio DuckDB diz para o
      `parquet`, de modo que deixar cair a feature por acidente reprova a suite em
      vez de ir calado para a rede. Um afirma que as duas definições estão
      desligadas. Um pede o `read_json_auto` — a extensão `json`, que este crate
      não liga — e exige que a consulta **falhe**, com a leitura de um CSV local
      como controlo de que o que falta é a extensão e não a chamada. Um exige que
      a reabertura falhe. Um exige que os limites tenham pegado *e* que a tranca
      tenha vindo depois deles. Um pede dois números de threads **diferentes** e
      exige que cada um volte, para que o limite não possa ser um valor por
      omissão que calhe de bater certo.
    - Isto torna a fronteira do D6 real uma fatia mais cedo. Seja o que for que o
      `httpfs` venha a custar, há-de chegar como feature e pela guarda de egress,
      e não porque uma consulta pediu com jeitinho. O `postgres` não chega de
      todo: é esta tranca que o põe fora do âmbito, e o D6 di-lo.
  - **O caminho é escapado, não recusado.** O `COPY … TO '<caminho>'` leva um
    literal e parâmetro ligado nenhum, por isso o caminho é concatenado e as
    plicas são **duplicadas** — o escape do próprio SQL. Recusar teria sido a
    resposta fácil e a errada: `/tmp/o'brien.parquet` é um nome de ficheiro
    legítimo, e há um teste que escreve exactamente nesse nome e o lê de volta
    pelo DuckDB.
  - **Todo o esquema é recusado, por uma regra só.** Um caminho que contenha
    `://` é recusado antes de se discar ou escrever o que quer que seja, mesmo
    não tendo esta fatia nem `httpfs` nem `postgres` e falhando o DuckDB nele de
    qualquer maneira. A recusa está cá para que ligar essas features no D6 seja
    uma porta **nova** e não uma antiga que começou a abrir-se em silêncio — e há
    um teste que pergunta ao `duckdb_extensions()` directamente, para provar que
    a recusa é da guarda e não de uma extensão em falta.
    - O primeiro rascunho trazia uma lista de prefixos — `s3://`, `gcs://`,
      `az://`, `file://` e mais oito — e **uma sonda que desligou a lista inteira
      não mudou resultado de teste nenhum**: cada entrada contém `://`, por isso a
      regra geral já fazia o trabalho todo e a lista não provava nada. Foi
      apagada. Uma lista teria também de ser mantida a par do que cada extensão
      acrescenta, que é o contrário daquilo de que uma recusa deve depender.
  - **Um nome de tabela é validado *e* citado.** Validar sozinho parte uma
    palavra reservada legítima (`COPY order FROM …` é erro de sintaxe); citar
    sozinho aceita um nome que carregue um `"`. Os dois, com um qualificador de
    esquema permitido e cada parte verificada por si. O teste-cabeçalho exporta e
    depois importa para `events"; DROP TABLE users; --`, e afirma a recusa **e**
    que a `users` ainda tem a sua linha.
  - **O `Debug` não imprime ligação nenhuma.** `Engine { .. }`, fixado por um
    teste, para que os logs de uma ferramenta de dados não comecem a carregar
    handles.
  - **Só em memória, de propósito.** Esta fatia não abre base de dados nenhuma em
    ficheiro: o `.duckdb` que um executor cria e possui pertence ao D3, e montar
    o que quer que seja pertence ao D5.

- **A invariante de só-leitura (D5)** — o `attach_read_only`, a única montagem
  que este crate oferece, e o `detach`. Sem parâmetro de modo: «todo o store que
  o DuckDB não criou é montado `READ_ONLY`» é a invariante, e um
  `attach(caminho, alias, modo)` tê-la-ia tornado num valor por omissão. Seis
  testes.
  - **A invariante é uma propriedade da superfície da API e não do motor, e é a
    medição que o diz.** O `SET lock_configuration = true` não ajuda aqui: um
    motor trancado continua a aceitar um `ATTACH 'outro.duckdb' AS x` simples, e
    uma escrita por ali continua a aterrar no disco — medido. Não há definição
    nenhuma do DuckDB que proíba uma montagem com escrita e deixe o `COPY` a
    funcionar. Logo a fronteira não pode ser uma vedação.
  - **Por isso o `execute` passou a `execute_raw`.** Quem precisa de mais do que
    as operações tipadas não fica bloqueado — escreve `execute_raw`, e essa
    palavra fica no código dele onde um leitor a vê. A ADR 0045 faz o mesmo
    argumento sobre o egress: uma guarda com atalho suportado é uma sugestão, e a
    alternativa honesta é uma porta que diz o que é. A própria fixture da suite
    passa por essa porta, de propósito: a única maneira de **construir** um store
    estrangeiro para testar contra ele é ser um chamador que saiu da invariante —
    que é exactamente o que a fronteira descreve.
  - **O teste-cabeçalho tenta cinco escritas diferentes** — `INSERT`, `UPDATE`,
    `DELETE`, `CREATE TABLE`, `DROP TABLE` — contra um store estrangeiro montado,
    exige que todas sejam recusadas, e depois relê o ficheiro com um motor novo
    para provar que os bytes no disco não se mexeram. Sondado: tirar o
    `READ_ONLY` do `ATTACH` mata-o.
  - **De um store estrangeiro pode-se exportar**, que é onde o D5 encontra o D4 e
    porque é que só-leitura não é o mesmo que inútil: o objectivo de montar a base
    de dados de outro é tirar dados de lá. Um teste faz a viagem toda — montar,
    `COPY TO` para Parquet, reler o Parquet, verificar o valor.
  - **Um alias é um nome só, e essa é uma regra diferente da de um nome de
    tabela.** O primeiro rascunho usava a regra da tabela para ambos, e o `a.b`
    passava: o DuckDB respondia então `Parser Error: syntax error at or near "."`.
    Uma recusa, mas do DuckDB e não nossa — a forma de uma guarda que na verdade
    empurra a conta para a frente. A regra do alias é agora a regra partilhada das
    partes e mais nada: um `contains('.')` explícito esteve lá até uma sonda o
    desligar e **nenhum teste mudar de resposta**, porque a regra das partes só
    permite `[A-Za-z0-9_]` e já recusava um ponto.
  - **Um ficheiro em falta não é verificado**, de propósito: um
    `ATTACH … (READ_ONLY)` de um caminho que não existe já falha com a mensagem
    do próprio DuckDB a nomear o caminho, e verificar antes seria uma verificação
    que mente no instante em que o ficheiro desaparece entre o stat e a montagem.
    Um teste afirma que a mensagem nomeia o ficheiro.
  - **O `detach` solta mesmo**, e essa asserção existe porque uma sonda deu pela
    falta dela: um `detach` que não fizesse nada passava todos os outros testes
    daqui. Depois de soltar, o nome deixa de resolver.

- **O porto analítico de leitura (D2)** — o porto em
  `crates/seiva-ports/src/analytics.rs`, o duplo em
  `crates/seiva-testing/src/analytics.rs`, e o adaptador em
  `crates/seiva-duckdb/src/analytics.rs` atrás da feature `analytics`. Vinte e
  oito testes: oito no porto, seis no duplo, catorze no adaptador contra um
  DuckDB a sério.
  - **Uma pergunta é um nome e os seus argumentos, e o SQL vive no adaptador.**
    `Question::named("consumption").with("tenant", Value::Text(…))` de um lado, e
    `Analytics::over(engine).question("consumption", "SELECT …", &["tenant"])` do
    outro. A camada de aplicação nunca soletra um dialecto, que é precisamente o
    acoplamento que o porto existe para evitar; o preço é uma linha de
    infra-estrutura por pergunta, e o que ela compra é um único sítio onde toda a
    pergunta pode ser obrigada a obedecer ao D5 hoje e ao D6 amanhã, em vez de
    cada caso de uso lhes obedecer por honra.
  - **Os nomes dos argumentos são verificados contra os que a pergunta declara,
    por ordem.** Os marcadores `?` ligam-se por posição, por isso um chamador que
    passe os valores certos com os nomes trocados receberia uma resposta ligada de
    través em vez de um erro. Três casos estão testados — um argumento em falta,
    um a mais, e um mal escrito — e cada um é recusado com uma mensagem que nomeia
    o que a pergunta leva e com que foi perguntada.
  - **Uma resposta são linhas de um `Value` próprio e pequeno, com os nomes das
    colunas ao lado.** Oito variantes e mais nenhuma: `Null`, `Bool`, `Int`,
    `Float`, `Decimal { units, scale }`, `Text`, `Bytes`, `Instant`. O porto não
    carrega dependência nenhuma — nem `serde`, nem `chrono`, nem DuckDB — por isso
    um crate de aplicação que o use não liga nada de novo.
  - **O dinheiro sobrevive, e é essa a razão toda de o `Decimal` ser uma
    variante.** Um decimal é carregado como unidades inteiras e uma escala à
    saída *e* à entrada, nunca aproximado para um `f64`. Ler importa; ligar
    importa mais, porque um filtro ligado a 123,45000000000001 selecciona em
    silêncio as linhas erradas, em vez de imprimir visivelmente o número errado.
    - **O primeiro teste de ligação não provava isto, e foi uma sonda que o
      disse.** Ligar 12,34 como `units as f64 / 10^scale` não mudou resultado
      nenhum: aquele valor sobrevive à ida e volta por um double com proximidade
      bastante para a comparação do DuckDB casar na mesma. O teste pede agora
      `123456789012345678,91`, cujo double mais próximo é `123456789012345680`, e
      senta uma linha vizinha a um cêntimo de distância — assim uma aproximação
      que falha devolve zero linhas e uma que arredonda devolve o inquilino
      errado. A sonda passa então a matá-lo.
  - **Um número largo de mais para o porto falha em vez de truncar.** `UBIGINT`,
    `HUGEINT` e `UHUGEINT` colapsam em `Int` **só quando o valor cabe**; passado
    isso a pergunta é recusada, nomeando a coluna. Um relatório que responde em
    silêncio `i64::MAX` é pior do que um que falha. Sondado: um `as i64` no lugar
    do `try_from` mata o teste.
  - **Um tipo sem forma no porto é recusado, não achatado.** As datas, as horas e
    as formas aninhadas (list, struct, map, array, union) não têm `Value`, e uma
    instalação que precise de uma converte no seu próprio SQL, onde a escolha da
    grafia fica à vista. O match leva ainda um caso apanha-tudo que recusa, porque
    o `duckdb::types::Value` cresce entre versões e um tipo que este adaptador
    nunca viu deve tornar-se uma recusa e não um palpite.
  - **Uma resposta vazia continua a levar os nomes das colunas**, lidos do
    statement quando não há linha de onde os ler — um relatório não consegue
    desenhar uma tabela vazia sem os cabeçalhos. Sondado: tirar esse recurso mata
    o teste.
  - **Uma resposta irregular não se consegue construir.** O `Answer::new` conta
    cada linha contra as colunas e recusa, nomeando a linha e as duas larguras. O
    construtor é a única entrada, por isso nenhum consumidor tem de se defender de
    uma linha curta.
  - **O `Debug` imprime os nomes das perguntas e nunca o SQL delas** nem o motor.
    Os statements de uma instalação não são segredo, mas uma linha de log não é o
    sítio deles. Sondado: acrescentar o SQL à saída do `Debug` mata o teste.
  - **A API do DuckDB é bloqueante, por isso cada pergunta corre numa thread
    bloqueante**, e o motor senta-se atrás de um `Mutex`. Essa é a forma honesta e
    não uma optimização em falta: o DuckDB é um processo leitor-escritor único, e
    uma pool só mudaria a contenção para um sítio mais difícil de ver. O
    `ask_blocking` é público ao lado do porto `async`, e um teste chama-o sem
    runtime nenhum.
  - **O duplo nomeia o que conhece.** O `ScriptedAnalytics` responde de um mapa de
    respostas guionadas, e uma pergunta sem guião é um **erro que lista os nomes
    que ele tem** — nunca uma resposta vazia, que é a forma que transforma uma
    gralha num teste numa asserção passada sobre coisa nenhuma. Regista também a
    pergunta **antes** da procura, para o teste que falha poder ver o que foi
    perguntado. Ambas as coisas estão sondadas: devolver uma resposta vazia, ou
    registar depois, mata um teste cada. Não precisa de dependência e portanto não
    tem feature.
  - **O porto chega às outras duas fatias.** Um teste responde a uma pergunta a
    partir de um store anexado só-leitura (D5), outro a partir de Parquet
    exportado e reimportado pelo motor em massa (D4) — por isso as três
    superfícies ficam demonstradas como um crate só, e não três que calham
    partilhar uma pasta.

### Por construir

A ADR 0056 está construída em parte, e a família `seiva-orm` que ela renomeia —
incluindo o `seiva-orm-sqlite` ao lado do qual o D3 se senta — ainda não existe,
o que define a ordem do D3 em vez de o bloquear. A guarda da ADR 0045 existe e é
o que o D6 chama.

As fatias que faltam:

- **Os destinos protegidos (D6).** O `httpfs` atrás da feature dele, cada string
  de destino pelo `EgressPolicy` primeiro. **Uma decisão já cortou a fatia ao meio
  e duas medições dizem que o resto não é simplesmente a fatia seguinte**, e ficam
  aqui registadas em vez de voltarem a ser descobertas:
  - **A metade Postgres foi-se, e o cadeado fica** — decidido a 2026-12-21, e a
    Decisão acima é emendada em vez de reinterpretada em surdina. A medição que o
    forçou: não existe feature `postgres` em manifesto nenhum dos dois, por isso a
    única estrada até lá era o `INSTALL`/`LOAD` que o D4 trancou.
  - **O `httpfs` implica outra construção do motor.** Nos dois crates a feature
    arrasta o `bundled-cmake`, que troca a construção por amálgama do `cc` por uma
    construção **CMake** do DuckDB e acrescenta o `pkg-config` e o OpenSSL. Os 24
    minutos e os 7,0 GB medidos acima são os da amálgama; não descrevem esta.
  - **E não se consegue compilar de todo na máquina de desenvolvimento.** O
    `cmake` não está lá instalado, por isso a feature não se constrói nem se testa
    localmente. O `ubuntu-latest` traz cmake, por isso o CI conseguiria — em cima
    de um job que já leva cerca de 32 minutos e já guarda uma entrada de cache de
    2 GiB contra o orçamento de 10 GB do repositório.
  - Nada fica desprotegido enquanto isto espera: o motor em massa recusa hoje
    **todo** o caminho que contenha `://`, por isso um destino remoto é uma recusa
    e não uma discagem por verificar.
- **O executor embebido (D3).** Por último, porque é a superfície que espera que a
  família `seiva-orm` da ADR 0056 exista de todo.
