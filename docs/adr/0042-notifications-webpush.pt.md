# ADR 0042 — Notificações nativas: um hub multi-canal com in-app, Web Push e email, alimentado pelo barramento de eventos

- Estado: Aceite (2026-12-16; construído em parte — ver «Estado da implementação»)
- Data: 2026-11-23
- Decisores: NgolaCloud
- Segue: ADR 0021 (barramento de eventos in-process e coreografia), ADR 0031 (real-time nativo), ADR 0034 (fila de trabalhos durável + leases), ADR 0041 (mail nativo)

## Contexto

«Algo aconteceu — avisa o utilizador.» Essa frase repete-se em toda a plataforma:
chega um convite, uma reunião está prestes a começar, faz-se uma menção, um export
fica pronto. As peças para a entregar existem já no Seiva separadas — o barramento
de eventos (ADR 0021) diz *o que aconteceu*, o real-time (ADR 0031) pode empurrar
in-app, o mail (ADR 0041) pode enviar email — mas nada as amarra numa única
**notificação** com um store, preferências por utilizador, e entrega por vários
canais. O delonix-meet constrói isto à mão por funcionalidade, pelo que um «foste
convidado» é cablado de três maneiras diferentes. O hub que faz fan-out de um
evento de domínio para os canais certos, respeitando as escolhas do utilizador, é
horizontal e pertence ao framework.

As forças:

- **Uma notificação, muitos canais.** Uma notificação é um registo de 1ª classe
  (tipo, actor, assunto, payload, lida/não-lida), não um push efémero. É guardada
  para a inbox in-app **e** entregue out-of-band aos canais em que o utilizador fez
  opt-in: in-app (via ADR 0031), Web Push, email (via ADR 0041). O registo é a
  fonte da verdade; os canais são entregas dele.
- **Alimentada pelo barramento, não pelos call-sites.** Um módulo que coloca uma
  encomenda não devia saber como as notificações são entregues. Publica o seu
  evento de domínio (ADR 0021); um subscritor de notificações mapeia o evento para
  uma notificação e faz-lhe fan-out. Isto mantém o produtor ignorante da entrega —
  o princípio da coreografia.
- **As preferências do utilizador são política, a entrega é mecanismo.** *Se* um
  utilizador quer email para menções é escolha do utilizador; *como* um email é
  enviado é trabalho do framework. O hub guarda preferências por utilizador por
  tipo-de-notificação e honra-as; o produto define os tipos e os seus defaults.
- **O Web Push é um protocolo, não uma vibe.** Tem uma spec real: uma subscrição
  (`endpoint` + chaves `p256dh` + `auth`) obtida no browser, um payload **cifrado**
  para essas chaves (`aes128gcm`, RFC 8291), e um JWT **VAPID** (RFC 8292) assinado
  com a chave do servidor a identificar o servidor da aplicação. O framework tem de
  implementar isto correctamente, uma vez — uma cifra feita à mão é um bug de
  segurança à espera de acontecer.
- **O fan-out é fora do request.** Cifrar um payload por subscrição e fazer POST a
  cada push service é I/O que não pode bloquear o produtor do evento. Corre na fila
  de trabalhos (ADR 0034), em batch, com retry.

## Decisão

Adicionar um novo membro do workspace **`seiva-notifications`** — sem camada de
dados (um port `NotificationStore`), atrás de feature, a orquestrar as primitivas
existentes.

- **O modelo de notificação** — `Notification` (id, tenant, destinatário, tipo,
  actor, assunto, `data`, `created_at`, `read_at`) atrás de um port
  `NotificationStore` (double in-memory; adapter DORM/sqlx por ADR 0030). O store é
  a inbox in-app: listar, marcar-lida, contagem de não-lidas, tudo
  **tenant-scoped**.
- **O pipeline de fan-out** — um subscritor de `seiva-events` (ADR 0021) recebe um
  evento de domínio, um mapper registado pelo produto transforma-o numa
  `Notification`, o store persiste-a, e o hub enfileira um job de entrega **por
  cada canal com opt-in** no `seiva-jobs` (ADR 0034). Os produtores ficam
  ignorantes dos canais.
- **Canais, cada um um adapter:**
  - **In-app** — publica a notificação guardada no `Topic` de real-time do
    destinatário (ADR 0031), para que um cliente aberto a veja ao vivo; o store
    cobre os clientes offline.
  - **Web Push** — um `PushSubscriptionStore` guarda `{endpoint, p256dh, auth}` por
    utilizador/dispositivo, tenant-scoped. A entrega **cifra** o payload com
    `aes128gcm`/RFC 8291 para as chaves da subscrição e assina um JWT **VAPID**
    (RFC 8292). Um `410 Gone`/`404` do push service **purga** a subscrição morta.
  - **Email** — renderiza e enfileira via `seiva-mail` (ADR 0041).
- **Preferências** — um store `NotificationPreferences`, por utilizador por tipo
  por canal, com defaults definidos pelo produto; o fan-out consulta-o antes de
  enfileirar. Um canal sem subscrição simplesmente não é enfileirado.
