# ADR 0034 — `seiva-jobs`: uma fila de jobs durável com leases por cima do loop do `seiva-worker`

- Estado: Aceite (2026-12-19; construído em parte — ver «Estado da implementação»)
- Data: 2026-11-23
- Decisores: NgolaCloud
- Segue: ADR 0011 (idempotência durável), ADR 0012 (saúde e limites cloud-native), ADR 0021 (barramento de eventos in-process e coreografia), ADR 0028 (segurança de concorrência do worker)

## Contexto

O Seiva tem um **loop** de worker mas não uma **fila** de worker. O
`seiva-worker::run_worker` é exactamente a metade que a arquitectura atribui ao
framework: um loop genérico que repete uma função de uma passagem com um intervalo,
drain rápido, shutdown gracioso e métricas — «as funções de uma passagem pertencem à
camada de dados … o loop é do framework». Mas as *passagens* que existem são todas
feitas à medida: o `forward` do relay de outbox, o `run_once` do RAG. **Não há fila
durável de uso geral** onde um produto possa enfileirar trabalho arbitrário e confiar
que ele corre o-suficiente-uma-vez, sobrevive a um crash, faz retry, e dead-letter.

Toda a plataforma precisa disso. O delonix-meet enfileira transcrição, transcodificação
ffmpeg, geração de exports e correio de saída — trabalho longo, falível, digno de retry,
que não deve correr no caminho de pedido e tem de sobreviver a um reinício. Hoje cada um
é um loop de poll de tabela feito à mão. O ADR 0028 já decidiu o modelo de **segurança**
dos workers competitivos (`FOR UPDATE SKIP LOCKED`, uma lease, claim-effect-mark
atómico); o que falta é a **fila** genérica que empacota esse modelo como uma primitiva
reusável: `enqueue`, `claim`, `ack`/`retry`/`fail`, dead-letter, agendamento. Este é o
mecanismo horizontal; os próprios jobs são a política do produto.

As forças:

- **O loop existe; a fila é nova.** O `run_worker` já carrega temporização, drain e
  shutdown. O `seiva-jobs` fornece a *passagem* que ele conduz: reclamar um lote de jobs
  devidos sob lease, entregar cada um a um handler, registar o resultado. Não pode
  rederivar o loop.
- **Uma lease, não uma marca.** Um job reclamado mantém um **visibility timeout**: se o
  worker morre a meio do tratamento, a lease expira e o job volta à fila e é
  re-reclamado — at-least-once, nunca preso (a propriedade de recuperação que o ADR 0028
  provou).
- **Seguro a N réplicas por construção.** Consumidores competitivos têm de partilhar a
  fila via `SKIP LOCKED` sem líder e sem estrangulamento de leitor único (ADR 0028), e
  cada efeito tem de ser idempotente pela inbox (ADR 0011), para que escalar o worker seja
  o default seguro, não uma armadilha.
- **Um port, não uma tabela.** A fila é definida como um port `JobQueue` com um backend
  DORM/`sqlx` como default e um backend Redis como opção — a camada de dados fica plugável
  (a mesma linha do ADR 0030). O núcleo fica DORM-free.
- **O agendamento faz parte do mecanismo.** Jobs atrasados (`run_at`) e jobs recorrentes
  (uma expressão cron) são genéricos; o produto não deve reimplementar um agendador para
  enviar um lembrete dentro de uma hora ou correr um export nocturno.
- **Drain gracioso.** No shutdown (ADR 0012) um worker tem de parar de reclamar, terminar
  ou libertar as suas leases em voo, e sair — nenhum job é perdido e nenhum fica trancado
  para além do drain.

## Decisão

Adicionar um novo membro do workspace **`seiva-jobs`** — a fila durável; o loop fica no
`seiva-worker`, o modelo de segurança fica o do ADR 0028.

