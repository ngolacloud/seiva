# ADR 0039 — `seiva-scim`: provisioning de utilizadores e grupos SCIM 2.0

- Estado: Aceite (2026-12-19; construído em parte — ver «Estado da implementação»)
- Data: 2026-11-23
- Decisores: NgolaCloud
- Segue: ADR 0006 (identidade e autenticação), ADR 0009 (registo de admin por módulo)

## Contexto

Um cliente enterprise não cria utilizadores na tua plataforma à mão. O identity
provider dele — Okta, Entra ID, Google Workspace — é a fonte de verdade, e espera
*empurrar* o directório: provisionar um utilizador quando um empregado entra,
dar-lhe patch quando muda de equipa, e **desprovisioná-lo** no momento em que sai.
O protocolo para esse push é o **SCIM 2.0** (System for Cross-domain Identity
Management, RFC 7643/7644). Uma plataforma sem endpoint SCIM não pode ser vendida a
uma organização que corre automação centralizada de joiner/mover/leaver — regride
para administração manual de contas, que é precisamente o que o cliente paga para
evitar.

O delonix-meet já carrega isto: uma superfície SCIM a mapear o directório de um IdP
sobre as suas orgs/branches/seats. É mecanismo puro soldado ao directório do
produto. Toda a plataforma que integra enterprises precisa do mesmo CRUD de
`/Users` e `/Groups`, da mesma filtragem e paginação, do mesmo sync idempotente —
enquanto *aquilo a que um utilizador mapeia* (um seat, um branch, um papel) é
política de domínio. Divisão de upstreaming clássica.

As forças:

- **O IdP é quem escreve; nós somos o sumidouro.** O provisioning é um fluxo de
  entrada, com o servidor como autoridade: o IdP faz `POST`/`PATCH`, nós
  reconciliamos. O nosso store de identidade (ADR 0006) é o alvo; a camada SCIM é um
  adapter à frente dele, não um segundo directório.
- **Idempotente por `externalId`.** Um IdP faz retry. O mesmo utilizador empurrado
  duas vezes não pode criar duas contas. O `externalId` (a chave estável do IdP) é a
  âncora de idempotência: um create para um `externalId` conhecido é um
  no-op-ou-update, nunca um duplicado. O sync inteiro tem de ser **reconciliável** —
  voltar a correr converge.
- **O desprovisioning é uma operação de 1ª classe, não um `DELETE`.** Quem sai é
  desactivado/soft-deleted (`active: false`), preservando o histórico de auditoria e
  a integridade referencial, não hard-deleted por baixo dos dados que o referenciam.
  A flag `active` do IdP comanda o estado da conta.
- **Tenant-scoped e fail-closed.** Um token SCIM pertence a exactamente um tenant;
  cada operação de `/Users` e `/Groups` é scoped a esse tenant sem caminho fail-open
  (ADR 0019). Um IdP do tenant A nunca pode ler, dar patch ou desprovisionar o
  directório do tenant B.
- **Minimização de PII.** O directório carrega nomes, emails, números de empregado.
  Só os atributos que o produto mapeia são guardados; os atributos SCIM não mapeados
  não são acumulados em silêncio, e secrets/tokens nunca aterram nos logs.

## Decisão

Adicionar um novo membro do workspace **`seiva-scim`** — uma superfície de
provisioning SCIM 2.0, sem camada de dados, atrás de feature, a mapear sobre a
identidade/directório do ADR 0006.

- **`/Users` e `/Groups`** — os endpoints de recurso SCIM 2.0: `POST` (criar),
  `GET` (ler/por-id), `PUT` (substituir), **`PATCH`** (actualização parcial RFC
  7644, a operação em que os IdPs se apoiam) e `DELETE` (encaminhado para desactivar,
  não hard-delete). As respostas carregam o envelope SCIM `meta`/`schemas` e o
  emparelhamento `id`↔`externalId`.
- **Filtragem** — a query `filter` do SCIM (ex.: `userName eq "a@b.com"`,
  `externalId eq "..."`), parseada para um conjunto de atributos **limitado e em
  allowlist** e empurrada para o store como um lookup indexado — nunca uma expressão
  arbitrária contra a base de dados.
- **Paginação** — cursoramento `startIndex`/`count` com um tamanho de página limitado
  pelo servidor, para que um IdP a enumerar um directório grande não possa pedir uma
  varredura sem limite.
