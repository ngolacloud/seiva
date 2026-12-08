# Benchmarks: Seiva vs frameworks web em Rust

Esta página mede o Seiva contra os frameworks com que uma equipa de Rust o
compararia de facto: **axum puro** (o router sobre o qual o Seiva assenta),
**actix-web**, **Poem**, **Rocket** e **Loco.rs** (o vizinho mais próximo com
baterias incluídas). O mesmo contrato, a mesma máquina, CPUs fixados, cinco
rondas, mediana e dispersão.

O arnês vive em
[`benchmarks/rust-frameworks/`](https://github.com/ngolacloud/seiva/tree/main/benchmarks/rust-frameworks);
o README dele é o método completo. Tudo o que está abaixo se reproduz com
`./run.sh all`.

> **Lê as ressalvas.** Uma máquina de desenvolvimento, loopback, um handler
> quase vazio. Os números mostram onde o Seiva está e quanto custam as suas
> predefinições por pedido; não são um rácio universal. Mede no teu hardware
> antes de citares um.

## Num parágrafo

Num pedido trivial o Seiva serve **cerca de 60% do débito do axum puro**: ao
nível do Rocket, acima do Loco, abaixo do actix-web e do Poem. Com a mesma
carga oferecida, a latência fica junto do Rocket e do Loco: **p99 de cerca de
0,4 ms**, contra 0,22–0,24 ms dos routers puros. Essa diferença é o que custam
por pedido as camadas sempre ligadas do Seiva (cabeçalhos de segurança, request
id, timeout por pedido, as camadas do módulo e da facade): cerca de **13 µs de
CPU por pedido** nesta máquina. Ao lado do Loco, o outro framework com
baterias, o Seiva é mais rápido em todas as passagens, arranca com metade da
memória, compila em cerca de metade do tempo e entrega um binário com menos de
metade do tamanho.

## O que foi medido

Sete servidores, um contrato (sem base de dados):

- `GET /health`: um corpo JSON pequeno. O Seiva responde no seu `/health/live`
  de origem, em vez de uma rota acrescentada ao código gerado.
- `POST /v1/notes`: ler `{"title"}`, `422` com o título em branco, tirar o id
  seguinte, **guardar** a nota num `Mutex<HashMap>`, responder
  `201 {"id","title"}`. Guardar é a escrita que o repositório em memória do
  scaffold do Seiva faz, por isso todas as apps fazem o mesmo trabalho.

| Servidor | Versão | O que é |
|---|---|---|
| axum | 0.8.9 | router puro, a referência |
| actix-web | 4.22.0 | predefinições; um runtime de uma thread por worker |
| Poem | 3.1.12 | predefinições |
| Rocket | 0.5.4 | predefinições de release |
| Loco.rs | 1.4.0 | o starter oficial (`--db none --bg blocking --assets none`), com a configuração de produção gerada |
| Seiva | este commit | `seiva project new` + `seiva module new notes`, com o `create` declarado `#[public]` e o rate limiting desligado pela sua variável |
| seiva-quiet | este commit | o mesmo binário com `RUST_LOG=warn` |

O `seiva-quiet` existe porque o publicador de eventos do scaffold regista uma
linha `info` por nota criada (100 linhas para 100 POSTs; nenhum outro servidor
regista nada por pedido com as suas predefinições). Separa o framework dessa
escolha do scaffold.

**Montagem.** Intel Core Ultra 9 185H, Linux 7.0, governador `performance`,
rustc 1.99.1, `oha` 1.17.0. Servidor fixado em dois P-cores físicos (CPUs 6–9)
com 4 worker threads em todos os frameworks; gerador de carga noutros dois
P-cores (CPUs 1–4), 64 ligações. Por passagem: 3 s de aquecimento, 10 s
medidos. Cinco rondas, com a ordem dos frameworks a rodar em cada ronda e um
processo novo de cada vez. Antes de cada passagem o runner esperou até haver
menos de 3 de 22 CPUs ocupados; o valor medido foi mediana 0,37, máximo 1,43.
Todos os pedidos de todas as passagens medidas responderam com o status
esperado.

## Resultados

Mediana de cinco rondas, mínimo–máximo entre parênteses.

### GET /health, ciclo fechado

| Servidor | req/s | vs axum | p50 ms | p99 ms |
|---|---:|---:|---:|---:|
| axum | 192 757 (174 819–194 944) | 100% | 0,317 | 0,733 |
| actix-web | 204 885 (196 502–212 355) | 106% | 0,078 | 5,696 |
| Poem | 175 801 (174 590–181 593) | 91% | 0,350 | 0,784 |
| Rocket | 112 632 (109 131–113 070) | 58% | 0,568 | 1,012 |
| Loco.rs | 93 039 (91 677–96 562) | 48% | 0,686 | 1,260 |
| **Seiva** | 119 119 (112 249–121 671) | 62% | 0,533 | 0,977 |
| seiva-quiet | 121 603 (118 838–122 132) | 63% | 0,524 | 0,944 |

### POST /v1/notes, ciclo fechado

| Servidor | req/s | vs axum | p50 ms | p99 ms |
|---|---:|---:|---:|---:|
| axum | 154 294 (141 753–155 776) | 100% | 0,397 | 0,810 |
| actix-web | 180 684 (167 309–184 381) | 117% | 0,343 | 0,539 |
| Poem | 156 626 (146 788–158 580) | 102% | 0,391 | 0,794 |
| Rocket | 95 809 (85 989–98 430) | 62% | 0,665 | 1,194 |
| Loco.rs | 85 070 (80 105–85 641) | 55% | 0,716 | 1,508 |
| **Seiva** | 89 782 (86 700–90 219) | 58% | 0,676 | 1,421 |
| seiva-quiet | 99 897 (98 771–101 462) | 65% | 0,607 | 1,261 |

### POST /v1/notes a 20 000 req/s fixos (com correcção de latência)

A mesma carga oferecida para todos, por isso estas latências comparam-se
directamente (em ciclo fechado a latência reflecte sobretudo o débito).

| Servidor | p50 ms | p99 ms |
|---|---:|---:|
| axum | 0,094 (0,093–0,121) | 0,239 (0,223–2,228) |
| actix-web | 0,084 (0,083–0,102) | 0,220 (0,211–0,341) |
| Poem | 0,095 (0,093–0,096) | 0,236 (0,223–0,260) |
| Rocket | 0,150 (0,146–0,187) | 0,399 (0,384–0,703) |
| Loco.rs | 0,166 (0,162–0,169) | 0,414 (0,407–0,436) |
| **Seiva** | 0,157 (0,154–0,161) | 0,405 (0,373–0,440) |
| seiva-quiet | 0,145 (0,138–0,147) | 0,375 (0,328–0,401) |

### Memória

| Servidor | RSS em repouso depois de arrancar, MiB |
|---|---:|
| axum | 3,6 |
| actix-web | 5,3 |
| Poem | 5,7 |
| Rocket | 5,8 |
| Loco.rs | 11,7 |
| **Seiva** | 5,0 |

O pico depois de todas as passagens (130–260 MiB) é sobretudo as notas que
cada servidor guardou, e os servidores mais rápidos guardaram mais, por isso não
compara frameworks; os valores brutos estão no `results.md` da corrida.

### Compilação

Uma build limpa por framework a partir de um target vazio, `-j 4` nos CPUs do
servidor, dependências já descarregadas.

| Servidor | unidades compiladas | build release limpa | binário | sem símbolos |
|---|---:|---:|---:|---:|
| axum | 65 | 14,7 s | 1,9 MiB | 1,3 MiB |
| Poem | 116 | 26,0 s | 5,4 MiB | 3,8 MiB |
| **Seiva** | 155 | 35,8 s | 5,5 MiB | 3,9 MiB |
| Rocket | 208 | 47,8 s | 5,4 MiB | 3,8 MiB |
| actix-web | 202 | 63,7 s | 7,2 MiB | 5,1 MiB |
| Loco.rs | 274 | 68,5 s | 12,9 MiB | 9,4 MiB |

Uma corrida anterior na mesma máquina deu builds limpas 15–30% mais longas em
todos os frameworks, pela mesma ordem; lê a coluna como uma ordem, não como
segundos. Uma rebuild incremental de debug depois de tocar no ficheiro dos
handlers levou 0,4–0,6 s nos seis, o que não os separa.

## Como ler os números

- **Quanto custa o Seiva por pedido.** Com 4 CPUs de worker, 192 757 req/s
  são cerca de 21 µs de CPU por pedido no axum puro (a maior parte é o TCP de
  loopback do kernel, igual para todos) e 119 119 req/s são cerca de 34 µs no
  Seiva. A diferença de ~13 µs no `GET` (~19 µs no `POST`) é o preço do que o
  Seiva acrescenta ao axum: sete cabeçalhos de segurança e um request id em
  cada resposta, timeout por pedido e limite de tamanho do corpo, o middleware
  de métricas e, no `POST`, as camadas de facade, aplicação e domínio com erros
  `Problem`. (Sem autenticador configurado, como aqui, a camada de autenticação
  não é instalada.) Está tudo ligado por omissão e é a razão de ser do
  framework, mas o valor é grande o suficiente para valer um profiling; o
  arnês
  [`hot-path`](https://github.com/ngolacloud/seiva/tree/main/benchmarks/hot-path)
  mede-o camada a camada. A primeira mudança que motivou: as camadas sempre
  activas passaram a ser layers tower escritas à mão, montadas com uma só
  chamada a `Router::layer`, o que levou a pilha da framework de 61 para 16
  alocações por pedido acima do axum nu, e de 3,2–3,8 µs para 2,0 µs em processo
  (grupo `stack`). Os números por socket acima são anteriores a essa mudança e
  não foram repetidos.
- **A linha de log do scaffold custa 10% do débito do POST.** O `seiva-quiet`
  só difere do `seiva` no `RUST_LOG=warn`, que cala a linha
  `domain event emitted` registada por cada nota criada: 89 782 → 99 897 req/s.
  Essa linha é uma predefinição do scaffold, não do framework. O scaffold
  passou a registá-la em `debug` (e a montar o payload a partir de uma struct
  tipada), por isso um serviço gerado agora comporta-se como o `seiva-quiet`
  aqui.
- **Ao lado do Loco.** O Seiva serve mais 28% no `GET` e mais 6% no `POST`
  (17% com a linha de log calada), com o mesmo p99 à mesma carga, com menos de
  metade da memória em repouso, um binário com menos de metade do tamanho e
  cerca de metade do tempo de compilação.
- **Ao lado dos routers puros.** O actix-web, o Poem e o axum têm 1,5–2× o
  débito do Seiva e cerca de 0,17 ms a menos no p99 à mesma carga. Também não
  põem cabeçalhos de segurança, não geram contrato nem dão estrutura de
  módulos; é nisso que se vai a diferença quando os acrescentas tu.
- **O p99 do actix-web no GET** (5,7 ms com p50 de 0,08 ms) é o seu modelo de
  uma thread por núcleo em ciclo fechado: as ligações não são reequilibradas
  entre workers. A ritmo fixo tem a cauda mais baixa de todos.

## Ressalvas honestas

- **Loopback, uma máquina.** O gerador de carga partilha a máquina (em núcleos
  separados). Um cliente dedicado numa placa de rede real mudaria os valores
  absolutos.
- **Micro-benchmark.** Um handler quase vazio isola a sobrecarga do framework.
  Um serviço real passa o tempo na base de dados e em chamadas a jusante, onde
  13 µs por pedido são uma fatia pequena; as diferenças relativas encolhem na
  mesma medida.
- **Predefinições, não afinação.** Nenhum servidor afina o alocador, o LTO ou
  o kernel.
- **As versões mudam.** Cada app fixa as suas dependências no lockfile; os
  números pertencem a essas versões.

## Reproduz

```bash
cd benchmarks/rust-frameworks
cargo install oha --version 1.17.0 --locked
./run.sh all                     # build, check, load, compile
REPS=3 ONLY=seiva,axum ./run.sh load
```

Os resultados ficam em `benchmarks/rust-frameworks/results/<timestamp>/`: os
TSV brutos, cada JSON do `oha`, a verificação do contrato e o `results.md`. O
[README](https://github.com/ngolacloud/seiva/tree/main/benchmarks/rust-frameworks)
documenta cada controlo, cada alteração às apps geradas e como mudar a fixação
de CPUs noutra máquina.

Uma versão anterior desta página comparava o Seiva com o FastAPI e o Django.
Esse arnês foi retirado: para um framework em Rust, a comparação útil é com
outros frameworks em Rust. Continua no histórico do git.

---

*Parte da [documentação do Seiva](index.md). Vê também
[Desempenho](topics/performance.md) e a
[Paisagem competitiva](competitive-landscape.md).*