- **`JobQueue`** — o port:
  - `enqueue(job: NewJob) -> JobId` — persistir um job com um `kind`, um payload opaco,
    um `Scope` (tenant carimbado na linha), um `run_at` opcional, um `max_attempts`, e uma
    idempotency key opcional (um enqueue duplicado sob a mesma key é um no-op, ADR 0011).
  - `claim(kinds, limit, lease) -> Vec<LeasedJob>` — seleccionar atomicamente até `limit`
    jobs **devidos** (`status = 'pending' AND run_at <= now`) com `FOR UPDATE SKIP
    LOCKED`, carimbar `owner` + `lease_expires_at`, marcar `in_flight`, commit (ADR 0028).
    Um job cuja lease expira volta a `pending`.
  - `ack(job)` — marcar `done`; `retry(job, backoff)` — reagendar com `next_attempt_at`
    e um `attempt` incrementado; `fail(job)` / dead-letter — ao esgotar `max_attempts`
    mover para `dead` para inspecção/replay.
- **A passagem de claim conduz o `run_worker`.** Um `job_pass(queue, handlers)` é uma
  função de uma passagem (claim → despachar cada um ao handler do seu `kind` dentro de uma
  `UnitOfWork::transaction`, o claim-effect-mark atómico do ADR 0028 → ack/retry) que
  devolve quantos tratou; o `seiva-worker` fá-lo em loop com drain rápido e shutdown
  gracioso. Nenhum loop novo é escrito.
- **Backends atrás do port:**
  - **`DormJobQueue`** (default, atrás de feature) — uma tabela `jobs`, claim por `SKIP
    LOCKED`, indexada em `(status, run_at)`; o store durável autoritativo.
  - **`RedisJobQueue`** (opcional) — para trabalho de menor latência e menor
    durabilidade.
  - O poll usa o drain rápido + intervalo do worker; um despertar `LISTEN/NOTIFY` é uma
    optimização sobre o busy-poll onde o backend o suporta.
- **Agendamento.** O `run_at` dá jobs atrasados; um `schedule(cron, kind, payload)`
  regista um job recorrente que uma passagem de agendador materializa em jobs devidos —
  genérico, para que o produto nunca escreva um loop de cron.
- **Handlers idempotentes.** Um handler de job reclama a sua inbox key (ADR 0011) dentro
  da mesma transacção, para que uma reentrega at-least-once corra o efeito uma vez.

O `tokio` entra `default-features = false` (`sync`, `time`); os backends DORM/Redis são
features opcionais, pelo que o build default não liga nenhum backend de fila.

## Alternativas consideradas

- **Recorrer a um broker externo (RabbitMQ/Kafka/SQS) como a primitiva.** Rejeitado como
  default: acrescenta uma dependência operacional para trabalho que a base de dados que o
  produto já corre consegue carregar correctamente via `SKIP LOCKED` + leases (ADR 0028).
  Um broker pode na mesma ser um backend `JobQueue` para um deployment que o queira — o
  port torna-o uma escolha, não um requisito.
- **Um segundo loop de worker dentro do `seiva-jobs`.** Rejeitado: o `run_worker` já
  carrega intervalo, drain rápido, shutdown e métricas. Duplicá-lo bifurcaria a semântica
  do loop; a fila fornece uma *passagem*, o worker fornece o *loop*.
- **Eleição de líder / fixar o worker a uma réplica.** Rejeitado pela mesma razão do ADR
  0028: tecta o throughput num worker e precisa de um coordenador que o framework não
  entrega. Consumidores competitivos por `SKIP LOCKED` escalam sem líder.
- **Um `tokio::spawn` fire-and-forget para trabalho de fundo.** Rejeitado: uma tarefa
  spawned morre com o processo, perde o job num crash, e não pode fazer retry nem
  dead-letter. O propósito todo é a durabilidade através de reinícios.

## Consequências

- **Performance.** O `claim` em lote com `SKIP LOCKED` e um índice em `(status, run_at)`
  particiona o trabalho pelas réplicas sem contenção; o caminho de drain rápido do worker
  esvazia um backlog sem esperas ociosas; o `LISTEN/NOTIFY` substitui o busy-poll onde
  disponível. O crate não liga backend a não ser que uma feature esteja ligada — zero-cost
  quando não usado.
