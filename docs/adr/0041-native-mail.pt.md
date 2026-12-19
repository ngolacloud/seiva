# ADR 0041 — Mail nativo: um port `Mailer` com um adapter SMTP e envio assíncrono

- Estado: Aceite (2026-12-19; construído em parte — a pré-verificação DNS/MX já tem o resolver dela; ver «Estado da implementação»)
- Data: 2026-11-23
- Decisores: NgolaCloud
- Segue: ADR 0002 (core ports e doubles in-memory), ADR 0034 (fila de trabalhos durável + leases)

## Contexto

Quase toda a plataforma tem de enviar email transaccional: verificar um endereço,
repor uma palavra-passe, aceitar um convite, notificar um actor. O Seiva hoje não
tem capacidade de mail nenhuma — por isso o único consumidor que dela precisa, o
delonix-meet, liga o `lettre` à mão, constrói os seus próprios templates, e envia
**inline dentro do request**, o que acopla uma latência voltada ao utilizador a um
relay SMTP de terceiros que pode estar lento ou em baixo. É exactamente a forma que
devia ser uma primitiva do framework: um port contra o qual a aplicação programa,
um adapter SMTP atrás de feature, e um envio que nunca bloqueia o request.

As forças:

- **Em forma de port, com o core sem adapter.** A aplicação tem de depender de um
  trait `Mailer` (como todo o outro port, ADR 0002), nunca do `lettre`
  directamente. O fio SMTP, o provider, as credenciais são questão do adapter,
  composto na raiz. Um serviço que não envia mail não liga stack SMTP nenhuma e
  nada paga.
- **Enviar não é trabalho de request.** Um handshake SMTP pela rede pode levar
  segundos e pode falhar transitoriamente. Fazê-lo dentro do request amarra um
  login ou um registo à saúde de um relay. O envio tem de ser **enfileirado** e
  correr fora do request, na fila de trabalhos durável (ADR 0034), para que o
  request regresse de imediato e a entrega volte a tentar no seu próprio calendário.
- **O conteúdo é política, o mecanismo é horizontal.** A *forma* de enviar —
  endereçamento, cabeçalhos, MIME, TLS, templating, retry — é verdade para
  qualquer plataforma. O *texto* do email «verifique o seu endereço», as
  identidades de remetente, a marca são política do produto. O framework carrega o
  primeiro e injecta o segundo.
- **A injecção de cabeçalhos é um ataque real.** Um `name` ou `subject` construído
  a partir de input do utilizador que contenha `\r\n` pode injectar cabeçalhos
  extra (um `Bcc:` escondido, um `From:` forjado). O adapter tem de rejeitar
  caracteres de controlo em cada campo ligado a cabeçalho antes de a mensagem ser
  sequer construída.
- **A entregabilidade e a segurança do transporte não são opcionais.** O TLS para
  o relay é obrigatório (STARTTLS ou implícito), e o produto precisa de consciência
  de DKIM/SPF/DMARC — no mínimo uma identidade de assinatura configurada e
  pré-verificações DNS/MX opcionais — ou o seu mail cai em spam. O framework expõe
  isto como config, não como surpresa.

## Decisão

Adicionar um novo membro do workspace **`seiva-mail`** — sem camada de dados,
atrás de feature, a depender do port `Mailer` e do `seiva-jobs` (ADR 0034) para o
envio assíncrono.

- **`Mailer`** — o port: `async fn send(&self, message: &Mail) -> MailResult<()>`.
  `Mail` é um valor validado (envelope `from`/`to`/`cc`/`bcc`, `subject`, um corpo
  texto **e** HTML, anexos opcionais, cabeçalhos custom). A construção **rejeita
  CR/LF e caracteres de controlo** em cada campo ligado a cabeçalho, para que um
  payload de injecção de cabeçalhos nunca se torne mensagem.
- **Adapters, compostos na raiz:**
  - **`SmtpMailer`** (feature `lettre`) — um transporte SMTP com pool. **TLS é
    obrigatório**: TLS implícito ou STARTTLS, nunca auth em texto-claro;
    autenticação de relay (user/password ou token) de config 12-factor. Um
    **connection pool** limitado amortiza o handshake pelos envios.
  - **`ConsoleMailer`** / **`MemoryMailer`** — os doubles de dev/teste:
    renderizam a mensagem para stdout ou capturam-na para asserções, para que
    nenhum módulo precise de um relay vivo para ser exercitado (a regra dos doubles
    do ADR 0002).
- **Templating** — um pequeno registo de templates propriedade do produto
  (verificação, recuperação, convite…) a renderizar texto+HTML a partir de
  contexto tipado. O motor é o mecanismo; os templates e o texto são política do
  produto, substituíveis por tenant. A saída renderizada é HTML-escaped por
  omissão.
- **Envio assíncrono via `seiva-jobs`** — a aplicação chama um fino
  `enqueue_mail(message)` que persiste um job `SendMail` e regressa de imediato.
  Um worker reclama-o, renderiza, e chama o `Mailer`; uma falha transitória volta a
  tentar com backoff limitado e aterra na dead-letter queue após o tecto (ADR
  0034). Um `send` síncrono está disponível para o raro chamador que tenha de
  bloquear.
- **Consciência de entregabilidade** — config para a identidade de assinatura
  (selector DKIM), o remetente de envelope, e **pré-verificações DNS/MX opcionais**
  antes do enqueue (um domínio de destinatário mau falha cedo em vez de moer
  retries). Os endereços para que um MX resolve passam pelo egress guard
  (ADR 0045), e qualquer webhook/callback também, nunca um socket cru. («Lookups
  de MX de saída passam pelo egress guard» foi como isto se leu até 2026-12-19, e
  era irrealizável como estava escrito: uma *consulta* de DNS vai a um resolver em
  `127.0.0.53` ou num `10.x`, e a guarda bloqueia os dois. O que a guarda sabe
  verificar — e agora verifica — é o endereço com que o lookup voltou.)
