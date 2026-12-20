# ADR 0045 — Um cliente HTTP de saída guardado: protecção de egress / SSRF para webhooks, mail e OIDC

- Estado: Aceite (2026-12-19; o vector de egress dos webhooks está protegido, e a primitiva partilhada já leva a política, as verificações, as listas — hosts e gamas de endereços por igual — e o veredicto de resolver-e-fixar; o cliente protegido liga pelo endereço que a guarda aprovou, re-valida cada salto de redireccionamento e leva um disjuntor por destino; o emissor de entrega de webhooks envia por ele; todo o mecanismo que a Decisão nomeia está construído — ver «Estado da implementação»)
- Data: 2026-11-23
- Decisores: NgolaCloud
- Segue: ADR 0012 (saúde e limites cloud-native), ADR 0026 (controlo de carga por rota), ADR 0033 (motor de entrega de webhooks)

## Contexto

Uma plataforma faz chamadas HTTP de saída para **endereços que não controla**: o
URL de webhook de um tenant (ADR 0033), o host MX do domínio de um destinatário
(ADR 0041), os endpoints de discovery e JWKS OIDC de um provider de identidade (ADR
0040), uma funcionalidade «vai buscar este URL» fornecida pelo utilizador. Cada uma
dessas é um vector de **Server-Side Request Forgery**: um tenant que regista um
webhook a apontar para `http://169.254.169.254/` ou `http://10.0.0.5:6379/` está a
pedir ao *servidor* que alcance o serviço de metadados da cloud ou um Redis interno
por ele — de dentro da fronteira de confiança, com a identidade de rede do servidor.
O Seiva hoje tem só uma menção de passagem a validação de egress; vários caminhos de
saída novos (0033, 0040, 0041, 0042) tornam um guard único, correcto e partilhado um
pré-requisito, não um extra.

As forças:

- **Validar o IP resolvido, não o hostname.** Bloquear por string («negar
  `localhost`») é trivialmente contornável: `127.0.0.1.nip.io`, um IP decimal, um
  hostname que *resolve* para um endereço privado. O guard tem de resolver o DNS e
  inspeccionar o **IP real** contra os ranges bloqueados — loopback, privado
  (`10/8`, `172.16/12`, `192.168/16`), link-local (`169.254/16`, o IP de metadados),
  `fc00::/7`, `::1`, e os restantes.
- **O DNS rebinding é o ataque subtil.** O domínio de um atacante pode passar a
  validação (resolve para um IP público), e depois resolver para `169.254.169.254`
  na *segunda* consulta que o cliente HTTP faz quando efectivamente liga. O guard tem
  de **fixar o IP que validou** e ligar-se a esse endereço exacto, para que o IP que
  foi verificado seja o IP que é marcado — sem segunda resolução não-verificada.
- **Os redirects reabrem o buraco.** Um URL público e permitido pode fazer `302`
  para `http://10.0.0.5/`. Seguir redirects às cegas derrota a verificação toda. Cada
  salto tem de ser **re-validado** com as mesmas regras, e a contagem de redirects
  limitada.
- **Um guard, todos os chamadores.** Webhooks, MX do mail, fetch OIDC e qualquer
  fetch do produto têm de passar todos pelo *mesmo* cliente verificado, ou o
  call-site não-guardado mais fraco é o buraco de SSRF da plataforma. Um único
  cliente partilhado e guardado é o mecanismo; as allowlists por-produto são
  política.
- **Guardado ≠ sem limites.** Uma chamada de saída é também uma superfície de
  resiliência: precisa de timeouts de connect/read (a postura do ADR 0012/0026,
  aplicada à saída) e de um circuit breaker por host para que uma dependência morta
  não paralise cada worker.

## Decisão

Adicionar um **cliente HTTP de saída guardado** — uma pequena superfície
`seiva-egress` a embrulhar o `reqwest`, partilhada por cada caminho de saída — que
valida endereços antes e ao longo do request inteiro.

- **`EgressPolicy`** — as regras: os ranges de IP bloqueados (loopback, privado,
  link-local, unique-local, o metadados `169.254.169.254`/`fd00:ec2::254`), uma
  **allowlist** por-produto opcional (só estes hosts/ranges) e **denylist**, os
  esquemas permitidos (`https` por omissão) e — acrescentada a 2026-12-19 — uma
  lista explícita de **permissões**, gamas que anulam o bloqueio interno. A
  política é injectada; o mecanismo é fixo. O tecto de redirects e os timeouts ficam no construtor do **cliente** e não
  aqui: a política diz o que um destino pode *ser*, o cliente diz *como* se liga.
  (Esta alínea punha os dois na política até 2026-12-19. A decisão do dono mudou-os,
  porque uma política que nenhum `check_*` lê não é uma política.)
- **Marcação resolve-and-pin.** Para cada conexão o guard resolve o host, rejeita o
  request se **algum** IP resolvido estiver num range bloqueado, depois **fixa** o IP
  validado escolhido e liga-se a ele directamente — o IP que foi verificado é o IP
  que é usado, fechando o **DNS rebinding**. Uma cache curta de resolução de DNS
  evita re-resolver no caminho quente sem alargar a janela de rebinding para além do
  seu TTL.
- **Re-validar ao longo dos redirects.** O seguimento automático de redirects é
  substituído por um ciclo manual que corre a **mesma** validação resolve-and-pin em
  **cada** salto e impõe o tecto de redirects; um salto para um range bloqueado
  aborta o request inteiro. Os cabeçalhos de credenciais/authorization **não** são
  encaminhados por um redirect cross-origin, onde origem é esquema, host e porto. Um
  `301`, `302` ou `303` em resposta a um pedido que leva corpo é **recusado** em vez
  de reescrito num `GET` sem corpo: um destino que queira o corpo movido responde
  `307` ou `308`. (A recusa é decisão do dono, 2026-12-19; os navegadores e o
  `reqwest` reescrevem, e para um emissor de webhooks reescrever significa entregar
  um `GET` vazio onde ia uma carga assinada.)
- **Timeouts e circuit breaking.** Timeouts de connect e read limitam cada chamada
  (ADR 0012/0026 aplicado à direcção de saída); um **circuit breaker por destino**
  (reusando `seiva-resilience`, ADR 0033) dispara um destino repetidamente falhado
  para que deixe de consumir workers, e recupera numa sonda half-open. «Destino» é
  a **origem** — esquema, host e porto — a mesma noção que a fronteira das
  credenciais acima usa, e não o host simples que esta alínea dizia até 2026-12-19:
  um `:8443` morto não pode levar um `:443` vivo atrás. O disjuntor só conta um
  pedido que **não produziu resposta**; um `5xx` é um host de pé. (Decisões do
  dono, 2026-12-19.)
- **Uma só forma suportada de a enfraquecer, com nome para dar nas vistas.** O
  `permit_blocked_cidr` é a excepção ao «não há forma suportada de desligar esta
  guarda», e existe porque o bloqueio absoluto tornava a framework **inutilizável
  on-premises em vez de segura lá**: uma instalação cujos endpoints de webhook,
  relay de correio ou object store vivem na sua própria rede privada não está a
  atacar-se a si mesma. É lida em último lugar e só contra o bloqueio interno,
  pelo que uma denylist continua a ganhar-lhe e uma allowlist continua a estreitar
  por cima dela, e não permite o *nome* `localhost`. (Decisão do dono, 2026-12-19.)