- **Segurança.** Cada job leva o seu `Scope` (tenant carimbado na linha) para que um
  handler corra sob o tenant certo e não possa ler entre tenants; os payloads são do
  produto e devem ser não-sensíveis ou cifrados em repouso; a fila nunca regista o
  conteúdo dos payloads.
- **Resiliência.** Uma **lease com visibility timeout** recupera um job cujo worker morreu
  a meio do tratamento (at-least-once, nunca preso, ADR 0028); retry com backoff limitado e
  um **dead-letter** após `max_attempts` limitam o raio de explosão de um job veneno;
  handlers idempotentes pela inbox (ADR 0011) tornam a garantia at-least-once segura; o
  drain gracioso no shutdown (ADR 0012) termina ou liberta as leases em voo para que nada se
  perca ou fique trancado.
- O delonix-meet enfileira transcrição, ffmpeg, export e correio como **jobs** (a sua
  política — os handlers de `kind`) e apaga os seus loops de poll feitos à mão; a fila
  genérica, o leasing, o retry e o agendamento tornam-se do framework.
- **Não** substitui uma plataforma de processamento de streams para pipelines de eventos de
  alto throughput: esta é uma fila de tarefas durável para o trabalho assíncrono do próprio
  produto, sobre a base de dados que ele já corre — não um Kafka.

## Estado da implementação (medido a 2026-12-18, a substituir a entrada de 2026-12-16)

**O porto, o lease com o seu token de vedação, a função de uma passagem e um
backend de Postgres estão construídos.** O crate `crates/seiva-jobs` é membro do
workspace a depender do `seiva-ports`, do `async-trait` e do `tracing` (e, desde
2026-12-22, do relógio do tokio) e de mais nada, com quarenta e seis testes; o `crates/seiva-jobs-sqlx` implementa os dois
portos dele sobre uma tabela de Postgres, com vinte e cinco testes que só correm
contra um servidor a sério. A entrada de 2026-12-16 dizia que nenhum backend
estava construído, e estava certa na altura.

Medido outra vez antes de escrever, pelos dois lados: `JobQueue`, `JobStore`,
`JobHandler`, `JobRecord`, `dequeue` e `visibility_timeout` deram **zero**. As
ocorrências de `lease`, `enqueue` e `max_attempts` são todas do livro de entregas
do ADR 0033, do relé do outbox e do `seiva-resilience` — nenhuma delas uma fila
de uso geral. A leitura do `apps/seiva-jobs` feita na entrada de 2026-12-15
mantém-se. Essa app passou entretanto a chamar-se `apps/webhook-delivery-service`,
que é o que o seu conteúdo sempre descreveu — o nome de pacote duplicado tinha
partido o `cargo-semver-checks` em todos os pull requests, por ele varrer a raiz
inteira e ignorar o `exclude` do workspace.

### Construído

- **Acrescentado a 2026-12-22: a lease é renovada enquanto o handler corre.** Até aqui um
  só número respondia a duas perguntas: quanto pode demorar um job, e durante quanto
  tempo o segura um worker *morto*. Um vídeo que demora uma hora a transcodificar
  precisava de uma lease de mais de uma hora, e um worker reiniciado a meio deixava-o
  parado todo esse tempo. O `JobQueue::renew` prolonga um claim vivo, e o `job_pass`
  chama-o a cada terço da lease, para o job em curso e para os do lote que esperam atrás
  dele.
  - **Uma renovação recusada pára o handler.** O job é de outro worker, por isso acabá-lo
    só faria o trabalho duas vezes. O handler é largado no ponto em que espera e o job
    conta em `lost`. Uma renovação que *falha* fica no registo e o trabalho continua, já
    que cabem mais duas na lease.
  - **O `renew` não tem implementação por omissão**, logo um backend que não o escreveu
    não compila. Uma que respondesse «renovada» deixá-lo-ia com o defeito antigo e sem
    qualquer sinal disso.
  - Um handler que bloqueia a sua thread bloqueia também a renovação.