- **Rate limiting** — um orçamento de envio por tenant (reusando
  `seiva-ratelimit`, ADR 0015) tecta um chamador comprometido ou em ciclo antes de
  queimar a reputação do relay.

O `tokio` entra com `default-features = false`; nenhum runtime é ligado à
biblioteca. O `lettre` vive num crate adaptador próprio, e o resolver de DNS
também.

**Corrigido a 2026-12-19.** Este parágrafo acabava em «o `lettre` e as
verificações DNS são features opcionais», o que contradizia a sua própria
primeira frase: um resolver verdadeiro (o `hickory-resolver` arrasta o `tokio`
com features vivas, o `moka`, o `parking_lot` e um crate de plataforma por
sistema operativo) ligado atrás de uma feature do `seiva-mail` **é** um runtime
na biblioteca, e entrava nos seis lockfiles separados que têm este crate no
grafo. O dono escolheu antes a forma da casa (2026-12-19): o resolver é um crate
adaptador excluído, com lockfile e job de CI próprios, como o `seiva-mail-smtp` é
para o `lettre`, e o `seiva-mail` fica com o porto e o duplo.

## Alternativas consideradas

- **Chamar o `lettre` directamente de cada módulo.** Rejeitado: solda a aplicação
  a um transporte, volta a derivar a segurança de cabeçalhos e o templating em cada
  produto, e — pior — envia inline, acoplando a latência do request ao relay. O
  port + envio assíncrono é o propósito todo.
- **Enviar sincronamente dentro do request.** Rejeitado: uma paragem SMTP torna-se
  uma paragem visível ao utilizador e uma falha transitória de relay torna-se um
  email perdido. Enqueue + retry na fila durável é estritamente melhor; um caminho
  síncrono fica para o raro chamador que tenha de bloquear.
- **Entregar uma DSL de templating completa no framework.** Rejeitado: texto,
  layout e marca são política. Um registo fino sobre um motor padrão mantém a linha
  mecanismo-vs-política; o produto é dono dos templates.
- **Um SDK de provider alojado (SES/SendGrid) como core.** Rejeitado como default:
  o SMTP é o chão soberano, neutro quanto a provider. Um adapter de provider é uma
  impl `Mailer` *adicional* legítima, não a base.

## Consequências

- **Performance.** O envio corre **fora do request** na fila de trabalhos, para
  que um login ou registo nunca espere pelo SMTP; um transporte SMTP com pool
  amortiza o handshake TLS pelas mensagens; o crate não liga runtime e é zero-cost
  quando um serviço não envia mail.
- **Segurança.** O TLS para o relay é obrigatório (sem auth em texto-claro); cada
  campo ligado a cabeçalho rejeita CR/LF, fechando a injecção de cabeçalhos; os
  corpos são HTML-escaped; um rate limit por tenant tecta o abuso; os endereços
  para que um MX resolve, e cada callback, passam pelo egress/SSRF guard
  (ADR 0045); as credenciais vêm de config e nunca são registadas.
- **Resiliência.** A entrega é um job durável (ADR 0034) com retry de backoff
  limitado e uma dead-letter queue, para que uma indisponibilidade transitória de
  relay seja sobrevivida, não perdida; timeouts de envio tectam um handshake
  parado; um relay secundário pode ser configurado como fallback de provider.
- O delonix-meet apaga a sua ligação `lettre` feita à mão e os envios inline,
  mantendo só o seu texto de email e identidades de remetente como política; toda a
  plataforma futura ganha mail transaccional ao depender de um crate.

## Estado da implementação (medido a 2026-12-19)

**Construído em parte.** A mensagem, o porto, o envio assíncrono e o orçamento
de envio por tenant estão no workspace como `seiva-mail`, e desde 2026-12-18 o
transporte SMTP está em `crates/seiva-mail-smtp`, fora dele, e o registo de
templates está em `crates/seiva-mail-templates`, dentro dele. **Uma composição já
renderiza, assina, envia e diz para onde voltam as devoluções.** Desde
2026-12-19 a pré-verificação DNS/MX tem **o porto e a política** no `seiva-mail`
e o **resolver** em `crates/seiva-mail-dns`, fora do workspace, pelo que uma
pré-verificação configurada hoje resolve mesmo.

O que está construído:

- **`Mail`** — a mensagem validada, com `Address`, `Attachment` e um builder.
  Todo o campo ligado a cabeçalho recusa CR/LF e qualquer outro carácter de
  controlo na construção, a mensagem é dona dos seus cabeçalhos de envelope
  (`Bcc`, `From`, `To`, `Cc`, `Subject`, `Reply-To`, `Sender`, `MIME-Version`,
  `Content-Type`, `Content-Transfer-Encoding`), pelo que um chamador não os pode
  pôr, o nome de um anexo também está ligado a cabeçalho, e um endereço recusado
  **não** volta no texto do erro. O `Debug` do `Mail` imprime o envelope e os
  tamanhos, nunca os corpos nem o valor de um cabeçalho: o corpo de um email
  transaccional é o código de uso único.
- **`Mailer`** — o porto, object-safe, com impl geral para `Arc<T>`.
- **O envio assíncrono** — o `enqueue_mail` persiste a mensagem como um job
  `seiva.mail.send` na fila do ADR 0034 e devolve sem abrir um socket, e o
  `MailJobHandler` é um `seiva_jobs::JobHandler` normal, que a entrega a partir
  da passagem de worker que o produto já corre. O payload **não é de confiança só
  por ter vindo da nossa própria fila**: o `TryFrom<MailWire> for Mail` repete a
  validação inteira, de modo que um payload editado para levar um `Bcc` é
  dead-lettered no worker e nunca chega a um transporte.