- **Bulk** — o endpoint SCIM `/Bulk` para operações em lote, cada entrada carregando
  a sua própria idempotência para que uma falha parcial seja por-entrada, não
  tudo-ou-nada.
- **Sync idempotente por `externalId`** — um port `DirectorySink` mapeia um recurso
  SCIM para o utilizador/grupo do produto via `externalId`: um mapeamento existente
  actualiza, um ausente cria, e um re-push converge. O port é a costura onde o produto
  declara o **mapeamento org↔directório** e quaisquer **atributos custom** (um seat,
  um branch, um claim de papel).
- **Desprovisioning** — `active: false` (via `PATCH` ou `DELETE`) desactiva a conta
  através do store de identidade, preservando a linha e o seu rasto de auditoria.
- **Auth e scope** — um bearer token emitido ao IdP (via ADR 0038 ou uma chave de
  provisioning) autentica cada pedido; o tenant do token dá scope a cada operação,
  fail-closed.

O `tokio` entra com `default-features = false`; o `DirectorySink` é um port com um
duplo em memória para testes e um adapter suportado por DORM atrás da feature
`dorm`. Os recursos provisionados registam-se como `AdminResource`s (ADR 0009) para
que um operador veja o directório sincronizado na consola.

## Alternativas consideradas

- **Uma API de provisioning à medida por produto.** Rejeitado: os IdPs falam SCIM,
  não o teu dialecto REST. Um endpoint não-SCIM significa que cada cliente enterprise
  escreve um conector custom — um bloqueador de vendas e um imposto de manutenção. O
  SCIM é o contrato de interop que os compradores já correm.
- **Hard-delete no `DELETE`.** Rejeitado: a linha de utilizador de quem sai é
  referenciada por reuniões, entradas de auditoria e registos de propriedade. A
  desactivação preserva a integridade e o histórico; um hard delete deixa dados
  órfãos e apaga o rasto de auditoria — o oposto do que um enterprise orientado a
  conformidade quer.
- **Confiar no `id` do IdP como chave.** Rejeitado: o nosso `id` e o do IdP são
  namespaces diferentes. O `externalId` é a chave estável do IdP *por desenho*;
  ancorar a idempotência nele é o que a spec pretende e o que faz o re-sync convergir.
- **Dobrar o SCIM dentro do `seiva-identity`.** Rejeitado: o `seiva-identity` é um
  verificador sem transporte (ADR 0006); o SCIM é uma superfície HTTP de
  provisioning de entrada com o seu próprio envelope de esquema, gramática de filtro e
  semântica de bulk. Um crate separado mantém o verificador network-free e deixa o
  provisioning evoluir independentemente.

## Consequências

- **Performance.** Os filtros compilam para lookups de atributos **indexados** sobre
  uma allowlist limitada (sem query arbitrária); a paginação é limitada pelo servidor;
  o `/Bulk` agrupa a importação inicial de um IdP. O crate não liga runtime e é
  zero-cost para uma plataforma que não oferece provisioning.
- **Segurança.** Cada pedido é autenticado pelo bearer token do IdP e
  **tenant-scoped fail-closed** (ADR 0019) — o provisioning cross-tenant é
  impossível; só os atributos mapeados são guardados (**minimização de PII**); os
  secrets nunca entram nos logs. Um IdP de um tenant não pode tocar no directório de
  outro.
- **Resiliência.** A idempotência por `externalId` significa que um push repetido ou
  reenviado nunca duplica uma conta; o sync inteiro é **reconciliável** — voltar a
  correr converge para o estado do IdP; o desprovisioning é uma desactivação
  reversível que preserva o histórico de auditoria e a integridade referencial.
- O delonix-meet deixa de manter uma superfície SCIM construída à mão e mantém apenas
  o seu **mapeamento org↔directório** (que atributo SCIM se torna um seat/branch/papel)
  como política no `DirectorySink`; toda a futura plataforma Seiva ganha automação de
  joiner/mover/leaver enterprise de borla.
- **Não** torna o Seiva um identity provider: o SCIM é o sumidouro *de entrada* que
  deixa um IdP externo ser dono do directório, complementando o fluxo de login OIDC
  (ADR 0040) no lado da autenticação.

## Estado da implementação (medido a 2026-12-16, a substituir a entrada de 2026-12-15)