- **Corrigido a 2026-12-21: gastar a tentativa no claim não acaba sozinho com um
  ciclo de crashes, e o ciclo não acabava.** A entrada de 2026-12-19 abaixo diz
  que a colocação no claim «é a única colocação que acaba com um ciclo de
  crashes». A primeira metade está certa — um trabalhador que morre nunca chama o
  `retry`, logo nenhuma outra colocação pode funcionar. A segunda não se segue, e
  **medi-la mostrou-a falsa**: o contador subia a cada recuperação e *ninguém o
  lia*. Contra um Postgres a sério, um trabalho posto na fila com
  `max_attempts = 3` cujo trabalhador nunca dá notícia foi reclamado outra vez na
  tentativa **4, 5 e 6** — `in_flight` todo o tempo, `dead` nunca. O
  `max_attempts` só era aplicado no `job_pass`, no caminho em que o trabalhador
  sobrevive para relatar, que é o único caminho que não precisa de protecção. Pior
  do que perder o trabalho: o ramo dos órfãos ordena do mais velho para o mais
  novo, por isso o trabalho envenenado ocupava um lugar de **todos** os lotes, para
  sempre.
  - **Dois testes diziam-no e nenhum foi ver.** O
    `the_attempt_is_spent_at_claim_time_so_a_crash_loop_ends`, em memória, tem o
    nome da invariante, fazia um quarto claim para lá do orçamento e afirmava
    apenas o `is_final_attempt()` — que já era verdade na tentativa 3. O gémeo em
    Postgres, `the_attempt_is_spent_at_claim_time_and_a_crash_does_not_refund_it`,
    leva o comentário «otherwise a job that reliably kills its worker retries
    forever and never dead-letters» e pára na tentativa 2 de 3. Os dois diziam a
    conclusão em prosa e paravam uma asserção antes de lá chegar.
  - **A correcção é uma varredura dentro do `claim`, nos dois backends.** Uma linha
    cuja locação expirou *e* cujo `attempt >= max_attempts` passa a `dead` antes
    de o claim correr, com o `LEASE_LAPSED_WITH_NO_ATTEMPTS_LEFT` como erro
    registado. A fronteira é a mesma que o `LeasedJob::is_final_attempt` dá ao
    trabalhador vivo, por isso o que morre e o que relata uma falha permanente
    acabam o trabalho no mesmo sítio. Vive dentro do `claim` e não numa varredura
    de fundo para que um produto que nunca corra uma continue a não poder acumular
    um trabalho que tenta para sempre, e o texto do erro é uma **constante
    partilhada** porque quem lê dois backends não pode ver um incidente escrito de
    duas maneiras.
  - **O outro lado da varredura é o que mais importa.** Uma varredura que se
    esquecesse da locação matava o trabalho que um trabalhador tem na mão *neste
    momento* — o handler acaba, faz ack, e o ack é recusado porque alguém declarou
    o trabalho morto por baixo dele, que é pior do que o defeito que corrige,
    porque o trabalho foi mesmo feito. Os dois backends têm um teste que segura
    uma locação viva com o orçamento já gasto, deixa o claim de outro trabalhador
    correr a varredura, e exige que o ack passe. Oito sondas matam oito asserções,
    entre elas: tirar a verificação da locação, mudar a fronteira para `>`, e
    deixar cada backend escrever o erro à sua maneira.