- **`MemoryMailer` / `ConsoleMailer`** atrás da feature `testing`, com um
  injector de falhas que separa o transitório do permanente.
- **`SmtpMailer`** — o transporte SMTP com pool, no `seiva-mail-smtp`. **O TLS
  não é uma opção**: não há construtor em texto-claro, só `implicit_tls` (TLS
  desde o primeiro byte, normalmente 465) e `starttls` (`STARTTLS`
  **obrigatório**, pelo que um relay que responde a um `EHLO` sem ele é recusado
  em vez de continuar caladamente em claro, normalmente 587). Também não há
  interruptor que salte a verificação do certificado ou do nome — um relay
  interno com CA privada é servido pelo `root_certificate_pem`, que **acrescenta**
  uma âncora de confiança em vez de tirar a verificação — e as credenciais só se
  ligam a um transporte que não consegue abrir uma ligação sem cifra. O `Debug` do
  mailer construído imprime o relay e mais nada, porque o transporte guarda a
  palavra-passe do relay.
- **O transporte é um crate, não a feature `lettre` que esta Decisão nomeia.**
  O `seiva-mail` é membro por omissão do workspace, e uma dependência opcional num
  membro escreve o `lettre` e a árvore de codificadores dele no `Cargo.lock` da
  raiz, onde a compilação `--all-features` do job `check` passa a compilá-lo em
  cada pedido de integração — que é exactamente o custo que o «um serviço que não
  envia correio não liga nada» deste ADR existe para evitar. Assim, o transporte segue o padrão da casa para
  adaptadores vivos (`seiva-ratelimit-redis`, `seiva-jobs-sqlx`,
  `seiva-rag-pgvector`, `seiva-llm-reqwest`): um crate excluído do workspace, com
  lockfile próprio e job de CI próprio. O lockfile da raiz continua com **zero**
  ocorrências de `lettre`.
- **A classificação transitório/permanente, medida contra respostas reais.**
  O `MailJobHandler` gasta uma tentativa numa falha transitória e manda tudo o
  resto para dead-letter, pelo que errar aqui é caro nos dois sentidos: um 5xx
  tratado como transitório repete uma mensagem cinco vezes contra um relay que
  nunca a vai aceitar, e um 4xx tratado como permanente manda para dead-letter uma
  mensagem só porque o relay esteve ocupado um segundo. Uma resposta 4xx, um
  timeout, uma ligação caída e uma ligação recusada são transitórios; uma resposta
  5xx e uma mensagem que o próprio `lettre` recusa não são. Uma mensagem recusada
  é reportada como `MailError::Transport` não-transitório e deliberadamente
  **não** como `MailError::Payload`, que quer dizer que o payload do job não
  desserializou.
- **O relay nunca lê um `Bcc`.** O `lettre` deita fora o cabeçalho assim que
  construiu o envelope a partir dele, e nada aqui chama o `keep_bcc`, pelo que um
  destinatário em cópia oculta está no `RCPT TO` e ausente da mensagem — provado a
  ler os bytes que o relay recebeu, não a acreditar na biblioteca.
- **38 testes e um doc test sobre uma conversa SMTP verdadeira.** O relay de
  teste é um listener TLS compilado dentro do binário de teste, com uma CA e um
  certificado-folha cunhados por corrida, a falar SMTP a sério (`EHLO`, `AUTH`,
  `MAIL FROM`, `RCPT TO`, `DATA`, `RSET`, `NOOP`, `QUIT`). Não precisa de serviço
  nem de variável de ambiente, pelo que todos os testes correm em todas as
  máquinas e não há salto nenhum que se confunda com um passe. Três deles conduzem
  a cadeia inteira que uma composição monta — `enqueue_mail`, `job_pass`,
  `SmtpMailer`, o relay — e exigem que três mensagens cheguem, que um `451` volte
  como um job *retried* sem nada entregue, e que um `550` seja um job *dead* à
  primeira tentativa. Correram cinquenta sondas contra o código acabado — cada uma
  uma avaria deliberada, para ver se algum teste a denuncia — e quarenta e sete
  mordem. As três que sobrevivem estão nomeadas mais abaixo.
- **Os dois testes do pool esperam que o pool assente, e isso não é um truque de
  temporização.** A `PooledConnection` do `lettre` devolve a ligação ao pool a
  partir de uma tarefa que o `Drop` dela **lança**, pelo que o `send` retorna antes
  de a ligação lá estar; um `send` que ganhe a corrida a essa tarefa abre uma
  ligação nova, e com o pool no `max_size` é a nova que fica e a velha que é
  abortada. Um teste que conte ligações sem esperar está, portanto, a exigir coisas
  ao escalonador — e safou-se disso até à corrida de CI 50404275052, em que cinco
  envios sequenciais por um pool de um abriram duas ligações e avermelharam uma
  alteração que não tocou no pool nem no transporte. Confirmado de propósito a
  seguir: num runtime de uma só thread, sem a espera, abre duas ligações **todas**
  as vezes. A afirmação em si não mudou e continua a morder — um pool mandado não
  guardar nada falha os dois testes, e um pool que ignora o `pool_size` e guarda
  um falha o segundo.