**O modelo de recursos, o porto, o sync idempotente, o `PATCH` do RFC 7644, o
lado da leitura e os transportes do `/Users` e do `/Groups` estão construídos; a
listagem, e apagar um grupo, não podem ser.** O transporte vive atrás da feature opcional
`http`, por isso sem ela o crate continua a não ligar runtime nem transporte —
medido como zero arestas de `axum`/`hyper`/`tokio` no `cargo tree -e normal`,
contra seis com a feature ligada, que é o «zero-cost para uma plataforma que não
oferece aprovisionamento» das Consequências cumprido em vez de afirmado. O crate
`crates/seiva-scim` é membro do workspace, sem camada de dados e sem transporte,
com sessenta e cinco testes. A
entrada de 2026-12-15 dizia que nada estava construído, e estava certa na altura;
a primeira entrada de 2026-12-16 contava o `PATCH` entre o que faltava, e esteve
certa até à fatia abaixo.

### Construído

- **Corrigido a 2026-12-19: as extensões passam mesmo a viajar.** Esta secção
  afirmava que «o `extensions` viaja num empurrão de recurso inteiro» e **não
  viajava**. O `ScimUser::extensions` era um campo vulgar, pelo que uma extensão
  — que o SCIM põe ao *nível de topo*, indexada pelo URN do esquema dela (RFC
  7643 §3), tal como todos os tenants do Entra ID enviam o
  `urn:ietf:params:scim:schemas:extension:enterprise:2.0:User` — não casava com
  campo nenhum e o serde deitava-a fora **sem dizer nada**. O `department` e o
  `employeeNumber` chegavam e desapareciam, e o `DirectorySink` que este ADR
  descreve como quem decide o que o produto faz com eles nunca os via. Medido,
  não inferido: analisar o corpo do próprio Entra devolvia `extensions = {}`.
  - O campo passa a `#[serde(flatten)]`, com **só os membros indexados por URN a
    serem recolhidos**. Achatar e mais nada levaria todos os membros de topo não
    reconhecidos, e o `tenant` é o que faz disso propriedade de segurança e não
    arrumação: o `ScimUser::tenant` é `#[serde(skip)]` precisamente para um corpo
    não poder nomear o tenant dele (ADR 0019), e um achatamento pelado punha o
    `"tenant": "other"` do corpo de volta no recurso sob uma chave que um
    adaptador bem pode mapear para uma coluna — ecoada a quem chamou, guardada no
    directório. Um membro indexado por URN não pode colidir com um atributo do
    núcleo, que é precisamente por isso que o RFC 7643 indexa as extensões assim.
  - Um membro sem URN é **deitado fora, não recusado**, tal como um membro não
    reconhecido já era deitado fora. A propriedade do ADR 0019 é que um corpo que
    nomeia o tenant dele é *estruturalmente ignorado* — nada para comparar, nada
    para errar — e um `400` trocava isso por uma regra que alguém tem de
    lembrar-se de manter. Um atributo do núcleo mal escrito continua, portanto,
    ignorado em vez de reportado; torná-lo um `400` que o nomeia é um aperto que
    **o dono pode pedir**.
  - Três testes sobre o router verdadeiro: a extensão chega inteira ao sink e sai
    ao nível de topo sob o URN dela (e nunca sob uma chave chamada `extensions`,
    que o SCIM não define); o `tenant`, uma gralha e um `returnUrl` (que
    *contém* `urn` e não é um) não são recolhidos enquanto um membro com URN ao
    lado deles é; e um `PUT` **substitui** as extensões em vez de
    as fundir, pelo que um department que o corpo novo deixa de fora desaparece
    mesmo.
- **`ScimUser` / `ScimGroup` / `ScimMember`** — o modelo de recursos com o
  invólucro `schemas` e `meta`. O id interno é **derivado** do `externalId` do
  fornecedor e não é campo: não há `id` no fio para um fornecedor forjar, e um
  recurso desserializado de um pedido não pode trazer um id velho. Um teste
  afirma que a forma serializada não tem nem `id` nem `tenant`.
- **Sem tabela de mapeamento.** A derivação reusa o `seiva_ports::external_id`,
  o FNV-1a determinista que o carregador de seeds já usava — o mesmo
  `externalId` dá o mesmo id em cada pod e em cada corrida, pelo que não há linha
  `scim_external_ids` para perder nem para divergir. Essa função mudou do
  `seiva::seed` para o `seiva-ports` por causa disto, e o
  `seiva::seed::external_id` passa a reexportação: um satélite não deve depender
  do crate fachada (ADR 0056).
