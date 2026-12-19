# ADR 0045 — Um cliente HTTP de saída guardado: protecção de egress / SSRF para webhooks, mail e OIDC

- Estado: Aceite (2026-12-19; o vector de egress dos webhooks está protegido e a primitiva partilhada já leva a política e as verificações; o cliente protegido não — ver «Estado da implementação»)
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
  esquemas permitidos (`https` por omissão), o máximo de redirects, e os timeouts. A
  política é injectada; o mecanismo é fixo.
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
  encaminhados por um redirect cross-origin.
- **Timeouts e circuit breaking.** Timeouts de connect e read limitam cada chamada
  (ADR 0012/0026 aplicado à direcção de saída); um **circuit breaker por host**
  (reusando `seiva-resilience`, ADR 0033) dispara um destino repetidamente falhado
  para que deixe de consumir workers, e recupera numa sonda half-open.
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

## Estado da implementação (medido a 2026-12-16, a corrigir a entrada de 2026-12-15)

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
  `apps/webhook-delivery-service/src/lib.rs:314` constrói o cliente do emissor com
  `redirect(reqwest::redirect::Policy::none())`, porque a guarda verificou o URL
  registado e não para onde um `302` enviaria o POST assinado. O comentário de
  `ReqwestSender::new` (`:66`) manda cada implementador fazer o mesmo.

- **Um redireccionamento é recusado, e provado em dois sítios (2026-12-19).** A
  entrada de 2026-12-16 registava que `redirect`, `302` e `307` apareciam **zero**
  vezes em todas as suites de teste do repositório — uma linha de configuração a
  segurar metade de uma guarda de SSRF, e apagá-la deixava a suite inteira verde.
  Agora: o `webhook-delivery-service/tests/no_redirects.rs` segura o cliente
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

### Por construir

- **O cliente protegido em si.** O `seiva-egress` é a política e as
  verificações; não há embrulho do `reqwest`, nem **resolver-e-fixar** na ligação,
  nem ciclo manual de redireccionamentos re-validados, nem disjuntor por host.
  Logo a metade de DNS da guarda continua aberta: o `check_url` vê o nome como
  está escrito, e um nome que resolva para uma gama bloqueada passa — e há um
  teste que o exige, para que a limitação seja facto medido e a fatia que a fecha
  tenha o que mudar. Até lá um chamador está tão seguro quanto os endereços que
  disca, e o único chamador que há disca sobre TLS e com os redireccionamentos
  desligados.
- **Gamas de endereços nas listas.** A Decisão diz «hosts/gamas»; as listas casam
  o host como está escrito, o que recusa um endereço sem recusar a gama dele mas
  não sabe escrever `10.0.0.0/8` como entrada. Ainda ninguém precisa — as gamas
  bloqueadas fixas já cobrem o espaço privado — e um parser de CIDR sem teste por
  trás é como uma guarda ganha um buraco.
- **Ainda ninguém a injecta.** O `seiva-webhooks` chama-a; o `seiva-mail` (0041),
  o Web Push do `seiva-notifications` (0042) e o fetch do OIDC (0040) não, porque
  o primeiro não faz lookup de MX e os outros não têm superfície de saída. O «não
  há caminho suportado para um cliente de saída desprotegido» da Decisão é uma
  propriedade de uma framework em que todos os caminhos passam pelo cliente, e o
  cliente é a fatia acima.
O estado mantém-se **Aceite** (2026-12-19): o desenho é a direcção acordada, a
primitiva partilhada que a Decisão pede já existe como crate próprio, e o único
vector com superfície de saída passa por ela. O que falta é o cliente à volta
dela — a ligação, o ciclo de redireccionamentos e o disjuntor — que é onde a
metade de DNS da guarda se fecha.