- **O remetente de envelope** — o `envelope_sender` define o `MAIL FROM` da
  plataforma, o `envelope_sender_for` dá a um tenant o seu, e a escolha segue a
  mesma regra de três vias da identidade de assinatura: o do tenant desloca o da
  plataforma, um tenant sem o seu fica com o da plataforma, e o `Scope::Global` é
  da plataforma. Sem nenhum dos dois configurado o envelope sai do próprio `From`
  da mensagem, pelo que toda a composição que nunca pensou em devoluções continua
  a funcionar exactamente como funcionava — e há um teste que o exige, porque é o
  caminho em que quase toda a gente está.
  - **O envelope não é um cabeçalho, e é esse o ponto.** O SPF autentica o
    domínio do *envelope*, e o DMARC passa quando o SPF **ou** o DKIM alinha com o
    domínio do `From`. Portanto o envelope da plataforma sob o `From` de um tenant
    é uma configuração vulgar e que passa, desde que o correio desse tenant seja
    assinado como o tenant — que é o que a fatia anterior construiu. O envelope
    próprio de um tenant compra-lhe as suas devoluções e custa-lhe um registo SPF
    que autorize o relay; sem esse registo piora a entrega, pelo que não
    configurar nenhum é uma resposta sensata e está escrita na documentação como
    tal.
  - **O `MAIL FROM:<>` existe e está à parte.** O `EnvelopeSender::null` é o
    caminho inverso vazio do RFC 5321 §4.5.5 — «isto é uma notificação, não
    devolvas» —, que é o que impede dois sistemas de correio de se devolverem
    mensagens um ao outro para sempre. É um método próprio em vez de uma string
    vazia, para não se lá chegar por acidente; nada impede que seja usado em
    correio normal, e um relay pode recusar isso.
  - **Forçar um envelope substitui-o todo, destinatários incluídos.** O caminho
    de ida é reconstruído a partir do `To`, do `Cc` e do `Bcc` juntos. Deixar o
    `Bcc` de fora e um destinatário em cópia oculta deixa de receber a mensagem em
    silêncio enquanto todas as asserções sobre os *cabeçalhos* continuam a passar,
    pelo que um teste envia para os três, conta os `RCPT TO` e só depois confere
    que o cabeçalho `Bcc` continua a desaparecer. Duas sondas cobrem exactamente
    esse erro e as duas mordem.
  - **Um endereço que o `lettre` recusa é uma falha de arranque que o nomeia.** O
    `Address` do `seiva-mail` exige `local@domínio` sem carácter de controlo, sem
    espaço e sem etiqueta vazia; o `lettre` recusa também um domínio que comece
    por hífen ou leve um carácter que um domínio não pode ter. Um remetente de
    envelope não é segredo — todos os relays do caminho o registam —, por isso o
    erro nomeia-o, que é como se encontra a gralha.
- **A assinatura (DKIM)** — o `dkim` dá à plataforma uma identidade de
  assinatura, e o `dkim_for` dá a um tenant a sua, que assina o correio desse
  tenant no lugar da da plataforma. Um tenant sem identidade própria fica com a da
  plataforma em vez de sair sem assinatura, e uma mensagem `Scope::Global` é da
  plataforma por definição; sem nenhuma das duas configurada nada é assinado, que
  é o que quer uma composição cujo relay assina na submissão. A identidade sai do
  âmbito da própria mensagem, pelo que nenhum argumento deixa um chamador assinar
  como outro — a mesma regra que o orçamento já segue. Quatro decisões carregam a
  fatia:
  - **Por tenant, com a plataforma como recurso.** A verificação DMARC de um
    receptor alinha o domínio da assinatura com o domínio do `From`, pelo que um
    tenant que envia como o seu próprio domínio precisa que o `d=` seja o domínio
    dele. O custo é uma chave e um registo DNS por tenant, e o recurso é o que
    impede que um tenant sem nenhum dos dois fique sem assinatura nenhuma. Provado
    por um teste que envia três mensagens — um tenant com identidade, um tenant
    sem, e uma global — e lê o `d=` e o `s=` de cada uma.
  - **A chave é lida quando o mailer é construído.** Uma chave que não é uma chave
    é uma falha de arranque que nomeia o selector e o domínio, em vez de uma
    mensagem que morre à terceira tentativa sem nada no log que diga porquê. Os
    dois algoritmos são testados, porque falham em linhas diferentes.
  - **Uma chave RSA com menos de 1024 bits é recusada.** O RFC 8301 manda que um
    assinante use pelo menos isso, e um receptor que o siga trata uma assinatura
    mais curta como *nenhuma* assinatura: o correio é aceite aqui e falha o DMARC
    do outro lado por um motivo que nada deste lado regista. O `lettre` lê a chave
    e depois esconde-a, pelo que o transporte lê o PEM uma vez, só para o
    comprimento, e deita-o fora.
  - **Nada imprime a chave.** Nem o `Debug` da identidade, nem o do builder, nem o
    do mailer, nem o erro. O `Debug` do builder era **derivado** até esta fatia, o
    que quer dizer que também imprimia a palavra-passe do relay — uma fuga
    pré-existente que isto encontrou e fechou, e importa porque um builder é o que
    o código de configuração guarda e regista.