- **Política que o produto mantém** — os *tipos* de notificação, os seus templates,
  as suas preferências default, e os mappers evento→notificação. O framework
  carrega o store, o pipeline, a cripto de Web Push, e os adapters de canal.

Todos os POSTs de Web Push de saída passam pelo egress/SSRF guard (ADR 0045). O
`tokio` entra com `default-features = false`; os canais Web Push e email são
features opcionais, para que um serviço só com inbox in-app não ligue nenhum.

## Alternativas consideradas

- **Empurrar directamente de cada call-site por real-time.** Rejeitado: acopla
  cada produtor à entrega, salta a inbox guardada (utilizadores offline perdem o
  evento), e re-implementa as preferências por toda a parte. O hub alimentado pelo
  barramento com um store é o propósito.
- **Um único canal «notify» (só in-app).** Rejeitado: os utilizadores esperam
  email e browser push para coisas que não estão a ver. Multi-canal com
  preferências por utilizador é a expectativa de base.
- **Fazer à mão a cifra de Web Push por produto.** Rejeitado em absoluto: o
  `aes128gcm` da RFC 8291 e o VAPID são fáceis de errar subtilmente, e uma cifra de
  payload errada é um defeito de segurança. Implementá-la uma vez, revista uma vez.
- **Tratar uma notificação como um evento fire-and-forget.** Rejeitado: uma
  notificação é um registo durável, lida/não-lida, ao qual o utilizador regressa;
  modelá-la como evento perde a inbox e o estado-de-leitura.

## Consequências

- **Performance.** O fan-out é **assíncrono** na fila de trabalhos, para que o
  produtor do evento nunca espere por I/O de push/email; as entregas são em batch;
  o canal in-app anda sobre o hub de real-time existente a custo marginal quase
  nulo; os canais Web Push e email são features opcionais.
- **Segurança.** Os payloads de Web Push são **cifrados** (`aes128gcm` da RFC 8291)
  e autenticados com **VAPID** (RFC 8292); subscrições e notificações são
  **tenant-scoped**; os canais são estritamente **opt-in** por utilizador; os POSTs
  de saída passam pelo egress/SSRF guard (ADR 0045); nenhum payload é registado.
- **Resiliência.** A entrega é um job durável (ADR 0034) com retry de backoff
  limitado; um `410 Gone` de um push service **purga** a subscrição expirada para
  que endpoints mortos se auto-curem; multi-canal significa que a indisponibilidade
  de um canal ainda alcança o utilizador por outro e sempre pela inbox guardada.
- O delonix-meet colapsa a sua ligação de notificações por-funcionalidade em
  mappers de evento + preferências, e ganha browser push de graça; toda a
  plataforma futura ganha um hub de notificações ao depender de um crate.

## Estado da implementação (medido a 2026-12-16)

**Construído em parte.** A caixa de entrada, as preferências, o fan-out e o
empurrão in-app ao vivo estão no workspace como `seiva-notifications`, com um
canal de email a sério. O Web Push não.

O que está construído:

- **`Notification` e `NotificationStore`** — a caixa de entrada com escopo de
  tenant: `list` (mais recente primeiro, página tectada), `unread_count`,
  `mark_read`. Todo o método recebe um `Scope` **e a dupla aplica-o**: o id de
  outro tenant, e o id de outro destinatário dentro do mesmo tenant, respondem
  exactamente o que um id inexistente responde, pelo que a recusa não é um
  oráculo sobre que ids existem. O `mark_read` é idempotente e **não** mexe no
  carimbo, senão uma auditoria de quando o utilizador viu o aviso relata o
  segundo separador do browser. O `Debug` da `Notification` imprime o envelope e
  nunca o `data`, que é a carga do produto — um token de convite, o total de uma
  factura.
- **`NotificationPreferences`, `ChannelDefaults` e `resolve_channels`** — por
  utilizador, por tipo, por canal. O override explícito do utilizador ganha nos
  **dois** sentidos; o default do tipo decide quando não há override; o
  `Channel::InApp` entra sempre. A resolução é **fail-closed**: uma leitura de
  preferências que falhe devolve o erro em vez de mandar correio a toda a gente.
  O default conservador é só in-app, para ninguém ser mailado por acidente.
- **`fan_out`** — guarda uma vez e enfileira um job de entrega por cada canal
  aceite, na fila do ADR 0034. O `Channel::InApp` nunca é enfileirado: guardá-lo
  é entregá-lo. Um canal sem adaptador é **recusado**, não saltado — ver
  `SupportedChannels`.
- **Segurança em replay** — o `NewNotification::dedupe_key` recebe o id do evento
  do produtor. O store passa a devolver a primeira notificação em vez de escrever
  uma segunda, pelo que o id é estável e a chave do job do fan-out também.
  Delimitada a `(tenant, destinatário, chave)`, nunca global.
- **O canal de email** (feature `email`) sobre o ADR 0041 — um `JobHandler` que
  lê a notificação **com o escopo do próprio job, não o do payload**, a renderiza
  pelo `MailRenderer` do produto, e *enfileira* a mensagem, para os retries de
  SMTP continuarem a ser assunto da fila de correio.
