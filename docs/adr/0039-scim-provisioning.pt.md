# ADR 0039 — `seiva-scim`: provisioning de utilizadores e grupos SCIM 2.0

- Estado: Aceite (2026-12-16; construído em parte — ver «Estado da implementação»)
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

**O modelo de recursos, o porto, o sync idempotente, o `PATCH` do RFC 7644 e o
lado da leitura estão construídos; o transporte não.** O crate
`crates/seiva-scim` é membro do workspace, sem camada de dados e sem transporte,
com sessenta e cinco testes. A
entrada de 2026-12-15 dizia que nada estava construído, e estava certa na altura;
a primeira entrada de 2026-12-16 contava o `PATCH` entre o que faltava, e esteve
certa até à fatia abaixo.

### Construído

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

### Por construir

- **Sem transporte.** O `/Users` e o `/Groups` não existem: sem `POST`, `GET`,
  `PUT` nem `DELETE`. O `PATCH` está agora implementado como operação sobre um
  recurso, mas nada o serve: hoje um produto tem de chamar o
  `Provisioner::patch_user` por si.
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
- **Sem caminhos de extensão enterprise.** Um caminho como
  `urn:ietf:params:scim:schemas:extension:enterprise:2.0:User:department` é
  recusado como inanalisável em vez de meio-tratado. O `extensions` viaja num
  empurrão de recurso inteiro; aplicar-lhe patch é fatia posterior.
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