- **O registo de templates** — o `MailTemplates` guarda `TemplateSet`s com nome
  (um assunto, um corpo de texto, um corpo HTML opcional), compila-os no registo,
  de modo que um erro de sintaxe é falha no arranque e não no primeiro envio, e
  renderiza um contra qualquer coisa `Serialize` para um `Rendered` que o
  chamador transforma num `Mail`. Três decisões carregam a fatia inteira, e cada
  uma está provada por um teste que falha se for revertida:
  - **A parte HTML é escapada e a parte de texto não.** Um nome de exibição que
    seja `<script>…</script>` chega como texto num cliente que renderiza HTML, e
    o mesmo nome chega byte a byte no corpo de texto — porque um corpo de texto a
    ler `Ana &amp; Co` é um defeito, não uma defesa. O escape segue a *parte*, e
    não o nome que o produto deu ao template, pelo que um template chamado
    `welcome.html` não fica com o corpo de texto escapado. Medido ao prová-lo: o
    motor também escapa a `/` como `&#x2f;`, pelo que um URL num `href` chega à
    mensagem como `https:&#x2f;&#x2f;…`, que o cliente volta a descodificar.
  - **Um valor que o contexto não traz faz a renderização falhar.** O motor corre
    em modo estrito, por isso um `{{ link }}` contra um contexto sem `link` manda
    o job para dead-letter em vez de enviar um email de verificação cujo botão não
    faz nada — o modo de falha em que a fila dá sucesso e o destinatário vai
    perguntar ao apoio.
  - **Nenhum erro e nenhum `Debug` leva o contexto.** O erro do próprio
    `minijinja` imprime «Referenced variables» com os valores sob `{:?}` — medido,
    não assumido — por isso o `TemplateError` leva o género, o nome do template e
    a linha, e nunca esse erro; o `Debug` do `Rendered` imprime comprimentos. O
    corpo de um email transaccional é o código de uso único, que é a linha que o
    `Mail` já traça.

  O conjunto de um tenant tapa o de omissão só para esse tenant e todos os outros
  ficam com o de omissão, enquanto o `Scope::Global` pega sempre no de omissão. O
  registo guarda o conjunto de um tenant com um U+0001, um nome não o pode conter,
  e um nome também não pode conter carácter de controlo — um par, porque um
  separador movido para pontuação normal deixaria um template *de omissão* chamado
  `acme:verify` responder pela procura de `verify` da acme. 16 testes e um doc
  test; de 19 sondas contra o código acabado, 18 mordem.
- **O registo é um crate, não uma feature.** Como o transporte, e pela razão do
  próprio porto: uma aplicação programa contra o `Mailer` e o `Mail`, e um serviço
  que não renderiza template nenhum não deve carregar um motor para depender
  deles. Ao contrário do transporte é membro do workspace, porque o custo foi
  medido e não assumido: o `minijinja` 3 com a feature `serde` resolve exactamente
  um pacote que o workspace ainda não tinha, declara `rust-version = "1.70"`, pelo
  que o piso de 1.88 fica intacto, e é Apache-2.0. Também não leva job de CI novo
  — o `check` já formata, analisa, testa e documenta todos os membros.
- **Três coisas que o relay resolveu e que ler a biblioteca não resolvia.** O
  `pool_size` **não** é um tecto de ligações em voo: uma rajada mais larga do que
  o pool abre tantas ligações quantas precisar, e o número decide é quantas
  sobrevivem à rajada, pelo que o teste que prova que o botão é lido sequer teve
  de ser sobre a *segunda* rajada. Um relay cujo certificado não se consegue
  verificar é reportado como falha de **ligação** e portanto como
  **transitório**, o que quer dizer que uma âncora de confiança em falta custa o
  orçamento inteiro de tentativas antes de a mensagem ir para dead-letter — a
  resposta certa enquanto um operador a está a corrigir, a errada se ninguém a
  corrige; está fixado por um teste para que uma mudança nisso se veja. E o
  `timeout` do próprio `lettre` **não** acabou com um impasse de handshake: uma
  sonda que apontou um cliente de TLS implícito a um relay de `STARTTLS` deixou os
  dois lados pendurados 36 minutos com um tecto de 10 segundos configurado, e é
  por isso que o relay de teste limita agora o lado dele da ligação.
- **O orçamento de envio por tenant** — o `SendCap` gasta uma unidade do porto
  `RateLimitStore` do ADR 0015 por mensagem, com chave `mail:send:{tenant}`
  tirada do `Mail::scope()`, e o `Outbox` cobra-a **na admissão, antes de o job
  ser escrito**. Da cobrança aí, e não na entrega, saem três coisas: uma
  mensagem recusada não deixa nada na fila para um worker encontrar, um chamador
  em ciclo é travado antes de encher a fila, e um relay com dez minutos maus não
  gasta a janela inteira de um tenant em retries de uma só mensagem — um teste
  conduz um ciclo de retry do `job_pass` verdadeiro e exige que o limitador
  tenha visto exactamente uma chamada. O tenant lê-se da mensagem, pelo que
  nenhum argumento deixa um chamador cobrar o orçamento alheio nem fugir ao seu,
  e o `Scope::Global` é contado à parte de qualquer tenant.
- **Um store que não se consegue alcançar envia a mensagem na mesma**, que é a
  omissão da própria documentação do `RateLimitStore` e o **oposto** do que o
  `seiva-auth-mfa` faz com o mesmo porto. É deliberado, não é incoerência: um
  mail de reposição de palavra-passe que não sai porque o Redis piscou tranca
  uma pessoa real fora de uma conta real, ao passo que uma janela sem tecto
  sobre um código de seis dígitos torna-o atacável por força bruta. Uma
  instalação que prefira segurar o correio põe `BudgetOnError::Refuse`; um
  limitador que *responde* «fora do orçamento» está alcançável e é acreditado
  sob qualquer das políticas.
- **O porto e a política da pré-verificação DNS/MX** (2026-12-19), em
  `crates/seiva-mail/src/precheck.rs`: o `MxPreCheck` — object-safe, para uma
  composição trocar o resolver por um duplo sem recompilar —, o
  `DomainVerdict`, o `check_recipients` e o `enqueue_mail_checked`, que corre a
  verificação e só enfileira se nada foi recusado. O `enqueue_mail` fica
  intacto, pelo que a verificação continua opcional, como a própria Decisão diz.
  Três formas carregam-na, e o dono decidiu cada uma a 2026-12-19:

  - **Um domínio sem `MX` continua a aceitar correio.** O RFC 5321 §5.1 faz do
    registo `A`/`AAAA` o exchanger implícito, por isso o `DomainVerdict` não tem
    estado «sem MX». Uma pré-verificação que exigisse `MX` recusava em silêncio
    todo o domínio que só publica registo de endereço, e a recusa parecia uma
    gralha.
  - **Um lookup que não respondeu não é um «não»** — é `DomainVerdict::Unknown`,
    e a mensagem passa. A fila durável do ADR 0034 é a coisa construída para
    sobreviver a uma falha transitória, por isso um `SERVFAIL` pertence lá e não
    ao pedido de quem chamou. O custo fica escrito em vez de escondido: a
    pré-verificação é **fail-open**, logo um resolver morto responde `Unknown` a
    tudo e é uma pré-verificação desligada.
  - **Um domínio mau recusa a mensagem inteira**, nomeando-o. Não «deixar cair
    os destinatários maus e enviar aos outros»: quem fosse informado de que nada
    correu mal acreditava que todos tinham sido avisados. Nomear o *domínio* é
    seguro onde nomear uma caixa de correio não seria — a regra de enumeração de
    contas que o `public_reason` impõe é sobre endereços, e a existência de um
    domínio é DNS público.


