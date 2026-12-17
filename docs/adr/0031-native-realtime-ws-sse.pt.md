# ADR 0031 — Real-time nativo: um hub WebSocket + SSE de 1ª classe como primitiva do framework, neutro ao protocolo e multi-pod

- Estado: Aceite (2026-12-15; construído em parte — ver «Estado da implementação»)
- Data: 2026-11-23
- Decisores: NgolaCloud
- Segue: ADR 0006 (identidade e autenticação), ADR 0012 (saúde e limites cloud-native), ADR 0019 (autorização fail-closed), ADR 0021 (barramento de eventos in-process e coreografia), ADR 0026 (controlo de carga por rota)

## Contexto

O transporte HTTP do Seiva é estritamente **pedido/resposta**. O ADR 0026 até
limita uma rota descartando conexões (`503`) — o oposto de manter uma aberta. Não
há WebSocket, nem SSE, nem streaming em parte alguma do framework, e o roadmap não
menciona nenhum.

Mas um framework que ambiciona ser a base de **plataformas cloud-native** não pode
não ter um canal de *push*. Colaboração ao vivo, presença, dashboards que se
actualizam no lugar, notificações, streams de logs/eventos e a sinalização de
qualquer coisa WebRTC precisam todos que o servidor empurre para o cliente. O
*driver* aqui, o delonix-meet, constrói isto à mão: um `signaling.rs` de 10 000
linhas sobre `axum::ws`, auth por um room-token de curta duração, estado de
conexões em memória num `DashMap`, e Redis pub/sub (`pubsub.rs`, `redis_state.rs`,
`presence.rs`) para difundir eventos entre pods. É um hub genérico com um protocolo
de domínio aparafusado por cima — exactamente a forma que devia ser uma primitiva
do framework, construída uma vez, correctamente.

As forças:

- **Neutro ao protocolo.** O framework tem de transportar *frames*, não
  *significados*. Não pode saber nada de «offer/answer/ice»; o esquema de mensagens
  é a política do produto.
- **Uma conexão persistente é um recurso diferente de um pedido** e precisa dos seus
  próprios limites: um tecto de conexões por processo, um timeout de
  heartbeat/inactividade, um **buffer de envio limitado** para que um consumidor
  lento não faça a memória crescer sem fim, e um tecto por tenant. O semáforo de
  pedido do ADR 0026 não cobre sockets de vida longa.
- **Multi-pod por construção.** Um cliente no pod A tem de receber o que o pod B
  publica no mesmo tópico. O hub precisa de uma ponte pub/sub, não apenas fan-out
  local em memória, ou a escala horizontal deixa cair mensagens em silêncio.
- **Fail-closed e seguro quanto à origem.** O upgrade tem de autenticar *antes* de
  concluir (deny-by-default, ADR 0019), vincular o socket a um `Principal`+`Scope`,
  e verificar o `Origin` para travar o cross-site WebSocket hijacking (CSWSH). Um
  **connection-token** de curta duração (emitido por uma chamada REST autenticada
  normal) é a credencial certa — não um cookie de sessão de vida longa a viajar no
  upgrade.
- **Zero-cost quando não usado e DORM-free.** Um serviço que nada empurra não liga
  nenhum runtime e nada paga, como o rate limiter (ADR 0015) e o controlo de carga.

## Decisão

Adicionar um novo membro do workspace **`seiva-realtime`** — sem camada de dados,
atrás de feature, neutro ao protocolo.

- **`Hub`** — o registo de conexões: `ConnectionId → Connection`, agrupadas por um
  **`Topic`** tipado (uma string internada opaca, ex.: o `room:{id}` do produto).
  Fragmentado (`DashMap`) para subscrição/desinscrição/fan-out sem contenção de
  locks. `publish(topic, frame)` entrega a cada subscritor local **e** passa o frame
  à ponte para os outros pods.
- **`Frame`** — um payload opaco (`Bytes` ou valor JSON). O tipo de mensagem do
  produto implementa um trait fino `RealtimeMessage` (encode/decode); o hub nunca o
  interpreta. Sinalização, chat e deltas de presença são todos política do produto.
- **Transportes, compostos na raiz**, ambos a autenticar *antes* do upgrade:
  - **WebSocket** (feature `ws` do `axum`) para fluxos bidireccionais (sinalização).
  - **SSE** para fluxos só servidor→cliente (dashboards, notificações) — mais barato,
    amigo dos proxies, com reconexão automática.