- **Corrigido a 2026-12-19: o `retry` do porto passa a documentar o que faz.** A
  frase prometia que o trabalho volta «com a tentativa incrementada». Nada faz
  isso — nem o duplo em memória, nem o Postgres, cuja implementação já trazia o
  comentário a explicar porquê — e nada o deve fazer: a tentativa é gasta no
  momento do *claim*, que é a única colocação que *pode* acabar com um ciclo de
  crashes, porque um trabalhador que morre a meio nem chega a chamar o `retry`.
  (Não o acaba sozinha — ver a correcção de 2026-12-21 acima.) O que
  estava errado era a frase, e era do género perigoso: um produto que escrevesse
  o backend dele à letra dela cobrava cada falha duas vezes e mandava um trabalho
  para a caixa de mortos a meio do orçamento que quem chamou pediu. O comentário
  passa a dizê-lo, e a dizer porquê.
  - **Com teste próprio.** O `the_attempt_is_spent_at_claim_time_so_a_crash_loop_ends`
    só segurava a metade do claim, pelo que a metade do retry ficava presa por
    aritmética e não por uma asserção que alguém leia. O
    `a_retry_reschedules_and_does_not_spend_a_second_attempt` faz claim, retry e
    claim outra vez, e mede a tentativa **2** — não a 3.
- **Um backend de Postgres, e por isso «durável» passou a ser verdade**
  (2026-12-18). O `crates/seiva-jobs-sqlx` implementa o `JobQueue` **e** o
  `DeadLetterQueue` sobre uma tabela: o `claim` é um único `UPDATE … WHERE id IN
  (SELECT … FOR UPDATE SKIP LOCKED)` que carimba o lease e gasta a tentativa na
  mesma instrução; o `ack`, o `retry` e o `fail` levam cada um `AND claim_token =
  $token` e devolvem a contagem de linhas afectadas, que é a tal «uma instrução
  condicional» que a documentação do porto exige; o `retry` solta a reclamação
  para `ClaimToken::UNCLAIMED`, para que o trabalhador que devolveu o trabalho não
  possa também confirmá-lo; a chave de idempotência é um **índice único parcial**
  em `(scope, idempotency_key)` resolvido por `INSERT … ON CONFLICT DO NOTHING
  RETURNING id`, e não um ler-depois-escrever que dois chamadores ganham ambos. O
  `scope` dos portos está no `WHERE` de toda a leitura da fila de mortos, e não
  comparado depois de a linha já estar dentro do processo. O teste que mais pesa
  larga a pool que escreveu um trabalho, liga-se outra vez e reclama-o — a única
  asserção que o duplo em memória não pode satisfazer.
- **O desvio em relação à Decisão, dito e não enfiado.** A Decisão acima nomeia
  **`DormJobQueue`**. Este backend é sqlx, por três razões: a árvore do DORM
  carrega a dívida de avisos registada no `deny.excluded.toml`; o ADR 0030 tornou
  a camada de dados substituível precisamente para que um porto da framework não
  fique preso a um ORM; e o `seiva-rag-pgvector` é o precedente mais recente de
  adaptador vivo no repositório — sqlx, sem DORM, excluído do workspace, com o seu
  próprio trabalho de CI. A substância da Decisão mantém-se por inteiro: uma
  tabela de trabalhos, um claim com `SKIP LOCKED`, indexado em `(status, run_at)`.
  Um `DormJobQueue` sobre a mesma tabela continua possível e nada aqui o fecha.
- **`JobQueue`** — `enqueue`, `claim`, `ack`, `retry`, `fail`, com segurança de
  objecto, e os estados `pending` / `in_flight` / `done` / `dead`.
- **Um lease vedado, e não só temporizado.** Cada `claim` carimba um `ClaimToken`
  novo e toda a escrita é condicional nele. Um *lease lapsado por si só* **não**
  recusa uma escrita: entre «o meu lease expirou» e «outro já o reclamou» o
  trabalho ainda é do seu dono, e recusar aí deitaria fora um efeito já concluído
  para o correr outra vez. Quatro testes seguram essa linha, e tirar a comparação
  do token faz falhar três deles.
- **A tentativa é gasta no momento do claim.** De outro modo um trabalho que mata
  o seu trabalhador de forma fiável seria repetido para sempre e nunca iria para
  a fila de mortos; o teste que o prova estoira um trabalhador três vezes sem
  `ack` e sem `retry`.
- **Falha repetível contra falha permanente.** Um payload que nunca vai ser lido
  vai para a fila de mortos de imediato, em vez de gastar cinco tentativas e
  cinco esperas antes de um operador o ver.