- **O resolver por trás dela: o `seiva-mail-dns`** (2026-12-19). Um crate
  adaptador excluído, com lockfile e job de CI próprios — a forma que o dono
  escolheu, e a que o `seiva-mail-smtp` já tem para o `lettre`. O `DnsPreCheck` lê
  a configuração do resolver do sistema e implementa o `MxPreCheck` sobre o
  `hickory-resolver`. Vinte e três testes unitários e quatro contra o resolver
  real, e quinze sondas — as quinze mordem, cada uma a matar entre um e seis
  testes.
  - **O mapeamento dos erros é o adaptador todo**, e a entrada anterior desta
    secção errou-o: dizia «o `NXDOMAIN` **e um nome sem registos** são
    `Undeliverable`», o que contradiz a primeira decisão desta própria ADR, dois
    pontos acima. Um nome sem `MX` é o caso do exchanger implícito do RFC 5321
    §5.1 e a verificação segue para os registos de endereço. O que está
    construído, e o que os três testes unitários do `no_answer` exigem: `NXDOMAIN`
    → `Undeliverable`; `NODATA` → recurso ao `A`/`AAAA`; `SERVFAIL`, `REFUSED`,
    timeout, sem ligação → `Unknown`. Os dois que importam chegam na **mesma**
    forma de erro e distinguem-se só pelo response code, por isso ler a forma e
    não o código é exactamente o erro que a frase velha descrevia.
  - **Um `MX` nulo é respeitado, e só quando está sozinho.** RFC 7505: um único
    `MX` na raiz quer dizer «este domínio não aceita correio», e isso é
    `Undeliverable` ao preço de uma consulta e zero lookups de endereço. Um `MX`
    nulo *ao lado* de um real é proibido pelo RFC 7505 §3, logo a zona está
    partida, e uma zona partida não é uma declaração — ganha o exchanger real. Um
    teste de cada lado.
  - **Os exchangers são tentados por preferência crescente**, como um relay,
    porque a ordem aparece no veredicto: um exchanger de reserva que resolve para
    dentro tem de ser recusado quer tenha sido perguntado primeiro quer último. A
    ordenação é estável, pelo que preferências iguais mantêm a ordem da própria
    resposta em vez de ganharem uma ordem alfabética que o DNS nunca deu.
  - **A guarda de egress faz parte do veredicto** — a decisão do dono. Todos os
    endereços para que um exchanger resolve passam pelo `EgressPolicy::check_ip`,
    e um endereço bloqueado torna o domínio `Undeliverable`. Sem isso, um atacante
    que controle o DNS de um domínio destinatário consegue que a framework abra
    SMTP para um endereço dentro do deployment. A troca é aceite e está dita: uma
    composição cujo relay interno responde em `10.x` vai ver recusado o correio
    para esse domínio, e a alternativa — um interruptor «excepto este» — é como
    uma guarda se torna uma sugestão. Só é usado o `check_ip`, pelo que isto não
    depende da fatia de resolver-e-fixar do ADR 0045.
  - **Os testes vivos não precisam de rede.** O `localhost` vem do `/etc/hosts`, e
    um nome reservado em `.invalid` é respondido pela tabela do RFC 6761 do
    `hickory-proto`; ambos são determinísticos com a saída bloqueada. O do
    `localhost` é a decisão do dono de ponta a ponta e sem nada simulado — um
    `Mail` real, o porto real, o resolver real, a guarda real, e a fila real a que
    a mensagem recusada nunca chega — e a sonda que torna toda a falha de lookup
    `Unknown` mata-o, que é o que prova que o recurso ao `MX` implícito corre
    mesmo contra um resolver real e não só contra uma tabela.
  - **Uma dependência está lá por uma feature e não por uma linha de código.** O
    `hickory-proto` e o `hickory-resolver` pedem ambos o `once_cell` com
    `default-features = false, features = ["critical-section"]`, e o once_cell
    passa a precisar de uma implementação de `critical-section` que nada neste
    grafo pequeno fornece. No workspace raiz algum outro crate liga o `std` do
    once_cell e a unificação de features esconde-o — que é precisamente a
    unificação a que um crate excluído com lockfile próprio renuncia. Medido, não
    adivinhado: os testes da lib ligaram e o primeiro teste que construiu um
    resolver falhou com `undefined symbol: _critical_section_1_0_acquire`. A
    correcção é uma linha a pedir o `once_cell/std`, e não acrescenta pacote
    nenhum.
  - **O `cargo tree --workspace -e normal | grep -c hickory` continua a dar 0.** O
    lockfile da raiz leva o `hickory-resolver` transitivamente pelo `async-rs`,
    fora do grafo normal, e este crate é como ele lá fica. O job de CI dele leva a
    contagem de checks do pull request de 23 para 24.