- **`DirectorySink`** — a costura onde o produto mapeia um recurso no seu próprio
  utilizador ou grupo. O porto deixa escritas três obrigações de um adaptador:
  chavear pelo id derivado, reportar `Unchanged` com honestidade, e desactivar em
  vez de apagar.
- **`Provisioner`** — o sync idempotente. Treze empurrões de um utilizador
  inalterado dão **uma** escrita e uma linha, que é a propriedade de que um sync
  horário de directório depende. Desprovisionar põe `active: false` e mantém a
  linha; um segundo desprovisionamento reporta `Unchanged`.
- **Âmbito de tenant fail-closed.** O tenant é fixado na construção a partir do
  token de provisionamento. Um recurso que reclame outro tenant é **recusado**,
  não re-âmbito (ADR 0019), e um que não reclame nenhum herda o do token. Duas
  organizações a provisionar a mesma pessoa obtêm o mesmo id derivado em dois
  directórios separados.
- **`InMemoryDirectorySink`** atrás da feature `testing`, a honrar as três
  obrigações do porto para que um teste sobre ele signifique alguma coisa.
- **`PATCH` do RFC 7644 §3.5.2** — o `PatchOp`, o analisador de caminhos e o
  `Provisioner::patch_user` / `patch_group`. Os corpos que os testes aplicam são
  os que o Entra ID e o Okta põem no fio, a cadeia `"True"` em vez de booleano
  incluída: uma implementação que só aceite SCIM bem formado não aceita nada.
  Quatro propriedades que sustenta, cada uma com o seu teste próprio, porque uma
  sonda que desligasse qualquer delas deixava o resto da suite verde:
    - **Tudo-ou-nada.** As operações aplicam-se a uma cópia e só se escrevem de
      volta depois de todas terem passado. Um fornecedor que mande quatro
      operações e seja recusado na terceira não pode encontrar as duas primeiras
      aplicadas: o RFC 7644 diz que um `PATCH` falhado deixa o recurso como
      estava, e um patch meio-aplicado é uma deriva que nenhum dos lados vê.
    - **Nada é ignorado.** Todo o caminho não suportado, todo o operador de
      filtro fora do `eq` e toda a operação sobre `id` ou `externalId` volta como
      erro com um `scimType` do SCIM. Um `200` sem nada aplicado deixa o
      fornecedor convencido de que o directório coincide.
    - **Convergir duas vezes não muda nada duas vezes.** Acrescentar um membro que
      já está no grupo, substituir um valor que já é o valor e remover um membro
      que já saiu reportam `Applied::Unchanged`, e um patch convergido **nem
      chega a ser enviado** ao sink — provado a contar as chamadas ao sink e não
      as suas escritas, porque um sink que reporte `Unchanged` com honestidade
      esconde a diferença.
    - **`id` e `externalId` são imutáveis.** O id interno deriva do `externalId`,
      por isso aceitar um patch dele re-chavearia o recurso e deixaria a linha
      antiga órfã sob uma derivação que ninguém reproduziria.
    - **O verbo `op` lê-se seja qual for a caixa que o fornecedor use.** O cliente
      da Microsoft manda `"Add"`; um servidor que o recuse recusa toda a mudança
      de pertença a grupo que o Entra ID faz, e a recusa chega como falha de
      desserialização, antes de qualquer dos erros cuidados acima. Continua a sair
      em minúsculas, e um verbo que não seja um dos três continua recusado.