- **Recuo exponencial com tecto**, para uma tentativa tardia não ser uma espera
  maior do que a vida do deployment.
- **Enfileiramento idempotente, com âmbito por tenant** — a mesma chave em dois
  tenants são dois trabalhos, para dois clientes a numerar as suas encomendas não
  se anularem o trabalho um ao outro.
- **Trabalhos adiados** com `run_at`: `pending` e *não devido* é um estado
  distinto, e um claim só devolve trabalho devido.
- **Um `kind` por registar fica na fila**, em vez de ser reclamado e morto: numa
  frota em que um deployment corre `transcode` e outro corre `mail`, «não tenho
  handler» é um facto sobre aquele trabalhador, não sobre o trabalho.
- **O payload nunca chega a um registo.** O `NewJob` e o `LeasedJob` mostram o
  payload como `<N bytes>` e dizem que há chave de idempotência sem a citar; dois
  testes verificam a renderização.
- **O `job_pass` conduz o loop a sério.** O `tests/drives_the_shared_loop.rs`
  entrega-o ao `seiva_worker::run_worker` e esvazia uma fila de cinco trabalhos
  dois a dois, que é o «não pode re-derivar o loop» do ADR demonstrado em vez de
  afirmado.
- **Uma fila de mortos que uma pessoa lê, e repõe.** O `DeadLetterQueue` —
  `list_dead`, `dead_payload`, `replay`, `purge` — é um porto **separado** do
  `JobQueue` de propósito: um trabalhador precisa de `claim`/`ack`/`retry`/`fail`
  e de nenhum destes, uma superfície de administração precisa destes e de nenhum
  daqueles, e acrescentar quatro métodos ao `JobQueue` partia toda a
  implementação que já existe. São três propriedades a sustentá-lo, e uma sonda
  mata cada uma:
  - **A listagem leva o tamanho do payload, nunca os seus bytes.** O payload de
    um trabalho de correio é um código de uso único. O `DeadJob` reporta
    `payload_len`; ler os bytes é uma segunda chamada, `dead_payload`, que um
    produto autoriza e audita nos seus próprios termos. O teste que o prova
    **não** procura o segredo na renderização — um `Vec<u8>` rende em `Debug`
    como números decimais, pelo que essa asserção passaria com todos os bytes
    lá dentro. Compara o comprimento renderizado de duas listagens cujos
    payloads diferem em tamanho, coisa que nenhum payload transportado
    sobrevive.
  - **Cada operação é por scope, e o `Scope::Global` não é uma chave-mestra.** Um
    id de outro inquilino responde exactamente o que responde um id de ninguém,
    nos quatro métodos, pelo que o porto não é oráculo de que ids existem.
  - **Repor devolve o mesmo trabalho, não um segundo.** Repõe o orçamento de
    tentativas e a reclamação, leva um `job_pass` verdadeiro até ao fim sob o id
    original, e devolve `false` à segunda vez, para que dois cliques não sejam
    duas execuções. Mantém o `last_error`: apagar a razão por que um trabalho
    morreu, no momento em que um operador carrega no botão, apaga o único
    registo daquilo que ele estava a ver.
  O `last_error` fica **textual** em vez de redigido. É a prova, e um handler que
  formata o seu próprio payload para dentro da mensagem de erro é um defeito
  desse handler, não uma razão para cegar o operador.
- **Um contador `lost`** para uma escrita recusada por estar velha — o sinal de
  que um lease é mais curto do que o seu handler, e que um handler idempotente
  esconde de todos os outros sinais.

**Acrescentado a 2026-12-29, depois de duas issues de um produto que está a passar para o Seiva:**