- **`RealtimeAuth`** — um trait que valida o connection-token e devolve um
  `Principal`+`Scope` (reusa `seiva-identity`); a rejeição nega o upgrade. Uma
  allowlist de `Origin` é imposta no mesmo passo.
- **Backpressure por conexão** — cada socket possui uma fila de envio `mpsc`
  **limitada**; quando um consumidor lento a enche, a conexão é **fechada**
  (descarte de consumidor lento), nunca bufferizada sem limite. Um heartbeat
  ping/pong com timeout de inactividade ceifa sockets mortos.
- **Limites** — um semáforo `max_connections` por processo (violação → upgrade
  recusado, o análogo de vida longa do ADR 0026), um tecto por tenant, e um tamanho
  máximo de frame.
- **Ponte multi-pod** — um trait `BroadcastBackend` com um adapter Redis pub/sub (e
  um adapter NATS reusando `seiva-messaging`), mais um `PresenceBackend` para
  presença agregada. Só-local é o default (sem ponte, sem custo).
- **Ponte do barramento de eventos** — um subscritor de `seiva-events` (ou um dreno
  de outbox) pode fazer fan-out de um evento de domínio para um `Topic`, para que
  «algo aconteceu no domínio» se torne «os clientes ligados são avisados» sem o
  produto recablar transportes. Esta é a costura evento-interno → push-ao-cliente,
  tornada de 1ª classe.

O `tokio` entra com `default-features = false` (`sync`, `time`, `macros`); nenhum
runtime é ligado à biblioteca. As pontes Redis/NATS são features opcionais.

## Alternativas consideradas

- **Pôr o WebSocket dentro do `seiva-http`.** Rejeitado: uma conexão de vida longa
  tem um modelo de recurso e de falha diferente de um pedido (backpressure de envio,
  ceifa por inactividade, tectos por conexão). Um crate separado mantém limpo o
  raciocínio do caminho de pedido (ADR 0026) e deixa o real-time evoluir os seus
  próprios limites.
- **Só SSE.** Rejeitado: a sinalização é bidireccional; o SSE é só servidor→cliente.
  Entregamos **ambos** — SSE para push unidireccional, WS para bidireccional — para
  o produto escolher o transporte mais barato que sirva.
- **Deixar cada produto construir sobre `axum::ws` directamente (o status quo).**
  Rejeitado: isso volta a derivar o hub, o pub/sub, a presença, o backpressure e —
  o mais perigoso — a *segurança* (token, origem, tectos) em cada produto, cada um
  ligeiramente diferente. Os modos de falha aqui são subtis; construí-los uma vez,
  revistos uma vez, é o propósito de um framework.
- **Carregar mensagens tipadas de domínio no framework.** Rejeitado: soldaria o hub
  a um protocolo. Frames opacos + um `RealtimeMessage` do produto mantêm a linha
  mecanismo-vs-política (o princípio todo do upstreaming).

## Consequências

- **Performance.** Registo fragmentado para fan-out sem contenção; uma fila de envio
  limitada tecta a memória por conexão; SSE oferecido como o caminho unidireccional
  mais barato. O crate não liga runtime e é zero-cost quando um serviço opta por não
  o usar.
- **Segurança.** Upgrade deny-by-default (autenticar antes de concluir), socket
  vinculado a `Principal`+`Scope`, allowlist de `Origin` contra CSWSH,
  connection-tokens de curta duração em vez de cookies de vida longa, tamanho de
  frame limitado. Fail-closed, consistente com o ADR 0019.
- **Resiliência.** Heartbeat + ceifa por inactividade largam sockets mortos; o
  descarte de consumidor lento protege a memória perante um cliente parado; a ponte
  multi-pod torna a escala horizontal correcta em vez de silenciosamente com perdas;
  os tectos por processo e por tenant limitam o uso de recursos sob carga.
- O Seiva deixa de ser «um framework de APIs» e passa a «um framework de
  plataformas»: esta é a capacidade cuja ausência bloqueou a reescrita do
  delonix-meet e de que toda a plataforma real-time precisa.