- **O lado da leitura: `filter`, paginação com tecto do servidor e
  `ListResponse`.** Um fornecedor reconcilia a perguntar — o Okta manda
  `userName eq "…"` antes de cada criação, para saber se o utilizador já existe;
  o Entra pagina o directório com `startIndex` e `count` — e cada uma dessas é
  uma leitura que o chamador controla. Três coisas impedem que isso seja um
  problema:
    - **Não há página sem limite.** O `count` é limitado ao `MAX_PAGE_SIZE`
      (200) e um pedido que não nomeie `count` fica com o `DEFAULT_PAGE_SIZE`
      (50) em vez de tudo. Sem o tecto, um `?count=1000000` é um despejo do
      directório e um pico de memória, vindo de um chamador autenticado e que
      por isso não parece suspeito.
    - **Só se filtra por atributos em lista branca**, por tipo de recurso:
      `userName`, `externalId` e `active` nos utilizadores, `displayName` e
      `externalId` nos grupos. O resto é recusado com `invalidFilter`. Honrar um
      filtro arbitrário faria do endpoint de provisionamento um oráculo que
      responde «existe um utilizador com este endereço?» para qualquer endereço,
      e contra um adaptador SQL é uma varredura sem índice a pedido. Deixá-lo
      cair em silêncio é pior ainda: um filtro ignorado devolve **tudo**.
    - **O escopo é argumento, não reflexão tardia.** Uma listagem recebe o tenant
      e só casa recursos desse tenant, para que o token de provisionamento de um
      cliente não possa caçar o utilizador de outro — a regra fail-closed do ADR
      0019 aplicada ao lado da leitura. O `userName` casa sem distinguir caixa,
      porque o SCIM torna-o insensível para efeitos de unicidade e um fornecedor
      que guardou `Ana@` tem de encontrar o seu próprio utilizador quando
      pergunta por `ana@`, senão duplica a cada ciclo; o `externalId` **não**,
      porque é a chave do próprio fornecedor e dobrar a caixa faria de duas
      chaves distintas uma só identidade.

  Os limites do RFC são limites e não recusas: o §3.4.2.4 lê um `startIndex`
  abaixo de 1 como 1 e um `count` negativo como 0, um `count` de 0 responde
  «quantos são?» sem os ir buscar, e um `startIndex` para lá do fim dá página
  vazia — um fornecedor a paginar um directório que encolheu por baixo dele não
  fez nada de errado, e um `400` pararia o sync inteiro.

A validação recusa antes de qualquer escrita: um `externalId` vazio, um
`userName` vazio, um `displayName` de grupo vazio, ou qualquer membro sem chave —
um grupo meio-sincronizado não é alcançável.

- **O transporte do `/Users` (2026-12-18).** `POST`, `GET`, `PUT`, `PATCH` e
  `DELETE` em `/Users` e `/Users/{id}`, atrás da feature opcional `http`. Três
  coisas que os handlers não decidem, porque as camadas de baixo já decidiram.
  *Quem é o chamador*: o `Ctx` do `seiva_http` lê o `Principal` autenticado das
  extensões do pedido, por isso um router montado **sem** o `seiva_http::authn` vê
  o principal anónimo e responde `403` a tudo — esquecer o middleware falha
  fechado, o que um teste fixa mandando um pedido sem principal nenhum. *Qual
  inquilino*: vem do token pelo `Ctx::tenant`, nunca de um corpo, e um principal
  que tenha a permissão mas **não** nomeie inquilino é recusado em vez de ser lido
  como «todos os inquilinos» — que é a forma de um token de aprovisionamento que
  uma instalação se esqueceu de escopar. *O que o corpo quer dizer*: o
  `Provisioner` e o analisador do patch validam, e o seu `status`/`scimType` são
  escritos e não re-derivados. O `POST` responde `201` só quando o directório não
  tinha o recurso, para que um re-push horário do directório inteiro não seja
  informado de que criou tudo outra vez. Um `PUT` cujo corpo derive um id
  diferente do do caminho é recusado com `mutability`, porque servi-lo criaria um
  segundo recurso e deixaria o primeiro órfão. O `DELETE` responde `204` e
  **desactiva**, guardando a linha e o seu rasto de auditoria. O `PATCH` e o
  `DELETE` chegam ao recurso pelo `id` do SCIM mesmo com o porto indexado por
  `externalId`: o id é resolvido **lendo a linha**, que é o mesmo movimento para a
  frente que permite remover um membro de grupo pelo `id` do SCIM, e é por isso
  que acrescentar um assim continua recusado — ainda não há linha de onde o ler.
- **Erros de SCIM, não problemas do RFC 9457 (2026-12-18).** Toda a recusa —
  incluindo as de autorização, que chegam como `seiva_http::Problem` — é escrita
  no envelope do RFC 7644 §3.12 como `application/scim+json`, com o `status` em
  **texto** e o `scimType` do próprio porto quando existe. O Entra e o Okta
  ramificam no `scimType` para decidir se repetem, se põem o recurso de quarentena
  ou se assinalam o atributo, por isso um documento de problema transformaria uma
  recusa precisa numa falha opaca. Uma recusa de inquilino não leva `scimType` de
  propósito: o corpo está bem formado e nenhuma correção nele ajudaria, e um
  provedor a quem se diga `invalidValue` poria o recurso de quarentena e
  continuaria a repetir.