- **O host do relay é verificado no arranque, e avisado** (2026-12-19). O
  `relay_host_warning` do `crates/seiva-mail-smtp` pergunta o `check_host` do
  `seiva-egress` sobre o relay configurado, e o `build` emite **um**
  `tracing::warn!` se a guarda partilhada o recusasse. **Nunca uma recusa** —
  decisão do dono, porque um relay interno num `10.0.0.25` ou em `smtp.internal`
  é uma composição legítima e, na verdade, a comum; uma guarda que se recusasse a
  enviar por ele estaria a partir aquilo que protege. Oito testes, e onze sondas
  entre os dois crates — as onze mordem.
  - **A decisão não é uma preferência, e há um número para ela.** A sonda que
    transforma o aviso numa recusa mata **35** dos 47 testes deste crate, porque o
    relay de teste dele é um listener TLS em `localhost` e o `localhost` é a
    primeira coisa que a guarda recusa. Uma guarda que travasse as provas do
    próprio crate é um bom modelo do que faria a uma composição.
  - **A assimetria com o lado do destinatário é o ponto.** Um endereço bloqueado
    atrás do exchanger de um *destinatário* é `Undeliverable`, porque ali o DNS é
    do atacante. Um host de *relay* bloqueado é uma linha de log, porque o relay é
    escolha da própria composição e nenhum atacante o escolheu. Escrever isto fica
    mais barato do que redescobrir porque é que os dois caminhos diferem.
  - **O teste difícil é a ausência**, e uma ausência passa com a funcionalidade
    apagada — por isso o aviso é lido e não alegado. Uma layer do `tracing`
    recolhe os eventos e os testes exigem-nos: um aviso para um relay bloqueado, a
    nomear o relay e a guarda; **nenhum** para um público, que é o controlo; dois
    para dois mailers, que é o que diz que a verificação é no arranque e não no
    caminho de envio.
  - **Uma porta escrita no campo do host é `Unparseable`, e também é avisada.** O
    `lettre` recebe a porta à parte, logo `relay.example.com:587` ali é um erro de
    configuração que falha a ligar por um motivo que nenhum log deste lado
    registaria de outra forma.
  - Um host **vazio** continua a ser uma recusa — `ConfigError::EmptyHost`, como
    antes — e não leva aviso nenhum ao lado, porque a recusa já é a mensagem.
  - Este é o **primeiro** log de qualquer espécie deste crate. Não tinha nenhum
    até agora, o que era defensável para um transporte que devolve os erros dele;
    a verificação do relay é de propósito um não-erro, por isso uma linha de log é
    o único sítio onde pode ir. O `tracing-subscriber` é dev-dependency, com
    `default-features = false` e duas features, porque o teste recolhe eventos
    para um `Vec` e não escreve nada num terminal: medido, isso mantém o
    `nu-ansi-term` e o `tracing-log` fora do lockfile deste crate.

  Um domínio é um lookup: os destinatários dobram-se em domínios distintos, em
  minúsculas. Medido enquanto o escrevia, e que não vale a pena redescobrir: o
  `Address::new` **recusa** um domínio terminado em ponto de raiz, pelo que o
  corte do ponto do `normalise_domain` nunca dispara num domínio vindo de um
  `Address` — um teste fixa essa recusa, para que relaxar o `check_address` mais
  tarde apareça aqui.
- 62 testes e dois doc tests (corrigido a 2026-12-19 de 47, que os 15 desta fatia
  tornaram obsoleto), incluindo o `seiva_worker::run_worker` verdadeiro a drenar
  cinco jobs de correio pelo `job_pass`. Onze sondas contra a pré-verificação,
  todas as onze a morder entre um e quatro testes; cinco delas matam exactamente
  um teste cada — o que foi escrito para elas, pelo que mais nada segurava essas
  propriedades.

O que **não** está construído, e o que isso significa para uma composição tal
como está:

- **O transporte está provado contra o nosso relay, não contra um provider.**
  O relay de teste é um listener TLS verdadeiro a falar SMTP verdadeiro, pelo que
  prova o nosso lado do protocolo: o handshake, a recusa quando falta o
  `STARTTLS`, a recusa de um certificado em que nada confia, que as credenciais
  nunca são oferecidas em claro, e os bytes exactos da mensagem. Não prova **nada**
  sobre interoperabilidade — nem SES, nem SendGrid, nem um relay Postfix; nem
  negociação de `PIPELINING`, `8BITMIME` ou `SMTPUTF8`; nem DSNs, nem devoluções,
  nem o que o filtro de um provider faz à nossa árvore MIME. O primeiro envio
  contra um provider verdadeiro continua a ser um primeiro.
- **Um relay de terceiros enlatado foi tentado e posto de lado.** O certificado
  que o candidato óbvio traz não leva `subjectAltName`, pelo que nenhum verificador
  actual o aceita e testar contra ele teria obrigado a construir o único
  interruptor que este adaptador não pode ter. É por isso que o relay é nosso e o
  certificado é cunhado por corrida.
- **Um destinatário recusado recusa a mensagem inteira.** Um envio é uma chamada
  ao `Mailer` para um `Mail`, pelo que um `550` no terceiro de cinco destinatários
  manda a mensagem para dead-letter e os outros quatro nunca a recebem. Partir uma
  mensagem por destinatário, ou ler uma resposta por destinatário, não está na
  forma do porto e não se faz aqui.
- **Não há armazém para os templates de um tenant.** O `register_for` recebe um
  conjunto em memória, pelo que a cópia de um tenant é aquilo que a raiz da
  composição registou no arranque. Deixar um tenant *editar* a cópia dele exige um
  armazém, uma validação na escrita e uma resposta a quem pode mudar o texto de um
  mail de reposição de palavra-passe — nada disso existe, e o último é decisão e
  não fatia.
- **O registo renderiza; não constrói a mensagem.** Um produto escreve as três
  linhas que metem um `Rendered` no `Mail::builder`, e é deliberado — o assunto é
  argumento do construtor, pelo que um atalho não o poderia pôr sem receber também
  o envelope, e o `Mail` tem de continuar a ser o único ponto de estrangulamento.
  O custo é que essas três linhas se copiam por produto.