- **O cliente partilhado, injectado.** O `seiva-webhooks` (0033), o `seiva-mail`
  (0041), o Web Push do `seiva-notifications` (0042), e o fetch de discovery/JWKS
  OIDC (0040) recebem todos este cliente em vez de um `reqwest::Client` cru. Uma
  funcionalidade de fetch própria do produto também o usa. Não há caminho suportado
  para um cliente de saída não-guardado no framework.

O `reqwest`/DNS vivem atrás da feature do crate; um serviço que não faz chamadas de
saída não liga nada disto.

## Alternativas consideradas

- **Validar só a string do hostname/URL.** Rejeitado: trivialmente contornável por
  um nome que resolve para um IP privado, por codificações de IP alternativas, ou por
  um redirect. Só inspeccionar o **IP resolvido**, em cada salto, é sólido.
- **Validar uma vez, depois deixar o `reqwest` resolver e ligar.** Rejeitado: isso
  deixa uma janela de **DNS rebinding** — a resolução do próprio cliente pode diferir
  da que foi verificada. Fixar o IP validado é a correcção.
- **Seguir redirects com a política built-in do `reqwest`.** Rejeitado: o seguidor
  built-in não re-corre uma verificação SSRF por salto, pelo que um `302` para um
  endereço interno é seguido. É preciso um ciclo manual re-validante.
- **Um guard por consumidor (cada crate faz o seu).** Rejeitado: o SSRF é uma
  propriedade de plataforma inteira; o único call-site que esquece a verificação é a
  brecha. Um único cliente partilhado e revisto remove essa classe de erro.
- **Confiar antes no firewalling de egress de rede (NetworkPolicy).** Rejeitado como
  controlo único: a política de rede é uma camada *adicional* valiosa mas é dependente
  da implantação e ausente em dev; a aplicação tem de ser segura por si
  (defense-in-depth), e um bloqueio de `169.254.169.254` pertence ao cliente de
  qualquer forma.

## Consequências

- **Performance.** Uma cache curta de resolução de DNS e um cliente reutilizado com
  pool mantêm o guard fora do custo do caminho quente; a validação é um punhado de
  comparações de range por conexão; o crate não liga nada quando um serviço não faz
  chamadas de saída.
- **Segurança.** IPs internos e de **metadados** (`169.254.169.254`, link-local,
  privado, loopback, unique-local) são bloqueados (**SSRF**); o IP validado é
  **fixado** contra **DNS rebinding**; cada salto de **redirect** é re-validado e
  limitado; credenciais internas **não** são encaminhadas por um redirect
  cross-origin; só `https` por omissão.
- **Resiliência.** **Timeouts** de connect/read limitam cada chamada de saída (ADR
  0012/0026); um **circuit breaker por host** (ADR 0033, `seiva-resilience`) isola um
  destino falhado para que uma dependência má não esgote o pool de workers; o tecto
  de redirects limita um ciclo de redirects.
- Cada caminho de saída no Seiva — webhooks, mail, notificações, OIDC, fetch do
  produto — torna-se seguro-quanto-a-SSRF por construção através de um cliente
  injectado, e o delonix-meet reforma as suas verificações ad-hoc por um único guard
  revisto.

## Estado da implementação (medido a 2026-12-16, a corrigir a entrada de 2026-12-15; remedido a 2026-12-19)

**O primeiro vector que este ADR nomeia está protegido; a primitiva partilhada
que ele pede não está.** A entrada de 2026-12-15 dizia «nada desta Decisão está
construído». Estava errada, e errada por uma razão instrutiva: procurou no
`crates/seiva-client`, que traz as guardas de resiliência mas **não faz pedido de
saída nenhum** — é genérico sobre um trait `Transport` e não tem dependência HTTP
(nem `reqwest`, nem `hyper`, nem `url`). Ali não há saída para proteger. A guarda
vive onde está a saída.

### Construído

- **`seiva-egress`, o crate partilhado (2026-12-19).** A `EgressPolicy` leva os
  esquemas permitidos e, opcionalmente, uma lista de hosts permitidos e outra de
  hosts recusados; o `check_url` recusa um destino que não se lê, um esquema que a
  política não permite, um host recusado ou fora da lista de permitidos, e todas
  as grafias de um endereço bloqueado; o `check_ip` aplica as mesmas gamas a **um
  endereço já resolvido**, e é público porque é essa a metade que uma verificação
  de URL não consegue fazer. Treze testes e um doc test. Não tem cliente HTTP, nem
  DNS, nem runtime — de propósito, porque uma guarda que arrasta o `reqwest` atrás
  é uma guarda que o `seiva-mail` não pode usar, e o ponto da Decisão é uma guarda
  para todos os vectores em vez de quatro cópias dela.
  - **Um host na lista de permitidos mas numa gama bloqueada continua recusado.**
    O valor inteiro de uma guarda é não haver forma suportada de a desligar, e
    «permite lá este endereço interno» é como uma guarda passa a sugestão. Uma
    composição que tenha mesmo de chegar a um serviço interno fá-lo fora do
    caminho de saída da framework e assume essa decisão onde um leitor a vê.
    Preso por um teste.
  - **Uma regra de sufixo não é um sufixo de string.** O `.example.com` casa
    abaixo do nome e não com o nome em si, e **não** casa com `notexample.com` —
    que é o buraco que um `ends_with` pelado abre. Dois testes, um para cada
    metade.
  - **A lista de recusados é lida antes da de permitidos**, pelo que «tudo abaixo
    de `.example.com` excepto `internal.example.com`» são duas chamadas que dizem
    o que querem dizer.
- **`validate_egress`** — `crates/seiva-webhooks/src/delivery/egress.rs`, agora
  uma chamada fina ao `seiva-egress` que mapeia a recusa partilhada no erro deste
  motor, para que quem faz match no `EgressError` continue a fazê-lo. Os sete
  testes unitários dele não foram reescritos, que é o que faz deles a prova de que
  a mudança não alterou comportamento. A lista de gamas duplicada desapareceu, e o
  `url` deixou de ser dependência do `seiva-webhooks`: a guarda é dona do parsing,
  que é o ponto de haver uma guarda só. O comportamento é o mesmo de antes: só
  `https`, e nenhum host que seja `localhost` (incluindo o ponto final e
  `*.localhost`), nem um literal de IP numa gama de loopback, link-local (logo
  `169.254.169.254`), RFC 1918, não especificada ou unique-local de IPv6. Esses
  sete testes unitários incluem grafias alternativas de um IP bloqueado e um URL
  que esconde o host atrás de userinfo ou de uma porta.
- **Chamada antes de cada POST** — `crates/seiva-webhooks/src/delivery/engine.rs:616`;
  um destino bloqueado é um `Failed` permanente, não uma repetição.
- **Redireccionamentos recusados no caminho de produção** —
  `apps/webhook-delivery-service/src/lib.rs`: o `delivery_client_builder` constrói
  o cliente do emissor com `never_follow()`, porque a guarda verificou o URL
  registado e não para onde um `302` enviaria o POST assinado. Era
  `redirect(reqwest::redirect::Policy::none())` sobre um `reqwest::Client` simples
  até 2026-12-19, e o comentário do `ReqwestSender::new` mandava cada chamador
  escrever essa linha — ver a entrada dos chamadores, abaixo, para porque é que
  mandar não chegou.