- **Leituras entre inquilinos respondem `404` e não `403` (2026-12-18).** O
  directório é indexado só pelo id derivado, que não carrega inquilino, por isso
  uma linha lida de volta pode pertencer a outra organização. A verificação é o
  `Scoped::owned_by`, que não tem `into_inner`, por isso um handler que a
  esquecesse não conseguiria alcançar o recurso para o devolver. `404` e não `403`
  porque a derivação é pública: quem souber um `externalId` sabe o id, e um `403`
  confirmaria que ids existem noutros inquilinos — um oráculo de enumeração sobre
  a frota inteira. O `PATCH` e o `DELETE` correm a verificação **antes** de agir,
  já que ler a linha de volta depois disso já teria escrito os dados de outra
  organização.
- **Três defeitos que o transporte achou no modelo de recursos, e corrigiu
  (2026-12-18).** Nenhum era alcançável antes, porque nada tinha alguma vez
  desserializado o corpo de um provedor nem escrito um recurso para um cliente.
  1. **O `meta` era obrigatório à entrada.** É atribuído pelo servidor e só de
     leitura (RFC 7644 §3.1), e o `POST /Users` do Entra não leva nenhum, por isso
     toda a criação real teria sido recusada com `invalidSyntax`. O `meta` passa a
     ter por omissão o género do próprio recurso. O `displayName`, o `type` de um
     email e cada parte do `name` eram obrigatórios da mesma maneira e pela mesma
     razão — o modelo só tinha viajado *para fora*, onde o `skip_serializing_if`
     parece opcionalidade mas nada diz sobre o caminho de entrada.
  2. **O recurso devolvido não levava `id`.** O `ScimUser` não tem campo `id` de
     propósito, e um teste fixa essa ausência para que um corpo de entrada não
     tenha nada a forjar — mas o RFC 7644 §3.1 exige `id` num recurso
     *devolvido*, e um provedor lê-o da resposta do `POST` para construir todos os
     URLs seguintes. O transporte injecta-o à saída, o que mantém as duas
     propriedades.
  3. **Um `id` do SCIM não se conseguia ler de volta.** O `id_to_string` não tinha
     inverso, por isso um segmento de caminho não conseguia virar `Id`. O
     `id_from_string` é o inverso exacto e só isso: hex em maiúsculas, prefixo
     `urn:`, um UUID com traços e um id truncado são todos recusados em vez de
     coagidos, pois cada um deles resolveria para outra linha ou para nenhuma
     parecendo, no registo, o id do próprio chamador.

- **O transporte do `/Groups` (2026-12-18).** `POST`, `GET`, `PUT` e `PATCH` em
  `/Groups` e `/Groups/{id}`, com as mesmas regras de autorização, inquilino e
  `404` do `/Users`, mas contra o `GROUP_SCOPE`: um produto bem pode dar a um
  provedor de identidade um escopo e não o outro, e há um teste que fixa que um
  token só de utilizadores é recusado em todas as rotas de grupo enquanto as suas
  escritas em `/Users` continuam a passar. O `DELETE` e a listagem respondem `501`
  pelas razões abaixo.
- **O objecto de membro, que é um quarto defeito do modelo achado por este
  transporte (2026-12-18).** O `ScimMember` carrega um `externalId`; **o objecto de
  membro da especificação não tem tal atributo**. O RFC 7643 §4.2.1 nomeia um
  membro por `value` — o `id` do membro — com `$ref` e `display` opcionais, e o
  Entra manda exactamente isso. Medido: um corpo real de `POST /Groups` era
  recusado com `missing field externalId`, por isso o aprovisionamento de grupos
  não podia ter funcionado de todo. A forma de fio passa a viver no transporte, ao
  lado do `id` que ele já injecta, e o modelo fica com a sua forma interna e os
  seus testes. As duas grafias são aceites: `externalId` para um produto que já
  indexa por ela, `value` para um provedor.
  Um membro nomeado por `value` é **resolvido lendo o utilizador que ele nomeia** —
  o que é sólido porque o id é a derivação para a frente do `externalId` desse
  utilizador, logo o directório é a tabela de mapeamento daquilo que já tem. Um
  membro que o directório não tenha é recusado com «aprovisione o utilizador antes
  do grupo que o contém» em vez de inventado, e um membro de **outro inquilino** é
  recusado também, pois de outro modo o inquilino do próprio grupo nada diria sobre
  quem está dentro dele. À saída cada membro é escrito como
  `{"value": "<o seu id>"}`, porque serializar o `ScimGroup` directamente daria
  `{"externalId": …}`, que um provedor a reler o seu próprio grupo não
  reconheceria.
  A assimetria que o ADR 0039 registou sobrevive e tem teste: um push do recurso
  inteiro consegue resolver um membro lendo, o `PATCH … add members` não consegue e
  continua a recusar. Os dois caminhos discordam de propósito, e a decisão em
  aberto abaixo é o que os reconciliaria.