- **O `enqueue` junta-se à unidade de trabalho** do pool da própria fila (#316). Um job era gravado
  à parte da alteração que precisa dele, por isso uma falha entre as duas perdia-o. Não há um segundo
  método que receba uma ligação: a `application` põe na fila pela porta e não nomeia base de dados.
- **O `PgJobsConfig::fair_by_scope`** reparte cada pedido entre âmbitos (#317). Vem desligado,
  porque o custo de um pedido passa a crescer com o número de âmbitos que têm trabalho. É uma só
  instrução: o `FOR UPDATE` não aceita uma window function, mas pode trancar linhas que uma
  subconsulta com uma escolheu.

### Por construir

- **Nenhum backend de Redis, nem de DORM.** O `RedisJobQueue` não existe: a
  Decisão oferece-o para «trabalho de menor latência e menor durabilidade», e nada
  pediu ainda uma fila que possa perder trabalhos. O `DormJobQueue` também não
  existe — ver o desvio acima. O que um produto tem hoje é Postgres ou o duplo em
  memória.
- **Um índice do `seiva-jobs-sqlx` que nenhum teste segura.** O `migrate` cria o
  `(status, lease_expires_at)` para a varredura que recupera órfãos. Medido:
  apagar essa instrução deixa os vinte e cinco testes verdes, porque um índice é
  um plano de consulta e não uma resposta. Fica pela prova que qualquer índice tem
  — uma tabela que guarda as linhas `done` faz da recuperação de órfãos uma
  varredura inteira — e fica aqui escrito para que ninguém leia depois a sua
  presença como coisa que a suite prova.
- **Sem limpeza do trabalho terminado.** Nada apaga uma linha `done`, logo a
  tabela cresce sem limite e o operador que acrescentou uma fila de trabalhos
  ganhou em silêncio uma política de retenção por escrever. O
  `DeadLetterQueue::purge` leva um trabalho morto de cada vez, por id, e não é
  isso. A forma da resposta — um `prune(before, status)` no porto, ou um `DELETE`
  documentado que a instalação agenda — é decisão do dono, e de qualquer modo é
  fatia por si.
- **Sem trabalhos recorrentes.** O `schedule(cron, kind, payload)` e a passagem
  do escalonador que dele materializa trabalhos devidos não existem; o `run_at`
  dá um adiamento único e mais nada.
- **Sem acordar por `LISTEN/NOTIFY`.** A passagem é conduzida pelo intervalo e
  pelo esvaziamento rápido do worker; essa optimização precisa primeiro de um
  backend.
- **Sem claim-efeito-marca transaccional.** O ADR 0034 põe o handler dentro de um
  `UnitOfWork::transaction`; o `job_pass` chama o handler e depois a fila em dois
  passos, o que é pelo-menos-uma-vez e só é correcto para um handler idempotente
  — como a documentação do trait diz por palavras. Fechar isto precisa do backend
  e de um `UnitOfWork`, que o ADR 0002 regista como ainda ausente.
- **Nada autoriza a superfície de administração, e este crate não o pode fazer.**
  O `seiva-jobs` não tem noção de utilizador; o `dead_payload` entrega os bytes a
  quem chamar. O scope mantém um inquilino fora da fila do outro, o que é
  pergunta diferente de «pode *este operador* ler os payloads deste inquilino».
  Um produto que ligue uma rota HTTP ao `dead_payload` sem verificação de
  autorização publica os seus próprios códigos de uso único, e nenhum teste daqui
  lho pode dizer.
- **Um backend pode implementar o `JobQueue` e não este.** Nada obriga os dois
  juntos: o `DeadLetterQueue` não é supertrait do `JobQueue`, deliberadamente,
  para que um backend seja uma fila completa sem ele. Se um backend *abençoado
  pelo Seiva* pode sair sem fila de mortos legível é decisão do dono: torná-lo
  supertrait fecha o buraco e parte todo o backend futuro que quisesse entregar
  primeiro a fila.
- **Sem métricas além do relatório da passagem.** O `PassReport` conta; nada
  exporta. Desde 2026-12-23 o `job_pass` regista cada falha: um aviso por nova tentativa e
  um erro quando desiste, com o tipo, a tentativa e o motivo, nunca o conteúdo.

O estado é **Aceite (2026-12-18; construído em parte — ver «Estado da
implementação»)**.