- **Um redireccionamento é recusado, e provado em dois sítios (2026-12-19).** A
  entrada de 2026-12-16 registava que `redirect`, `302` e `307` apareciam **zero**
  vezes em todas as suites de teste do repositório — uma linha de configuração a
  segurar metade de uma guarda de SSRF, e apagá-la deixava a suite inteira verde.
  Agora: o `webhook-delivery-service/tests/guarded_sender.rs` segura o cliente
  sozinho (com um teste de controlo, para a afirmação não ser vazia: um cliente
  por omissão **segue** o mesmo `302`), e o `webhook-delivery-e2e` segura a cadeia
  inteira — subscritor, livro-razão, motor, aperto de mão TLS a sério — contra um
  endpoint que responde `302` a apontar para a única rota que dispara o sinal de
  «chegou um pedido correctamente assinado». A prova é o sinal nunca disparar, e
  nada fora do processo é contactado. Apagar a política do cliente do teste
  ponta-a-ponta avermelha esse teste, que é precisamente o que antes não
  acontecia.
- **O que o motor faz com um `3xx` está preso (2026-12-19).** É uma falha
  permanente: o `is_success` é `200..300` e o `is_retryable_status` é
  `408 | 425 | 429 | 5xx`, pelo que um redireccionamento — a resposta do próprio
  endpoint, e não uma aceitação — cai em `Failed` à primeira tentativa, com o
  estado registado no livro-razão e o disjuntor do endpoint fechado, pelo mesmo
  motivo que um `4xx` o deixa fechado: o endpoint respondeu. Esse comportamento
  estava certo e por exigir; a versão dele com um carácter trocado, `200..400`, é
  uma forma vulgar de escrever aquela linha e teria registado como entregue um
  POST que o endpoint nunca aceitou. Quatro sondas contra isto, e as quatro
  mordem: o `200..400`, um `3xx` metido no conjunto dos retentáveis, um `3xx`
  metido nas falhas do disjuntor, e a política apagada do cliente ponta-a-ponta.
- **Resolver-e-fixar (2026-12-19).** `crates/seiva-egress/src/resolve.rs`, atrás
  da feature `resolve`: o `HostResolver`, o porto que transforma um nome em
  endereços; o `check_url_resolved`, que corre o `check_url`, resolve o host
  **uma vez**, verifica **todos** os endereços que vieram e **devolve-os**; e o
  `SystemResolver`, um adaptador ao `tokio::net::lookup_host`. Dezoito testes, e
  onze sondas contra eles — as onze mordem, cada uma a matar entre um e três
  testes.
  - **Devolve os endereços porque a alternativa é uma janela.** Verificar a
    resposta e depois discar o nome outra vez pergunta ao DNS duas vezes, e entre
    as duas um TTL de um segundo servido por um nameserver do atacante responde
    `1.2.3.4` à verificação e `127.0.0.1` à ligação. O ataque tem nome — DNS
    rebinding — e a única correcção é deixar de perguntar duas vezes. O crate
    continua a não abrir socket nenhum: devolve `Vec<IpAddr>` e quem disca é o
    transporte dono da ligação.
  - **Um endereço mau recusa o nome inteiro.** Um nome que responde
    `93.184.216.34` e `127.0.0.1` é recusado por completo, **em qualquer das
    ordens** — dois testes, porque um ciclo que parasse no primeiro endereço
    aprovado aprovaria uma ordem e recusaria a outra, e um teste só nunca diria
    qual. Medido, não suposto: a sonda que verifica só o **primeiro** endereço
    mata o primeiro teste e deixa o segundo verde, e a sonda que verifica só o
    **último** mata o segundo e deixa o primeiro verde — cada metade do par apanha
    exactamente o que a outra deixa passar. Discar a metade alcançável diria ao
    atacante que a resposta foi filtrada, e daria ao chamador uma ligação a um
    host cujo operador está a dizer, em DNS, que ele está parcialmente dentro.
  - **Um lookup que não respondeu é `Unresolvable`, não `Blocked`.** Nada foi
    recusado e nada foi aprovado, e um chamador que decide se repete precisa
    disso em separado. Um nome que resolve para *nada* é `NoHost` — também não
    `Blocked`, pelo mesmo motivo. Nenhum dos dois falha em aberto: ambos recusam
    o envio.
  - **Um literal de IP não pergunta nada ao resolver**, e a política corre antes
    do resolver, pelo que um esquema recusado, um host na denylist e um host fora
    da allowlist custam zero lookups cada um — que é também a metade que não
    revela o destino a um resolver. Provado pelo `asked()` do duplo, que regista
    os nomes em vez de só os contar: o resolver é perguntado por `example.com`
    quando o chamador escreveu `EXAMPLE.COM`, porque o cliente vai discar o que o
    parser leu, não o que foi escrito.
  - **O build por omissão continua a ligar `url` e `thiserror`, e mais nada.**
    Medido: o `cargo tree -p seiva-egress -e normal` não mostra runtime nenhum. A
    `resolve` acrescenta o `async-trait` e o `tokio` com `net` e `rt`; a `testing`
    acrescenta o duplo `StaticResolver` por cima. Ambas desligadas por omissão,
    por isso todo o crate que hoje depende deste não liga nem uma nem outra.
    `async-trait` e não um `async fn` nativo porque o porto tem de continuar
    object-safe — uma raiz de composição liga `Arc<dyn HostResolver>` — e o MSRV
    medido deste workspace, 1.88, não tem `async fn` compatível com `dyn` em
    traits.
  - **A feature tem passo próprio no CI.** O `cargo test --workspace` compila o
    `tests/resolve.rs` e não corre **nada** dele: medido, 0 testes. O passo `Test
    (seiva-egress feature testing)` é o que faz os dezoito correrem, e fica no
    mesmo job das outras features opcionais, pelo que a contagem de checks do PR
    não muda.
  - **O `StaticResolver` vai no crate, atrás da `testing`.** Um produto que prova
    as decisões de egress dele — um nome que resolve para dentro, um nome que
    resolve para nada, um lookup que não respondeu — está a provar o
    comportamento *deste* crate, logo o duplo é deste crate e não vinte linhas que
    cada adoptante reescreve. Um nome que a tabela nunca recebeu responde
    `NotFound`, e não sucesso: um duplo que aprova o inesperado em silêncio é um
    duplo que esconde o teste que faltou escrever. Essa omissão é ela própria um
    teste.
- **O `check_host`, para um destino que não é um URL** (2026-12-19). Um relay
  SMTP, um servidor LDAP, uma cache: nenhum é um URL nem nunca foi, e ter o
  `check_url` como única porta é como um chamador acaba a escrever a verificação
  de host dele e a errar o `0x7f.0.0.1`. É **literalmente** a verificação que o
  `check_url` corre depois do esquema — uma função privada, chamada das duas — e
  um teste passa sete hosts pelas duas portas e exige que as respostas sejam
  iguais, porque um host recusado por uma e aceite pela outra é o bypass que ter
  duas entradas convida. Sete testes.
  - O host é lido pelo parser de hosts do WHATWG, pelo que `localhost`,
    `127.0.0.1`, `127.1`, `2130706433`, `0x7f.0.0.1`, `0177.0.0.1`, `[::1]` e
    `[::ffff:127.0.0.1]` são uma resposta só.
  - Um host com uma porta colada — `relay.example.com:587` — é `Unparseable`, e
    não um domínio com esse nome. Lido como domínio não casaria com regra nenhuma
    e passava, que é a versão silenciosa desta função estar errada.
  - Um host simples na allowlist mas numa gama bloqueada **continua recusado**,
    como em todo o resto do crate. O host de um relay é precisamente onde alguém
    iria buscar uma excepção.