Trinta e seis testes de transporte (corrigido a 2026-12-19: o número dizia trinta
e três, que estava certo até esta fatia acrescentar três — `groups_transport` 16 +
`users_transport` 20, medidos com `cargo test -p seiva-scim --all-features
--locked --no-fail-fast`), e vinte e quatro sondas, cada uma a matar
entre um e dezasseis deles. Uma das **primeiras doze** — a volta do `/Users`, antes
de o `/Groups` duplicar a conta — achou um buraco num teste e não no código: a recusa
das maiúsculas estava a ser provada contra um directório vazio, onde o `404` vinha
de «não há tal linha» e não da grafia, por isso o teste passa a empurrar o recurso
primeiro. (Corrigido a 2026-12-19: esta frase dizia «uma das doze» enquanto a
frase acima já dizia vinte e quatro. A fatia do `/Groups` subiu a primeira metade
e deixou a segunda para trás; o `git log -L` sobre o parágrafo data o resto à
fatia do `/Users`, onde doze eram o conjunto todo.)

### Por construir

- **Apagar um grupo não pode ser servido, e esta fatia mediu porquê.** O
  `DELETE /Groups/{id}` responde `501`. O `DirectorySink` tem o `upsert_group` e o
  `find_group` e **mais nada**: não há `set_group_active` a espelhar o
  `set_user_active`, nem remoção; e o `Provisioner` também não tem
  `deprovision_group`. Não há chamada a fazer. Os utilizadores são diferentes de
  propósito — a terceira obrigação é «desactivar, nunca apagar», e um *utilizador*
  tem uma bandeira `active` para limpar, que um grupo não tem. O `204` é outra vez
  a resposta que faria estrago: um provedor a quem se diga que o grupo
  desapareceu deixa de o mandar, e um operador passa a ver um grupo que o
  directório ainda tem, com todos os membros que tinha. **Decisão do dono:** ou o
  `ScimGroup` ganha uma bandeira `active` e o sumidouro um `set_group_active`, ou
  o sumidouro ganha remoção a sério e a obrigação do «nunca apagar» passa a ser
  dita só para utilizadores, ou o ciclo de vida dos grupos fica fora do SCIM e um
  operador remove grupos pela consola.
- **A listagem não pode ser servida, e esta fatia mediu porquê.** O `GET /Users`
  responde `501`, porque o **`DirectorySink` não tem método nenhum que enumere**:
  o `find_user` e o `find_group` levam um id cada, e o `list_users`/`list_groups`
  só existem no duplo em memória, onde leem o `BTreeMap` do próprio duplo. A
  gramática do filtro, a paginação com tecto no servidor e o envelope
  `ListResponse` estão todos construídos e testados — simplesmente não há nada a
  pedir a um adaptador real. A Decisão acima já assume o contrário, quando fala de
  «um IdP a enumerar um directório grande». O `501` é deliberado e a resposta
  perigosa aqui é a bem-sucedida: um provedor a reconciliar o seu directório lê
  uma página vazia como *desapareceram todos os utilizadores que eu conheço* e
  pode a seguir mandar uma vaga de desaprovisionamento, por isso um `200` com um
  `ListResponse` vazio seria pior do que uma recusa. Um filtro inválido continua a
  ser respondido com `400` e o seu `scimType` **antes** do `501`, para que o
  provedor saiba de um erro que consegue corrigir em vez de lhe dizerem que o
  ponto inteiro não existe. **Decisão do dono:** ou o `DirectorySink` ganha
  métodos de leitura que enumeram — acrescentá-los com corpo por omissão que
  recusa mantém a mudança não-quebrante, enquanto exigi-los é mudança quebrante a
  um trait publicado — ou um porto de leitura à parte leva-os, deixando o
  sumidouro de escrita como está.