- **Nada renderiza um layout.** Não há embrulho partilhado, nem bloco de marca por
  tenant, nem inlining de CSS, que todo o cliente de correio precisa e que o motor
  não faz sozinho. Um produto que queira um escreve-o em cada template HTML, ou
  regista um template que faça `include` de outro — o que funciona, e que nada aqui
  testa.
- **Três afirmações que nenhum teste faz.** O `is_client` — o `lettre` a recusar
  por conta própria, uma extensão obrigatória que o relay não oferece, um `AUTH`
  sem nada configurado — é classificado como permanente, e nenhum relay que esta
  suite consiga montar o provoca, pelo que a cláusula é raciocinada e não medida.
  Um tecto de pool *acima* da rajada não se distingue de qualquer outro tecto
  acima dela. E o `Debug` do mailer construído está provado a omitir a
  palavra-passe, que é a propriedade que interessa; que omita tudo menos o relay é
  uma escolha que nenhum teste defende.
- **Nada reporta um envio à observabilidade.** O transporte não emite métrica nem
  abre span, pelo que a latência do relay, a taxa de acerto do pool e a divisão
  transitório/permanente são invisíveis aos instrumentos do ADR 0010. O único
  rasto de um envio falhado é o job que a fila repetiu ou mandou para
  dead-letter.
- **A própria fila ainda não tem backend durável** (o estado de implementação do
  ADR 0034). Um job de correio não sobrevive a um reinício, portanto a
  consequência «faz retry no seu próprio horário» é verdade do código e ainda não
  de uma instalação.
- **O orçamento de envio é opcional, e o `enqueue_mail` continua público.** Um
  produto que chame o `enqueue_mail` directamente, como os testes já existentes
  fazem, salta o tecto por inteiro; só um `Outbox` construído `with_cap` cobra
  alguma coisa. Tornar o tecto obrigatório é o `Outbox::new` passar a receber um
  `SendCap` e o `enqueue_mail` passar a privado, o que é uma mudança quebrante
  num crate publicado: exige a etiqueta `semver-breaking` e uma subida maior, e
  **pagá-la ou não é decisão do dono.**
- **O orçamento conta mensagens por tenant, e mais nada.** Não há orçamento por
  destinatário nem por domínio de destino, pelo que um tenant dentro do seu
  próprio orçamento pode ainda apontar todas as mensagens dele a uma caixa só ou
  a um domínio só — que é o que a secretaria de abuso de um relay mede. Também
  não há orçamento sobre bytes de anexo.
- **Nada reporta o orçamento ao chamador.** Não há cabeçalho, nem `Retry-After`
  numa superfície HTTP, nem métrica: o `SendError::OverBudget` leva o
  `retry_after`, e cabe ao produto mostrá-lo.
- **Nada verifica uma assinatura, aqui nem em lado nenhum.** Verificar é ir
  buscar a chave pública a `<selector>._domainkey.<domínio>` e conferir com ela o
  hash dos cabeçalhos, e esta suite não publica DNS nenhum: a primeira verificação
  a sério de uma assinatura do Seiva é a de um receptor. Os testes recalculam o
  `bh=` — a metade que cobre a mensagem — a partir dos bytes que o relay guardou,
  e param no *comprimento* do `b=`, 64 bytes para Ed25519 e 128 para uma chave RSA
  de 1024 bits. O motivo de pararem aí vale a pena ficar escrito: o `lettre` faz o
  hash do cabeçalho `DKIM-Signature` dobrado para um `b=` vazio e escreve-o
  dobrado para um cheio, pelo que reconstruir o que foi assinado a partir do fio
  seria reproduzir as quebras de linha do `lettre`, e um teste que o fizesse estava
  a medir a dobragem da biblioteca em vez da assinatura do Seiva.
- **Nada publica nem roda uma chave.** O registo DNS escreve-se à mão, o selector
  roda-se à mão, e onde mora a chave privada de um tenant é problema da composição
  — o transporte recebe uma string da config e nunca escreve nenhuma em lado
  nenhum. Assinar por tenant quer dizer uma chave privada por tenant, que é o
  custo verdadeiro da decisão acima.
- **Nada lê uma devolução.** O envelope diz para onde vai uma devolução; nada
  aqui a recebe, a interpreta, nem suprime um endereço que já devolveu. Sem isso,
  uma morada de devoluções é uma caixa que alguém vê à mão, e um destinatário que
  já não existe é retentado como se nada fosse — que é o que a mesa de abusos de
  um relay mede.
- **O envelope é por tenant, nunca por mensagem.** Não há VERP nem caminho
  inverso por destinatário, pelo que uma devolução não se liga à mensagem que a
  causou sem se ler o corpo dela. É isso que um *interpretador* de devoluções
  haveria de querer, e é uma fatia à parte.
- **Nada confere nem publica SPF.** O transporte recebe um domínio e envia com
  ele. Se o registo SPF desse domínio autoriza o relay é coisa da composição e
  nada aqui o mede, pelo que um envelope mal configurado é mais silencioso do que
  envelope nenhum.
- **Nada liga a pré-verificação por omissão.** O `seiva-mail-dns` existe e uma
  composição que o construa fica com a verificação; uma que não o construa continua
  a chamar o `enqueue_mail` e não pergunta nada ao DNS. Isso é o «opcional» da
  própria Decisão, pelo que só é uma falha no sentido de que nenhuma raiz de
  composição deste repositório compõe uma — aqui não há serviço de mail para
  compor.
- Não há fallback de provider — que esta Decisão nomeia e não existe.

O estado passa, portanto, a **Aceite, construído em parte**: a forma contra a
qual uma aplicação programa é real e está provada, a entrega não.