- **O empurrão in-app ao vivo** (feature `realtime`) sobre o ADR 0031 — o
  `fan_out_live` publica um `LiveNotice` em `notifications:{destinatário}` num
  hub do `seiva-realtime`, pelo que um leitor com a página aberta vê a
  notificação **chegar** em vez de a encontrar quando volta. Quatro decisões
  levam o peso:
    - **O aviso é o envelope e o id, nunca o `data`.** A caixa de entrada é o
      registo e é de lá que o cliente lê. O `data` é do produto: um token de
      convite, o total de uma factura, um código de uso único. O `Debug` do
      próprio `Notification` faz o mesmo corte, e o `LiveNotice` fá-lo no sistema
      de tipos em vez de num sítio de chamada que se pode esquecer.
    - **O tópico é por destinatário, e o tenant vem do hub.** O `inbox_topic` tem
      um único segmento variável, o último, pelo que um id de destinatário com
      dois pontos não pode ser lido como outro tópico — mas por si só isso não é
      isolamento. Por isso o `HubPublisher::new` **recebe um hub com escopo de
      tenant e recusa qualquer outro na construção**, e um produto sem tenants
      tem de o dizer por extenso com `single_tenant`, onde um aviso que afinal
      leva um tenant é recusado em vez de arquivado no tópico partilhado. Um
      teste conduz o hub **verdadeiro** com dois tenants cujos destinatários se
      chamam ambos `bob`, subscritos ao mesmo rótulo, e prova que só um ouve.
    - **O empurrão é o último passo**, depois do store e depois de todo o job de
      canal estar na fila. Essa ordem é toda a sua história de falha: um hub que
      recusa custa ao leitor a *chegada*, nunca a notificação nem o email. O erro
      é devolvido mesmo assim, em vez de engolido, pela razão por que o fan-out
      recusa um canal sem adaptador — um produto que ligou um hub e não alcança
      socket nenhum julgaria que as suas páginas estão vivas.
    - **Um replay empurra o mesmo id**, porque o store devolve a primeira
      notificação. Um cliente que faça upsert pelo id mostra portanto uma só
      entrada para um evento que um bus de «pelo menos uma vez» entregou duas,
      que é o que torna seguro enviar um empurrão de melhor esforço mais de uma
      vez.
- 39 testes e um doc test, incluindo o `seiva_worker::run_worker` verdadeiro a
  levar três eventos até três mensagens entregues — os jobs de notificação e os
  jobs de correio que eles enfileiram, drenados por uma só passagem.

O que **não** está construído, e o que isso significa para uma composição tal
como está:

- **Não há adaptador de Web Push.** Nem `PushSubscriptionStore`, nem cifragem de
  carga `aes128gcm` do RFC 8291, nem assinatura VAPID do RFC 8292, nem purga em
  `410 Gone`. É deliberado: um `Channel::WebPush` que enfileirasse uma carga por
  cifrar seria pior do que não haver Web Push nenhum. Até a fatia chegar, o
  `fan_out` **recusa** uma entrega de Web Push, para um produto não poder julgar
  que alcança browsers quando não alcança.
- **Nada subscreve uma ligação ao tópico da sua própria caixa.** O empurrão
  existe; ligar um socket a `notifications:{destinatário}` na ligação — e recusar
  a subscrição ao tópico alheio — é hoje trabalho do produto, e um produto que se
  esqueça da recusa entrega a um utilizador os avisos de outro. Se isso pertence
  à autorização do `seiva-realtime` ou a um auxiliar aqui é **decisão do dono**.
- **Um aviso para quem não está ligado perde-se.** Não há repetição na ligação,
  pelo que uma página que reconecta depois de uma falha tem de reler a caixa de
  entrada para se pôr em dia, e nada lho diz.
- **O empurrão ao vivo não é um `Channel`.** Vai em cima de toda a notificação em
  vez de depender de uma preferência, porque o `Channel::InApp` está sempre
  incluído e guardá-lo é entregá-lo. Um utilizador que queira a caixa de entrada
  mas não o aviso ao vivo não tem como o dizer.
- **Resolvido a 2026-12-23: a caixa de entrada é durável.** O `SqlxNotificationStore` e o
  `SqlxNotificationPreferences` (`seiva-data-sqlx`, feature `notifications`) guardam-na em
  Postgres. O porto ganhou `get`, `mark_all_read` e páginas com `InboxQuery::before`.
- **Não há superfície HTTP**: nem `/notifications`, nem endpoint de marcar como
  lida, nem endpoints de preferências. Os portos existem; nada os serve.
- Os **mapeadores de evento→notificação** e os templates são política do produto
  por desenho, mas ainda não há subscritor de `seiva-events` a ligar um mapeador
  ao `fan_out`, pelo que um produtor não chega a este hub sem o produto escrever
  esse subscritor.

O estado passa, portanto, a **Aceite, construído em parte**: a caixa de entrada,
o encaminhamento e o canal de email são reais e estão provados e, desde 2026-12-23,
também a durabilidade; o Web Push e os endpoints não.