- **Acrescentar um membro de grupo pelo seu `id` do SCIM não é possível, e esta
  fatia mediu porquê.** O Entra ID manda `{"op":"add","path":"members","value":
  [{"value":"<id>"}]}`, a nomear o membro pelo `id` que leu do `/Users`. Esse id
  é a derivação FNV-1a do `externalId` para a frente, e o FNV-1a não corre para
  trás, por isso sem tabela de mapeamento não há a que o resolver. A operação é
  recusada com `PatchError::UnresolvableMember` e não adivinhada: inventar um
  `externalId` criaria uma segunda identidade, órfã. **Remover pelo `id` do SCIM
  funciona**, porque a comparação corre a derivação para a frente sobre os
  membros que o grupo já tem. **Decisão do dono:** ou o `DirectorySink` ganha uma
  consulta inversa (`id` → `externalId`, que é uma tabela de mapeamento com outro
  nome e contradiz a decisão central deste ADR), ou exige-se ao fornecedor que
  mande `externalId` nos objectos de membro, ou a derivação deixa de ser a tabela
  de mapeamento. Aqui não se escolheu nada.
- **Sem `If-Match`.** O `patch_user` lê, aplica e escreve sem nada a segurar a
  linha pelo meio, por isso dois patches em corrida sobre um recurso podem perder
  uma actualização. A pré-condição de ETag do RFC 7644 §3.14 fecha-a e precisa
  primeiro do transporte.
- **Sem caminhos de extensão enterprise no `PATCH`.** Um caminho como
  `urn:ietf:params:scim:schemas:extension:enterprise:2.0:User:department` é
  recusado como inanalisável em vez de meio-tratado; aplicar patch *dentro* de
  uma extensão é fatia posterior. Um `POST` ou `PUT` de recurso inteiro já leva
  as extensões — o que esta entrada afirmava antes de ser verdade; ver «Corrigido
  a 2026-12-19» em «Construído».
- **Só `eq`, e sem ordenação.** O `and`, o `or`, o `not`, o `pr`, o `co`, o
  `sw`, o `ew` e os operadores de comparação são recusados em vez de
  meio-implementados, pela mesma razão por que o analisador de caminhos do
  `PATCH` os recusa: um filtro casado por alto devolve as pessoas erradas. O
  `sortBy` e o `sortOrder` não são lidos; a ordem é a do próprio directório, que
  no sink em memória é pelo id derivado — estável, por isso paginar não mostra a
  mesma pessoa duas vezes. Não há `/Bulk`.
- **O porto não consegue dizer *de que tenant* é a linha, e esta fatia mediu-o.**
  O `DirectorySink::find_user`, o `find_group` e o `set_user_active` têm chave no
  `Id` derivado e só nele, e o `Id` derivado não inclui o tenant. Duas
  organizações que por acaso partilhem um `externalId` colapsam portanto no mesmo
  id, e um sink que seja uma tabela não consegue ter as duas: o segundo empurrão
  sobrescreve o primeiro em silêncio, e a primeira organização nunca é avisada. O
  «o mesmo id derivado em dois directórios separados» da Decisão exige
  discretamente que o produto parta o seu armazenamento *fora* do porto; nada no
  porto o diz, e o `Provisioner::patch_user` lê pelo id e só depois verifica o
  tenant do que voltou. Um teste fixa o colapso, para que a falha se veja na
  suite e não só numa discussão. **Decisão do dono:** ou os métodos de leitura do
  porto passam a receber um escopo — quebra num trait já publicado — ou a
  derivação passa a levar o tenant, ou o ADR escreve a exigência de partição como
  quarta obrigação do adaptador.
- **Sem adaptador persistente e sem consola.** O sink em memória é a única
  implementação, e os recursos provisionados não se registam como
  `AdminResource`, pelo que um operador não consegue ver o directório
  sincronizado.
- **Sem token bearer.** O «a bearer token issued to the IdP (via ADR 0038 or a
  provisioning key)» da Decisão precisa primeiro do transporte; o âmbito de
  tenant que ele alimenta está construído e à espera dele.

O estado é **Aceite (2026-12-16; construído em parte — ver «Estado da
implementação»)**.