- **Gamas de endereços nas listas** (2026-12-19). O `Cidr` — uma rede e um
  prefixo — entra na lista de permissão e na de recusa ao lado das regras de
  host, que é a entrada que a Decisão nomeia quando diz «hosts/**gamas**».
  Dezasseis testes só ao tipo, nove à política, cinco ao caminho resolvido, e
  quinze sondas contra eles; as quinze mordem.
  - **Uma regra julga a identidade de que trata.** Uma regra de host julga o
    host como está escrito; uma gama julga um endereço. Logo uma gama chega ao
    `check_ip` onde uma regra de host não chega, e uma regra de host chega ao
    `check_url` onde uma gama só chega quando o host *é* um literal de endereço.
  - **O `check_ip` passa a ler as listas, e até aqui não lia nenhuma.** Era um
    buraco com o nome de um crate em cima: o `seiva-mail-dns` não chama mais
    nada senão o `check_ip`, por isso a lista de recusa de uma implantação não
    chegava ao caminho do correio de todo. Está afirmado e não descrito — um
    teste recusa o `93.184.216.34` por host e por gama, e mostra a regra de host
    a responder `Ok` a esse endereço já *resolvido* enquanto a gama responde
    `Denied`. Uma regra de host casa o host como está escrito, e um endereço
    resolvido nunca foi escrito em lado nenhum; essa assimetria é a razão inteira
    desta fatia.
  - **A lista de permissão satisfaz-se uma vez, na porta que consegue julgar o
    destino.** Perguntá-la duas vezes era a regressão que esta fatia podia ter
    causado e não causou: uma política estreitada a `.example.com` passaria a
    recusar todos os endereços atrás de `hooks.example.com`, porque um endereço
    não é um nome de host. Logo uma lista de permissão feita de regras de host
    cala-se na porta dos endereços, e uma feita de gamas cala-se sobre um nome.
    Onde uma política leva as **duas** espécies, as duas são perguntadas — a
    decisão do dono foi «satisfaz-se uma vez, pelo host OU pelo endereço, para
    não partir as listas por nome que já existem», e exigir ambas é a leitura
    conservadora dela, porque uma lista de gamas que qualquer nome permitido
    contorna é uma guarda com um buraco. Duas sondas para os dois sentidos, a
    matar quatro testes e três.
  - **Uma gama malformada não consegue entrar numa política.** O `deny_cidr`
    recebe um `Cidr` e não uma string, por isso o construtor continua infalível
    e encadeável e há um só parser, testado à parte. Ele recusa em vez de
    normalizar: **bits de host postos** (`203.0.113.5/24`), porque mascarar é a
    direcção segura numa lista de recusa e alarga a entrada numa de
    **permissão**, e um erro de escrita que alarga uma lista de permissão é o
    buraco que este crate existe para não ter; uma **rede IPv4-mapeada**
    (`::ffff:10.0.0.0/104`), que não casaria com nada, e uma regra que nunca
    pode casar é um buraco com cara de guarda; e um prefixo que não seja decimal
    simples, porque o `u8::from_str` aceita `+8` e uma guarda não deve. Os
    espaços não são aparados, porque aparar transforma um erro de escrita numa
    regra que ninguém quis escrever. Um endereço sozinho é uma rota de máquina,
    por isso `203.0.113.5` recusa exactamente um endereço.
  - **A grafia mapeada é uma só resposta, nos dois sentidos.** `::ffff:10.0.0.5`
    está dentro de `10.0.0.0/8` — o mesmo desembrulhar que as gamas fixas já
    fazem, e sem ele uma grafia contorna todas as entradas IPv4. Uma gama IPv6
    **não** contém o endereço IPv4 com que os seus últimos quatro bytes se
    parecem, porque uma comparação entre famílias não quer dizer nada; a
    implementação tentadora, comparar os dezasseis bytes, diz que sim ali. A
    sonda que tira o desembrulhar mata dois testes e a que compara entre famílias
    mata um.
  - **Não custou dependência, linha de lockfile nem passo de CI.** A aritmética
    é `std::net` e uma partição de string — a escolha do dono contra o `ipnet`,
    tomada para manter a construção por omissão em `url` mais `thiserror`, que é
    o que o manifesto deste crate afirma e o `cargo tree` prova. O ficheiro de
    testes novo não está atrás de feature, por isso o `cargo test --workspace`
    corre-o: medido, 1396 testes passaram a 1423.
  - **As gamas de documentação estão bloqueadas, o que as torna inúteis como «um
    endereço público» num teste.** Os `192.0.2.0/24`, `198.51.100.0/24` e
    `203.0.113.0/24` do RFC 5737 são os endereços que a documentação deve usar,
    e o `Ipv4Addr::is_documentation` cobre os três, por isso esta guarda
    recusa-os. O primeiro rascunho destes testes foi buscar o `203.0.113.0/24`
    como «uma gama pública» e cinco deles falharam com `Blocked` antes de
    consultarem lista nenhuma. É agora um teste próprio, porque o outro sentido
    do mesmo erro é silencioso: um teste escrito para afirmar uma *recusa*
    contra `203.0.113.5` passa pela razão errada para sempre.
  - **Uma das quinze sondas não mordeu à primeira, e o errado era o teste.** O
    teste da ordem das duas listas recusava um endereço *dentro* da gama
    permitida, por isso trocá-las continuava a responder `Denied` e o teste não
    conseguia ver a ordem de todo. A ordem só é observável onde as duas listas
    recusam — recusado, e fora da lista de permissão — e o teste do lado dos
    hosts já carregava esse caso desde que foi escrito. Acrescentado, e a sonda
    morde.

- **A ligação fixada (2026-12-19).** O `seiva-egress` passa a levar o próprio
  cliente, atrás de uma feature `client`. O `GuardedResolver` implementa o
  `reqwest::dns::Resolve`, pelo que a resolução que a guarda aprova **é** a
  resolução que a ligação usa — a janela de rebinding que o Contexto descreve
  fecha porque passa a haver uma só consulta. O `GuardedClient` só entrega um
  `RequestBuilder` depois do `check_url`, e o construtor liga o resolvedor,
  desliga os redireccionamentos e põe 5 s de ligação e 10 s de leitura. O
  `check_host_resolved` foi extraído do `check_url_resolved` para uma regra ter
  uma implementação, e o braço de domínio do `check_url_resolved` passa a
  chamá-lo. O `reqwest::Client` de dentro não é entregue de propósito: não há
  porta de fuga à mão.
- **Porque são duas portas e não uma.** A um `dns_resolver` nosso nunca se
  pergunta por um endereço literal. Isto é medido, não suposto: um
  `reqwest::Client` cru apontado a `http://127.0.0.1:1/` nunca consulta o
  resolvedor, porque o conector constrói o endereço directamente. Uma guarda que
  vivesse só no resolvedor deixava passar `http://169.254.169.254/` enquanto
  recusava o nome que aponta para lá. Por isso o `GuardedClient::request` corre o
  `check_url` primeiro e o resolvedor corre o `check_host` e depois o
  `check_host_resolved`: a porta de entrada é o que recusa um literal, o
  resolvedor é o que recusa um nome.
- **Dez testes e nenhum socket.** O `tests/client.rs` não abre ligação nenhuma. O
  duplo responde **sem endereços**, por isso a guarda recusa com `NoHost` antes de
  o `reqwest` mandar um pacote, e a recusa lê-se na cadeia de `source()` do erro e
  não na mensagem de fora, que diz sempre «error sending request». O único teste
  que liga é a medição acima, contra um cliente cru no porto 1 do loopback — uma
  ligação recusada, não um servidor.
- **O que custa à árvore.** O `reqwest` é opcional, `default-features = false`,
  `rustls-tls`, escrito exactamente como nos quatro crates que já o levam. Com a
  feature desligada, o `cargo tree -p seiva-egress -e normal` continua a ser
  `thiserror` e `url`. Os nove lockfiles que levam o `seiva-egress` continuam a
  passar o `cargo metadata --locked --offline`, e só o da raiz mudou sequer: uma
  aresta, **zero pacotes novos** — contra a previsão, escrita antes de medir, de
  que o `seiva-mail-dns` e o `seiva-mail-smtp` puxariam a árvore inteira do
  reqwest.
- **Nenhum check de CI novo.** O passo que já existia do `seiva-egress` passou a
  `--features testing,client` em vez de virar um segundo job, pelo que a contagem
  de checks do PR não mexeu. É preciso pela mesma razão que a feature `resolve`
  precisava: o `cargo test --workspace` compila o `tests/client.rs` para fora e
  dá uma suite verde que não correu **nada** dele.
- **Três linhas que nada aqui consegue observar — e o que se fez em vez disso.**
  Apagar o `redirect(Policy::none())`, o `connect_timeout` ou o `read_timeout` do
  construtor deixava a suite toda verde. É **o defeito que este próprio ADR
  regista**, o que o remetente de webhooks tinha, reproduzido dentro do crate que
  existe para o evitar. Não se fecha como aquele se fechou. Aquela correcção foi
  um servidor `302` local mais um controlo a provar que um cliente por omissão o
  segue; esta guarda recusa **todos os endereços em que um servidor local podia
  escutar**, que é precisamente o seu objectivo, por isso o cenário nem se chega a
  construir aqui. A afirmação de comportamento pertence a um consumidor que
  alcance um servidor, e este cliente ainda não tem consumidor. Por isso as três
  linhas ficam afirmadas por **leitura do código** — a resposta que o repositório
  já dá a uma linha que ninguém observa, como o `seiva-cli` afirma a ordem das
  suas próprias verificações de arranque lendo o `main.rs`. Ser exacto quanto ao
  que isso compra: prova que a linha está escrita, não que o `reqwest` a honra.
  Estritamente mais do que verde-ao-apagar, estritamente menos do que uma ida e
  volta, e o que falta é da fatia dos redireccionamentos.
- **Doze sondas, doze mordem.** Tirar o `.dns_resolver(...)` mata duas. Saltar o
  `check_url` no `request` mata duas; saltar o `check_host` no resolvedor mata
  duas; devolver os endereços do resolvedor sem verificar mata quatro; aprovar uma
  resposta vazia mata três; verificar só o primeiro endereço, ou só o último, mata
  três cada; inventar o porto 443 em vez de deixar 0 mata uma; e cada uma das três
  afirmações sobre o código mata uma. Duas das corridas de sondas estiveram erradas
  antes de estarem certas: o primeiro classificador leu o `error: test failed` do
  próprio `cargo test` como falha de compilação, e o primeiro reescritor truncava o
  ficheiro antes de o ler, pelo que sondava um código vazio. Ambos deram um
  resultado plausível e nenhum deu o verdadeiro.

- **O ciclo de redireccionamentos (2026-12-19).** O `reqwest` não segue
  redireccionamento nenhum; o cliente conduz a cadeia no `src/redirect.rs` e corre
  o `check_url` sobre cada salto antes de o discar, pelo que o host do salto *n*
  passa pela mesma porta por onde o primeiro URL passou e a discagem fixada por
  baixo re-resolve-o. Um salto que a política recuse é `SendError::Hop` e **leva o
  destino**, porque uma cadeia a esticar-se para o `169.254.169.254` é a única
  coisa daquele enum que um operador tem mesmo de conseguir ver. O tecto é três
  por omissão — um `http` para `https`, um host para o seu nome canónico, um
  caminho para a forma com barra final — e um tecto de zero recusa todos.
- **O ciclo é testável porque a troca é um parâmetro.** É a lição da fatia
  anterior aplicada em vez de repetida. Um ciclo escrito directamente sobre o
  `reqwest::Client::execute` seria inafirmável aqui pela mesma razão que a linha
  do `redirect` foi: a guarda recusa todos os endereços em que um servidor local
  de teste podia escutar. Por isso o `follow` recebe a troca como argumento. No
  cliente é o `Client::execute`; nos testes é um closure que responde a partir de
  um guião de `302` fabricados e nunca abre um socket. Vinte e um testes
  unitários, zero rede, e o tecto, a re-validação, a retirada de credenciais e a
  regra do método ficam provados por **comportamento** e não por leitura do
  código. O `reqwest::Response` é `From` de um `http::Response`, que é o que o
  torna possível; o `http` é dependência de desenvolvimento e não acrescenta
  pacote nenhum, porque o `reqwest` já o leva.
- **Um `302` a um `POST` é recusado.** O `next_method` segue o `307` e o `308`
  como estão e recusa o `301`, o `302` e o `303` para qualquer método que não seja
  `GET` ou `HEAD`. A alternativa — a do RFC e a do `reqwest` — transforma o `POST`
  num `GET` e deita o corpo fora, o que, para o único chamador para quem este
  cliente existe, significa entregar um pedido vazio onde ia uma carga assinada, e
  reportar sucesso. É o comportamento automático que este ciclo veio substituir,
  por isso reimplementá-lo à mão seria a fatia toda para nada.
- **As credenciais param na origem.** O `Authorization`, o `Cookie` e o
  `Proxy-Authorization` caem em qualquer salto que mude de esquema, host ou porto;
  um cabeçalho que não seja credencial sobrevive. O `https://example.com` e o
  `https://example.com:443` são uma origem, e um `http` para `https` no mesmo host
  **não** é — a leitura mais apertada, e a decisão do dono. O esquema, o host e o
  porto têm cada um o seu teste, que falha quando só essa comparação é apagada; os
  dois primeiros desses testes existem porque as sondas descobriram que a
  comparação do porto estava calada a carregar o peso do esquema.
- **O `Url::join` não recusa quase nada, e isso fica escrito.** Um `Location` de
  `ht!tp://[not a url` não tem esquema válido, por isso é lido como **referência
  relativa** e percent-encoded sobre a origem actual — não é erro, é um pedido a um
  caminho estranho num host que a política já permitia, e passa pelo `check_url`
  como qualquer outro salto. Medido enquanto um teste que supunha o contrário
  falhava. O `SendError::BadLocation` cobre os dois casos que são mesmo erros: um
  `Location` que não é texto, e um que é absoluto e não se consegue ler.
- **Um `300` e um `304` não são saltos.** O `is_redirect` admite exactamente o
  `301`, o `302`, o `303`, o `307` e o `308`. O `300 Multiple Choices` não nomeia
  destino único e o `304 Not Modified` é uma resposta sobre uma cópia em cache;
  seguir qualquer um deles seria inventar um salto. Um `3xx` sem `Location` é
  igualmente a resposta do servidor e é devolvido como está.
- **A saída não protegida desapareceu.** O `request` devolvia o `RequestBuilder`
  do próprio `reqwest`, e o `.send()` nesse era uma troca única por validar — o
  caminho que este ADR diz que a framework não tem. Passa a devolver um
  `GuardedRequest`, que não tem terminal do `reqwest` nenhum, pelo que a única
  forma de mandar o que ele leva é pelo ciclo. Decisão do dono, e uma mudança de
  API que nada em produção paga porque nada recebe ainda este cliente.
- **Dezasseis sondas, dezasseis mordem** — quinze por comportamento. Não
  re-validar um salto mata duas; um tecto que nunca é atingido mata duas e um
  tecto errado por um mata duas; não avançar a contagem de saltos mata uma;
  encaminhar as credenciais mata quatro; tirar o esquema, o host ou o porto da
  comparação de origem mata uma cada; reescrever um `303` em `GET` mata uma e
  reescrever um `307` mata uma; admitir todos os `3xx` mata uma; aceitar só
  `Location` absolutos mata duas; transformar um `3xx` sem `Location` em erro mata
  uma; retirar só o `Authorization` mata uma e retirar todos os cabeçalhos mata
  uma; ler um `Location` não-texto à força mata uma.
- **O único ramo que nenhum teste aqui prova, e a troca por detrás.** Um salto que
  chegue para um corpo que não se consegue repetir é
  `SendError::BodyNotReplayable`. Fazer o `Request::try_clone` responder `None`
  exige um corpo em stream, que exige a feature `stream` do `reqwest` — e essa
  feature, medida, acrescenta o `wasm-streams` aos nove lockfiles que levam este
  crate: um pacote que nunca é compilado em nenhum alvo que esta framework
  entregue, puxado para provar um `ok_or`. A troca foi recusada e a linha fica
  afirmada por leitura do código, com a mesma ressalva das três linhas de
  configuração abaixo. A experiência e o seu custo ficam registados para o leitor
  seguinte não a repetir às cegas.

- **O disjuntor por destino (2026-12-19).** O `with_breaker(BreakerConfig)` no
  construtor do cliente dá a cada origem o seu `CircuitBreaker` do
  `seiva-resilience` (ADR 0033), partilhado por todos os clones do cliente e
  criado à primeira vez que a origem aparece. Desligado se não for pedido: um
  crate de guarda de que todos os outros dependem não põe um `Mutex` no caminho
  quente de quem não o quis. **Cada salto pergunta ao disjuntor do seu próprio
  destino** — uma cadeia não pode chegar a um host avariado pela porta das
  traseiras, nem debitar as falhas ao primeiro host dela.
- **Os dois disjuntores em série não são um a contar duas vezes.** O disjuntor
  por destino do motor de webhooks fica exactamente onde está (decisão do dono), e
  os dois medem coisas diferentes. O do motor pergunta «este subscritor está
  saudável», e conta um `429` e um `5xx` como doença. Este pergunta «este destino
  chega sequer a responder», e conta só um pedido que **não produziu resposta**:
  uma ligação que não abre, um handshake que falha, uma consulta que não responde,
  uma temporização. Um `500` é **sucesso** aqui.
  Esta separação é propriedade da **ligação** e não uma regra que alguém tem de
  decorar: o disjuntor embrulha a troca, e o `reqwest` devolve `Ok(Response)` para
  todo o estado que conseguiu ler, pelo que um `5xx` não chega ao disjuntor como
  falha sem código a ir procurá-lo. Dez `500` seguidos deixam o disjuntor
  `Closed`, e há um teste que o diz.
- **Uma noção de destino, numa função só.** O `src/origin.rs` leva o `origin` e o
  `same_origin`, e tanto a fronteira das credenciais como a chave do disjuntor o
  chamam. A decisão dizia «por host»; indexar pelo host sozinho dava ao crate duas
  definições de destino, por isso o dono mudou-a para a origem. Um URL sem host
  não é a mesma origem que nada, **nem sequer que outro URL sem host** — mais
  apertado do que comparar dois `None` e achá-los iguais, e é o lado seguro para
  uma pergunta que só se faz para decidir se uma credencial pode viajar.
- **Um host proibido não abre disjuntor, e que isso se distingue foi medido.** A
  recusa do `GuardedResolver` sai pelo conector do `reqwest` como um
  `reqwest::Error`, que um disjuntor a embrulhar a troca contaria como o destino a
  falhar. Não é: um host cujo nome resolve para uma gama bloqueada está
  **proibido, não avariado**, e deixá-lo disparar o próprio disjuntor trocaria o
  `Blocked` — a razão de que um operador precisa — por «o disjuntor está aberto»
  ao fim de algumas tentativas, e faria do estado do disjuntor uma mistura de dois
  factos diferentes. O `EgressError` tipado sobrevive na cadeia de `source()` do
  erro, por isso o `is_policy_refusal` encontra-o por **downcast** e o ciclo
  reporta a recusa como sucesso do disjuntor. As duas metades têm teste: um que
  falha se o erro tipado deixar de sobreviver à cadeia, e outro que corre cinco
  tentativas com um tecto de uma e afirma que todas continuam a levar o `Blocked`.
- **O `SendError::BreakerOpen` está à parte do `SendError::Send`.** «Não tentámos»
  tem de se ler diferente de «tentámos e a ligação falhou», porque voltar a tentar
  contra um disjuntor aberto é precisamente o que o disjuntor existe para evitar.
  Leva a origem.
- **Sete testes para o disjuntor, e oito sondas, oito mordem.** Tirar o porto da
  origem mata seis e tirar o esquema mata cinco; não preencher o porto por omissão
  mata três; fazer de dois URL sem host uma origem mata uma; construir um
  disjuntor novo a cada chamada em vez de guardar o mapa mata três; contar a
  recusa da guarda como falha mata uma; reportar um disjuntor aberto como erro de
  transporte mata três; ignorar os disjuntores de todo mata três.

- **O `permit_blocked_cidr` (2026-12-19), e o que ele de propósito não consegue
  fazer.** A guarda era absoluta: três testes do `tests/policy.rs` afirmam que
  pôr um endereço bloqueado na allowlist não lhe chega, e **os três continuam a
  passar** — pôr na allowlist continua a não desbloquear, porque estreitar e
  permitir são verbos diferentes. O que mudou é que passa a haver um verbo para
  permitir, escrito de forma a não se confundir com estreitar numa revisão de
  código. É lido em **último** lugar e só contra o bloqueio interno:
  - uma denylist continua a ganhar, pelo que uma instalação pode permitir o
    `10.0.0.0/8` e recusar o `10.0.0.5`;
  - uma allowlist continua a estreitar, pelo que uma gama permitida que não esteja
    permitida na allowlist é `NotAllowed`;
  - o **nome** `localhost` continua recusado por muito que do `127.0.0.0/8` se
    permita, porque é recusado antes de existir endereço nenhum.

  Seis testes, e cinco sondas, cinco mordem: ler a permissão antes da denylist
  mata duas, deixá-la alargar uma allowlist mata uma, ignorá-la mata cinco, tratar
  qualquer permissão como permitindo tudo mata uma, e deixá-la chegar ao nome
  `localhost` mata uma.
- **Porque teve de existir para os chamadores sequer acontecerem.** Os testes
  ponta-a-ponta dos webhooks conduzem um servidor HTTPS local apontando um nome a
  `127.0.0.1`, que esta guarda recusa — e bem. Sem uma permissão explícita, as
  únicas formas de injectar o cliente protegido no emissor eram deixar os testes
  ponta-a-ponta a exercitar um cliente que a produção não usa, ou não ter
  cobertura ponta-a-ponta nenhuma do caminho protegido. As duas são o modo de
  falha que este ADR não se cansa de registar. A permissão obriga o teste a dizer
  em voz alta que endereço está a alcançar, na política, onde um revisor o vê.

- **Os chamadores: o emissor de webhooks envia pelo cliente protegido
  (2026-12-19).** O `ReqwestSender::new` passa a receber um `GuardedClient` e
  deixa de aceitar um `reqwest::Client`, nos dois adaptadores que implementam o
  `HttpSender` contra rede a sério — o `apps/webhook-delivery-service/src/lib.rs`
  (a raiz de composição de produção) e o `apps/webhook-delivery-e2e/src/lib.rs`
  (a cópia do ponta-a-ponta, que existe para essa suite não arrastar o DORM e um
  cliente de Postgres). O `delivery_http_client` devolve o cliente protegido sobre
  o `EgressPolicy::https_only()` e o `SystemResolver`; o
  `delivery_http_client_with(policy, resolver)` é a costura que um deployment em
  rede privada e as duas suites de teste usam; o `delivery_client_builder` é o
  mesmo a meio de construir, para o `never_follow()` ser decidido num sítio só.
  É esta a entrada que o ponto «ninguém injecta o cliente», mais abaixo,
  contradizia.

  O que mudou na guarda para isto ser possível, e porque é que cada mudança não é
  a óbvia:
  - **`Redirects::Never`, e não `max_redirects(0)`.** O livro-razão da entrega
    regista o que o endpoint respondeu, e um `302` ali é um achado sobre o qual um
    inquilino pode agir: o motor lê um `3xx` como `Failed` permanente e escreve o
    estado. O ciclo de redireccionamentos fundido uma fatia antes transforma um
    `302` sobre um POST em `SendError::MethodWouldChange`, que o contrato do
    `HttpSender` faz uma avaria de **transporte** — pôr o emissor no ciclo como
    ele estava teria transformado «o teu endpoint redirecciona, registado, falhou»
    em «repetido cinco vezes, disjuntor aberto, estado nenhum no livro-razão». Um
    tecto de zero não resolvia: responde `TooManyRedirects` e deita o estado fora
    na mesma. Dois trabalhos diferentes, logo duas grafias — o `max_redirects(n)`
    segue e limita, o `never_follow()` devolve o `3xx`. Nada do que estava fundido
    mudou de comportamento; o `UpTo(0)` continua a recusar, e o teste que os
    distingue é o `never_follow_does_not_vet_a_location_it_will_not_dial`.
  - **`add_root_certificate`, e nenhum `danger_accept_invalid_certs`.** As duas
    suites serviam o seu receptor sob um certificado auto-assinado e agarravam o
    interruptor do reqwest; o certificado estava-lhes na mão desde sempre. O
    construtor passa a receber uma raiz, a verificação fica **ligada**, e o
    interruptor não é oferecido nem vai ser: uma guarda cuja verificação de TLS um
    chamador consegue desligar é uma guarda por onde um atacante no caminho passa.
    Apagar o ciclo que instala as raízes avermelha a suite ponta-a-ponta.
  - **O `.resolve()` do `reqwest` teria contornado a guarda.** As duas suites
    usavam-no para mandar `webhook.test` ao seu loopback. Uma sobreposição é
    consultada **à frente** do resolvedor configurado, por isso um cliente
    construído com uma nunca chega a perguntar ao `GuardedResolver` — a discagem
    fixada seria decoração e as duas suites ficariam verdes com a fatia inteira
    removida. Passam a ligar um `StaticResolver` pela guarda, e o construtor
    protegido não expõe `.resolve()`.
  - **O loopback exige uma permissão explícita, que é para isso que o
    `permit_blocked_cidr` serve.** As duas suites permitem exactamente
    `127.0.0.1/32`. É a válvula de escape fundida mais cedo neste ADR a ganhar o
    seu lugar precisamente onde foi defendida.

  A prova, no `apps/webhook-delivery-service/tests/guarded_sender.rs` (cinco
  testes) e nos dois testes ponta-a-ponta:
  - um `302` não é seguido e volta como a resposta, com o controlo de que um
    `reqwest::Client` por omissão **segue** o mesmo;
  - a política por omissão recusa `127.0.0.1`, `[::1]`, `10.0.0.5` e
    `169.254.169.254` nos dois esquemas antes de se enviar fosse o que fosse, com
    o controlo de que um destino `https` público continua permitido — logo a
    permissão de que o primeiro teste precisa está a fazer trabalho a sério;
  - **o buraco que esta fatia fecha**: um nome cujo lookup responde
    `169.254.169.254` é recusado na **discagem**, enquanto o `check_url` sobre
    esse mesmo nome — a verificação que o `validate_egress` corre, e a única que
    sabe correr — diz que sim. A recusa é identificada por **tipo** (o
    `EgressError` a sobreviver à cadeia de erros), não por mensagem, com o
    controlo de que um endereço que a política **permite** falha no socket. A
    primeira tentativa desse controlo usou `203.0.113.7` e a guarda recusou-o: o
    `is_blocked_v4` bloqueia as gamas de documentação, por isso a TEST-NET-1, 2 e
    3 estão todas indisponíveis para um controlo, e também está qualquer outro
    endereço a que um teste pudesse apontar sem sair da máquina.

  Mais uma afirmação, nos testes unitários do crate do serviço: os três nomes de
  cabeçalho do Standard Webhooks são nomes válidos para a rede, porque o adaptador
  escreve-os com `HeaderName::from_static`, que **entra em pânico** num nome com
  uma maiúscula — um pânico que aterraria num ciclo de worker e não num teste no
  dia em que uma dessas constantes for reescrita no `seiva-webhooks`. A metade
  companheira é que um *valor* de cabeçalho é falível e não um pânico, afirmado
  com um `\r\n` cru num `webhook-id`: injecção de cabeçalho, se alguma vez
  passasse.

  Seis sondas, seis mordem: o atalho `Never` no ciclo, o `never_follow()` no
  `delivery_client_builder`, o `never_follow()` no cliente do ponta-a-ponta, o
  ciclo das raízes no `build`, o `check_ip` dentro do `check_host_resolved` (esse
  avermelha só o teste do rebinding, que é o que é suposto ser sobre isso), e a
  falibilidade do `value`.

  Não convertido: o `ReqwestSender` embutido no
  `crates/seiva-data-dorm/tests/webhook_delivery_dorm.rs`. É um acessório dentro
  de um teste, não um caminho por onde passa tráfego de um inquilino, e convertê-lo
  acrescentaria o `seiva-egress/client` às dev-dependencies desse crate e ao seu
  lockfile sem ganhar propriedade nenhuma.

- **A cache de resolução de DNS (2026-12-20).**
  `crates/seiva-egress/src/cache.rs`, atrás da feature `resolve`: o
  `CachingResolver`, um decorador que recebe um `Arc<dyn HostResolver>` e **é**
  um, por isso o cliente protegido, o `check_url_resolved` nu e um caminho de
  mail a procurar um exchanger recebem-na todos da mesma maneira — por lha
  entregarem. Composta no cliente, a cache fica **dentro** da guarda (o
  resolvedor do próprio cliente embrulha-a), que é o que torna o ponto seguinte
  verdade. Onze testes; seis sondas, seis mordem.

  Quatro decisões do dono (2026-12-20), e cada uma foi a opção mais estreita:
  - **O TTL é a janela de rebinding, por isso não há TTL por omissão.** O
    `tokio::net::lookup_host`, e o `getaddrinfo` da libc por baixo, **deitam fora
    o TTL do próprio registo**: a resposta são endereços e mais nada. Medido, e é
    o facto de que o desenho todo depende — esta cache não pode honrar o TTL de
    quem publica, só impor um seu, e o comprimento desse é exactamente quanto
    tempo a primeira resposta de um nome hostil continua a ser discada. Por isso
    a cache está **desligada** se não for construída, como o `with_breaker`, e
    construí-la exige o número: `CachingResolver::new(inner, ttl)`. Quem a liga
    escolhe a janela de propósito em vez de a herdar. Um `ttl` de zero é
    passagem directa e não erro, que é a leitura honesta de «não guardar nada».
  - **Guardam-se os endereços, não o veredicto.** A política volta a correr sobre
    os endereços guardados em cada discagem — a meia dúzia de comparações de gama
    que a secção de Consequências orçamenta. Guardar o veredicto seria mais
    rápido e errado de forma invisível: uma gama acrescentada a uma lista de
    recusa, ou uma lista de permissão estreitada, continuaria a ser discada até a
    entrada envelhecer. O `the_verdict_is_not_cached_only_the_addresses` faz uma
    pergunta a uma cache, depois de um lookup, sob duas políticas, e recebe duas
    respostas. Esse teste não mata sonda nenhuma — não há linha para apagar,
    porque o `resolve` devolve `Vec<IpAddr>` e não há onde pôr um veredicto — por
    isso é uma vedação e não uma medição, e fica escrito como tal.
  - **Uma falha nunca é guardada.** Guardar negativas pouparia lookups contra um
    endpoint morto e transformaria um `SERVFAIL` de um segundo numa avaria de TTL
    inteiro para um destino que está saudável. Nada se escreve no caminho de
    erro, por isso a tentativa seguinte volta a perguntar.
  - **O mapa tem tecto e, cheio, deixa de inserir.** É indexado por nome de host,
    e numa plataforma multi-inquilino o conjunto de nomes é escolhido por quem
    regista webhooks. O `DEFAULT_MAX_NAMES` é 1024 e o `max_names` muda-o. Cheio,
    a cache continua a servir o que tem e resolve tudo o resto — e um nome que
    **já lá está** continua a ser refrescado, porque refrescar não é crescer.
    Essa excepção tem sonda própria: sem ela, uma cache que enchesse uma vez
    ficava fria para sempre justamente para os nomes que estava a segurar.

  Duas propriedades que só se aguentam por se guardar a resposta inteira: a regra
  «um endereço mau recusa o nome todo» sobrevive à cache
  (`every_address_survives_the_cache` — uma cache que guardasse o primeiro
  endereço devolveria a metade limpa de uma resposta hostil), e o `Debug` imprime
  quantos nomes segura e **não quais**, porque uma cache despejada numa linha de
  log imprimiria todos os destinos que a plataforma discou.

  Custo: o `seiva-resilience` passa da feature `client` para a `resolve`, porque
  a cache envelhece as entradas pelo `TimeSource` monótono desse crate — o
  relógio do ADR 0033 e não um segundo, que é também o que deixa o
  `ManualTimeSource` provar o TTL sem dormir. Medido: **zero linhas nos nove
  lockfiles**, e os nove continuam a resolver sob `--locked`.

### Por construir

- **Três dos quatro vectores continuam a construir a sua própria chamada de
  saída.** O emissor de webhooks é o que já não o faz, desde 2026-12-19. O
  `seiva-mail-smtp` abre a sua própria ligação ao relay e verifica o host só no
  arranque; o Web Push do `seiva-notifications` (0042) e o fetch do OIDC (0040)
  ainda não têm superfície de saída nenhuma, por isso ali não há onde injectar. O
  «não há caminho suportado para um cliente de saída desprotegido» da Decisão é
  verdade no caminho dos webhooks e é um objectivo, não um facto, para o resto.
- **O que cada vector consulta, e em que porta.** O `seiva-webhooks` chama o
  `check_url` antes de cada POST **e** envia pelo cliente protegido, por isso o
  endereço também é verificado. O
  `seiva-mail-dns` chama o `check_ip` em todos os endereços para que o exchanger
  de um destinatário resolve, e ali um endereço bloqueado é uma **recusa**,
  porque ali o DNS é do atacante (ADR 0041). O `seiva-mail-smtp` chama o
  `check_host` no relay configurado, no arranque, e **só avisa**, porque um relay
  que o próprio deployment escolheu não é um destino escolhido por um atacante —
  decisão do dono, e a assimetria entre os dois é o ponto e não uma incoerência. O
  Web Push do `seiva-notifications` (0042) e o fetch do OIDC (0040) não, porque
  nenhum tem ainda superfície de saída. O «não há caminho suportado para um
  cliente de saída desprotegido» da Decisão é uma propriedade de uma framework em
  que todos os caminhos passam pelo cliente, e o cliente é a fatia acima.

  (Este ponto dizia «ainda ninguém a injecta» até 2026-12-19, e já era falso
  quando foi escrito: o `seiva-mail-dns` foi fundido com o `check_ip` lá dentro. A
  frase que o tornou errado — «o primeiro não faz lookup de MX» — tinha sido
  verdade duas fatias antes e não foi relida. O ponto irmão, acima, dizia «ninguém
  injecta o cliente» até a fatia dos chamadores aterrar no mesmo dia, e esse era
  verdade quando foi escrito.)

O estado mantém-se **Aceite** (2026-12-19): o desenho é a direcção acordada, a
primitiva partilhada que a Decisão pede já existe como crate próprio, os dois
vectores com superfície de saída passam por ela, e a primitiva já sabe responder à
pergunta que um nome escondia, à pergunta para a qual um host simples precisava
de um URL inventado, e à pergunta que uma lista de recusa só sabia fazer sobre um
host que alguém tivesse escrito. O cliente à volta dela existe agora e liga pelo
endereço que a guarda aprovou, que é onde o veredicto resolvido deixou de ser uma
função que ninguém chama, e leva agora a cadeia pela mesma porta salto a salto, que
é a metade deste ADR a que um atacante chega com um cabeçalho `Location` e truque
de DNS nenhum. Os chamadores começaram: o emissor de entrega de webhooks recebe o
cliente protegido, por isso o único vector desta framework que faz POST para URLs
controlados por inquilinos passa a ligar pelo endereço que a guarda aprovou, e não
há forma de entregar a esse adaptador um cliente desprotegido porque o construtor
não o aceita. Todo o mecanismo que a Decisão nomeia existe agora — a política, as listas, o
veredicto de resolver-e-fixar, o cliente, o ciclo de redireccionamentos, o
disjuntor por destino e, desde 2026-12-20, a cache curta de resolução — e o
primeiro chamador recebe-os. O que falta não é mecanismo: são os três vectores
que ainda não têm chamada de saída própria para proteger, e uma cache que ninguém
liga, porque a decisão do dono é que ligá-la obriga a nomear a janela de
rebinding que abre.