- O delonix-meet reusa o hub e monta o seu protocolo de sinalização como política
  por cima, apagando o seu boilerplate de pub/sub, presença e canalização de
  conexões; o plano de media WebRTC fica fora do framework (não é transporte, é
  media).
- **Não** substitui um edge dedicado para fan-out extremo (milhões de subscritores):
  este é o chão de real-time in-process, com uma ponte pub/sub para escala
  horizontal normal — não um barramento de mensagens global.

## Estado da implementação (medido a 2026-12-17, a substituir a entrada de 2026-12-15)

O `seiva-realtime` está publicado na 0.4.0 e tem 34 testes.

**Construído.** O `Hub` com difusão por `Topic` e limite `max_connections`
(`hub.rs`); o upgrade para WebSocket e o fluxo SSE sobre
`axum::response::sse` com `KeepAlive` (`ws.rs`); o `RealtimeAuth` a resolver um
`Principal` antes de o socket ser aceite, e a verificação de `Origin` (`auth.rs`,
`lib.rs`); o `Frame` como carga opaca que o hub nunca interpreta (`frame.rs`); a
costura `BroadcastBackend` (`lib.rs`) com o adaptador de difusão por Redis
(`redis_bridge.rs`).

**Presença, acrescentada a 2026-12-17.** O `PresenceBackend` da Decisão acima
passa a existir, com o `NoPresence` como omissão sem custo — a mesma forma que o
crate já usa para a difusão. O que a medição achou pelo caminho é a razão por que
não podia ter existido antes: o `Hub::register` *recebia* a identidade
`Authenticated` e **deitava fora o principal**, ficando só com um balde de
inquilino. O hub sabia contar sockets e não sabia nomear ninguém.

São três propriedades a sustentá-la, e uma sonda mata cada uma:

- **Um roster nomeia sujeitos, nunca principals.** O `PresenceEntry` leva um
  sujeito e uma contagem de ligações. Um roster é lido pelos *outros
  participantes*, por isso um principal a viajar com ele publicava o conjunto de
  permissões de cada membro a todos os outros — uma sala ficava a saber qual dos
  seus membros é administrador, por uma funcionalidade que ninguém desenhou como
  superfície de autorização. A sonda que acrescenta um campo `permissions` à
  entrada faz cair dois testes.
- **Uma linha por pessoa, não por socket.** Um sujeito no telemóvel e no portátil
  é uma entrada com `connections == 2`, pelo que fechar um separador não se lê
  como sair. Chavear pela ligação faz cair dez testes.
- **Um roster é por scope.** Num hub por inquilino, dois inquilinos com o mesmo
  rótulo de sala têm rosters separados, o mesmo sujeito nos dois inquilinos são
  duas pessoas distintas, e uma saída num não é uma saída no outro. O tópico
  reportado é a chave arquivada do inquilino, não o rótulo nu, para que as salas
  de dois inquilinos não sejam uma só sala no armazém de presença.

`join`/`leave`/`close` são as formas assíncronas que também reportam ao backend;
`subscribe`/`unsubscribe`/`deregister` ficam como o caminho síncrono só-local, que
é o que o descarte de consumidor lento usa — o descarte acontece dentro de uma
difusão síncrona e não pode esperar. Uma ligação descartada sai do roster com
ele, para que uma sala nunca mostre alguém que nunca mais vai falar. Um backend
de presença em baixo **não** custa a um cliente as suas tramas: a subscrição
mantém-se e o erro é devolvido para quem chamou registar. Um roster agregado que
não se consegue ler é um **erro**, e não a metade local: um roster parcial
apresentado como o todo diz a um cliente que as pessoas dos outros pods estão
ausentes, o que é uma mentira que ele vai desenhar no ecrã.

O `Hub::builder` chegou com ela. Com uma ponte, um backend de presença e o
interruptor do inquilino não há conjunto sensato de construtores nomeados, e uma
instalação que queira presença entre pods sem difusão entre pods — um painel de
quem está em linha, com as tramas a ficar locais — não é coisa estranha de se
querer.

**Por construir.** O `PresenceBackend` da Decisão acima: a presença fica para o
produto, e a documentação do próprio crate di-lo («Signalling, chat and presence
are the product's policy», em `lib.rs`). O adaptador NATS a reaproveitar o
`seiva-messaging` existe apenas como menção num comentário (`bridge.rs`); o Redis
é o único backend de difusão entregue.
