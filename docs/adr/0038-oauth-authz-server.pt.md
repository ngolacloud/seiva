# ADR 0038 — `seiva-oauth`: um authorization server OAuth 2.1 (o Seiva hoje só verifica JWTs)

- Estado: Aceite (2026-12-16; construído em parte — ver «Estado da implementação»)
- Data: 2026-11-23
- Decisores: NgolaCloud
- Segue: ADR 0005 (autorização ao nível do objecto / BOLA), ADR 0006 (identidade e autenticação), ADR 0019 (autorização fail-closed), ADR 0035 (refresh tokens rotativos)

## Contexto

O Seiva verifica tokens; não os **emite**. O `seiva-identity` transforma um bearer
num `Principal` apenas a partir de um OIDC/JWT criptograficamente verificado
(RS256/ES256, com `iss`/`aud`/`exp`/`nbf` validados), e o ADR 0006 afirma que a
*emissão* de tokens «fica inteiramente fora do Seiva (é tarefa de um IdP)». Foi o
primeiro corte certo: um framework não deve improvisar um authorization server à
toa. Mas o *driver* força a questão. O delonix-meet expõe uma superfície **MCP** e
um cliente web de 1ª parte, e ambos precisam de tokens *de 1ª parte* emitidos
contra os utilizadores, clientes e scopes da própria plataforma — não há IdP
externo que conheça «os lugares e papéis deste tenant da plataforma de reuniões».
Hoje essa lacuna é tapada à mão, por produto, que é exactamente a forma que o
princípio do upstreaming manda levantar uma vez, correctamente.

Um authorization server é horizontal: *qualquer* plataforma que tenha os seus
próprios clientes (um servidor MCP, uma SPA, uma app móvel, uma integração
serviço-a-serviço) precisa de emitir, dar scope, introspeccionar e revogar tokens
para eles. O domínio fica no produto: *que* scopes existem e *o que* cada um
protege é política; a **cerimónia** OAuth é mecanismo.

As forças:

- **OAuth 2.1, não 2.0.** Os footguns obsoletos são removidos por construção: sem
  implicit flow, sem password grant, **o PKCE é obrigatório** em cada troca de
  authorization-code (clientes públicos *e* confidenciais), correspondência
  exact-string do redirect-URI. Entregar a forma de PKCE-opcional do 2.0 seria
  reimportar as vulnerabilidades que um framework de referência não pode trazer.
- **A emissão passa a ser uma preocupação do Seiva, a verificação já é.** O server
  emite os seus próprios JWTs (ES256/RS256) e publica o seu próprio JWKS; o
  `seiva-identity` verifica-os com o código que já tem (ADR 0006). Uma raiz de
  confiança, duas metades.
- **Deny-by-default, em todo o lado.** Os scopes são uma allowlist por cliente; um
  scope não pedido ou não concedido fica ausente, nunca implícito (ADR 0005/0019).
  Os authorization codes são de curta duração, de uso único, vinculados ao cliente
  e ao challenge PKCE. Um code reutilizado ou expirado é recusado.
- **O refresh já está resolvido.** O ADR 0035 é dono dos refresh tokens rotativos,
  revogáveis e com detecção de reutilização; o token endpoint emite-os e rotaciona-os
  através desse crate em vez de voltar a derivar o ciclo de vida.
- **Zero-cost quando não usado e DORM-free.** Um serviço que não emite tokens não
  liga nenhum authorization server. Os stores de cliente/consentimento/grant ficam
  atrás de ports, como qualquer outra costura de persistência do Seiva.

## Decisão

Adicionar um novo membro do workspace **`seiva-oauth`** — um authorization server
OAuth **2.1**, sem camada de dados, atrás de feature, composto na raiz.

- **Endpoint de autorização** — `GET /oauth/authorize`: valida o `client_id`, o
  `redirect_uri` por **correspondência exacta**, o subconjunto de `scope` pedido, o
  `state` e (para OIDC, ADR 0040) o `nonce`, exige um `code_challenge` **PKCE** +
  `code_challenge_method=S256`, renderiza um **ecrã de consentimento** e, na
  aprovação, emite um **authorization code** de curta duração e uso único, vinculado
  ao cliente, ao redirect-URI e ao challenge PKCE.
- **Token endpoint** — `POST /oauth/token`: o grant `authorization_code`
  (verificando o `code_verifier` do PKCE, o uso único e o vínculo do code) e o grant
  `refresh_token` (delegado ao ADR 0035). Suporta também o grant
  `client_credentials` para chamadores serviço-a-serviço. **Emite um JWT** de acesso
  (ES256/RS256) com os scopes concedidos e os claims de subject/tenant que o
  `seiva-identity` já lê.
- **Registo de clientes** — um port `ClientStore` sobre clientes **confidenciais**
  (com um client secret em hash) e **públicos** (só PKCE), cada um carregando a sua
  allowlist exacta de redirect-URI e os scopes que pode pedir. O registo dinâmico é
  um incremento posterior, não este corte.
- **Scopes como política de domínio** — o produto declara o seu catálogo de scopes;
  o server trata os scopes como strings opacas em allowlist, deny-by-default, e
  carimba só o subconjunto concedido no token.
- **Introspection + revocation** — `POST /oauth/introspect` (RFC 7662) responde
  active/scope/subject para tokens opacos ou de referência; `POST /oauth/revoke`
  (RFC 7009) revoga um refresh ou access token, passando pelo store do ADR 0035.
- **Chaves de assinatura próprias + JWKS** — um `SigningKeyStore` guarda a chave de
  assinatura actual e a anterior; o server publica `GET /oauth/jwks.json` com um
  `kid` estável por chave, para que os verificadores (incluindo o `seiva-identity`,
  ADR 0040) rotacionem sem downtime.

O `tokio` entra com `default-features = false`; nenhum runtime é ligado à
biblioteca. Os stores são ports com duplos em memória para testes e adapters
suportados por DORM atrás da feature `dorm`.

## Alternativas consideradas

- **Manter a emissão fora do Seiva (status quo, ADR 0006).** Rejeitado agora, não
  então: o *driver* precisa de tokens de 1ª parte para os seus clientes MCP e web, e
  «cada produto improvisa um authorization server» volta a derivar o código mais
  perigoso da pilha por equipa. A costura de trait que o ADR 0006 deixou aberta é
  exactamente onde isto aterra.
- **Implementar OAuth 2.0 com PKCE opcional.** Rejeitado: os grants implicit e
  password do 2.0 e o PKCE opcional são as funcionalidades removidas por causa
  justa. Um framework de referência entrega o perfil seguro do 2.1 ou nada.
- **Só tokens opacos + introspection (sem emissão de JWT).** Rejeitado como
  default: força um round-trip de rede por pedido e duplica o verificador que o
  Seiva já possui. Os JWTs mantêm a verificação stateless (ADR 0006); a introspection
  fica disponível para o caso opaco/de-referência.
- **Dobrar o authorization server dentro do `seiva-identity`.** Rejeitado: a emissão
  tem um registo de clientes, um UI de consentimento, custódia de chaves de assinatura
  e um store de revogação — um recurso e um modelo de falha diferentes da verificação
  stateless. Um crate separado mantém o `seiva-identity` network-free e testável.

## Consequências

- **Performance.** Os access tokens JWT são verificados sem estado pelo
  `seiva-identity` (sem round-trip por pedido); o JWKS próprio do server é cacheável
  com um `kid` estável; a introspection fica reservada aos tokens opacos. O crate não
  liga runtime e é zero-cost quando um serviço nada emite.
- **Segurança.** O PKCE é **obrigatório** (S256) em cada troca de code; os
  redirect-URIs são por **correspondência exact-string**; `state`/`nonce` vinculam o
  round-trip; os clientes confidenciais autenticam com um secret em hash; os
  authorization codes são de curta duração, de uso único e vinculados ao challenge;
  os scopes são allowlists **deny-by-default** (ADR 0005/0019); não existe grant
  implicit/password. Fail-closed de ponta a ponta.
- **Resiliência.** A revogação e a introspection dão ao operador um botão de corte; a
  rotação da chave de assinatura (`kid` actual+anterior) torna uma troca de chave numa
  operação sem downtime; a rotação de refresh e a detecção de reutilização são
  herdadas do ADR 0035; um cliente comprometido fica contido aos seus próprios scopes
  e redirect-URIs.
- O delonix-meet deixa de improvisar a emissão de tokens para os seus clientes MCP e
  web e monta o seu catálogo de scopes e o texto de consentimento como política por
  cima; o authorization server, construído uma vez e revisto uma vez, torna-se a raiz
  de confiança que tanto o fluxo SSO do ADR 0040 como a superfície MCP consomem.
- **Não** substitui um IdP enterprise completo (sem UI de federação de utilizadores,
  sem directório embutido): este é o authorization server de 1ª parte para os
  clientes próprios de uma plataforma Seiva, com o login OIDC como relying-party
  (ADR 0040) a cobrir a identidade externa.

## Estado da implementação (medido a 2026-12-16, a substituir a entrada de 2026-12-15)

**O registo de clientes, o PKCE, o código de autorização de uso único e o grant
`client_credentials` estão construídos; os endpoints, a cunhagem do token e tudo
o que vem a jusante deles não.** O crate `crates/seiva-oauth` é membro do
workspace, sem transporte e sem camada de dados, com vinte e oito testes. A entrada de 2026-12-15 dizia que nada
estava construído, e estava certa na altura.

Medido antes de escrever, pelos dois lados: `ClientStore`, `SigningKeyStore`,
`code_challenge`, `AuthorizationCode` e `redirect_uri` deram **zero**, e `pkce`
deu zero ficheiros. Os nove ficheiros que mencionam `oauth` são todos do lado
**cliente** (o `seiva-kms` a pedir tokens ao Azure e ao GCP com o grant
`client_credentials`) ou de um servidor de recursos (o `seiva-mcp-server` a
publicar `/.well-known/oauth-protected-resource`) — que é, de resto, um consumidor
à espera deste ADR.

### Construído

- **`Client` / `ClientStore`** — clientes confidenciais com segredo em digest e
  clientes públicos só com PKCE, cada um com a sua lista branca **exacta** de
  redirect URI e os âmbitos que pode pedir. O segredo é cunhado com 256 bits de
  entropia do sistema e guardado como digest SHA-256; a documentação diz porque é
  SHA-256 e não Argon2id, que continua a ser o trabalho do `seiva-auth` para
  credenciais escolhidas por uma pessoa.
- **PKCE, só `S256`.** O `plain` é recusado, como o OAuth 2.1 o removeu. Um
  `code_challenge` que não tenha 43 caracteres a descodificar para 32 bytes não
  pode ser um digest SHA-256 e é recusado como malformado. Um `code_verifier`
  fora do comprimento ou do conjunto de caracteres do RFC 7636 é recusado **em
  vez de ser resumido**, para um cliente não conseguir meter uma cadeia de bytes
  arbitrária na comparação.
- **Um código de uso único ligado ao cliente, ao redirect URI e ao desafio.** O
  armazém guarda o digest do código, nunca o código. O `mark_redeemed` está
  documentado como uma actualização condicional cuja contagem de linhas afectadas
  é verificada, e não uma leitura seguida de escrita, e o resgate trata uma
  corrida perdida como reutilização.
- **Duas regras que um chamador não consegue quebrar.** O
  `AuthorizeError::redirectable()` é `false` exactamente nas duas recusas que
  significam que o redirect URI não é de confiança — cliente desconhecido e URI
  que não casa exactamente — porque redireccionar essas transforma o servidor num
  redireccionador aberto. E toda a falha de resgate vista pelo cliente colapsa em
  `invalid_grant` ou `invalid_client`: nunca lhe é dito se um código era
  desconhecido, expirado ou já gasto.
- **Âmbitos deny-by-default.** Um âmbito fora da lista branca do cliente é
  recusado, nomeando ao operador os âmbitos em falta enquanto ao cliente só se diz
  `invalid_scope`. Nunca é descartado em silêncio.
- **Tempo de vida do código com tecto de dez minutos**, o máximo que o RFC 6749
  permite: um chamador que peça um dia recebe dez minutos.
- **O grant `client_credentials`** (RFC 6749 §4.4), que é o que o gateway do
  ADR 0048 espera. Três coisas valem o nome:
    - **Não devolve um `Grant`.** Um `Grant` leva um `subject` — a pessoa que
      aprovou num ecrã de consentimento — e um grant de máquina não tem pessoa.
      Pôr lá o `client_id` faria toda a verificação de autorização e toda a linha
      de auditoria a jusante lerem um serviço como um utilizador, que é o que
      torna invisível o raio de alcance de uma conta de serviço. O `ClientGrant`
      é um tipo à parte, sem `subject` e sem `nonce`, e uma sonda que lhe
      acrescentou um `subject` nem compila.
    - **Um cliente público e um segredo errado saem pela mesma porta.** O RFC
      6749 §4.4 restringe o grant a clientes que saibam guardar um segredo;
      responder «esse cliente é público» de forma diferente de «esse segredo está
      errado» diria a um atacante que `client_id` são públicos. Cliente
      desconhecido, cliente público e segredo errado são uma variante, uma
      mensagem e um `invalid_client`.
    - **Negar por omissão, e nunca estreitar em silêncio.** Um âmbito fora do
      registo é recusado, com os âmbitos ofensores nomeados ao operador e só um
      `invalid_scope` para o cliente; um pedido que não nomeia âmbitos recebe o
      registo, que continua a ser uma lista branca. Um cliente cujo registo não
      concede nada é recusado em voz alta, em vez de receber um token que não
      permite nada.
- **Duplos em memória** atrás da feature `testing`, com o `mark_redeemed` sob o
  mesmo lock da leitura.

### Por construir

- **Sem endpoints e sem ecrã de consentimento.** O `GET /oauth/authorize` e o
  `POST /oauth/token` não existem. O `validate` e o `issue_code` são as duas
  metades de que o endpoint de autorização precisa, e o `redeem` é o que o
  endpoint do token precisa, mas nada os serve por HTTP e nada desenha o
  consentimento.
- **Nenhum token é cunhado.** O `redeem` devolve um `Grant` — sujeito, tenant,
  âmbitos, cliente e nonce — e nenhum JWT. Não há `SigningKeyStore`, nem `kid`,
  nem `GET /oauth/jwks.json`, por isso o verificador do ADR 0040 ainda não tem
  contra o que rodar.
- **Sem grant `refresh_token`, e o armazém do ADR 0035 não o pode servir tal
  como está.** Medido: o `RefreshTokenRecord` leva `subject`, `tenant`, `device`,
  as validades e a família — e **nenhum `client_id` e nenhuns âmbitos**. O RFC
  6749 §6 e §10.4 precisam dos dois: o refresh token tem de estar ligado ao
  cliente a que foi emitido, ou o cliente B apresenta o refresh token do cliente A
  e é servido; e o grant só pode estreitar os âmbitos concedidos de origem, que
  têm de estar registados algures para serem estreitados. O registo modela uma
  **sessão de login**, que é o que o ADR 0035 se propôs modelar, não um grant de
  OAuth. Três saídas, e **qual delas é decisão do dono**: estender o
  `RefreshTokenRecord` (mudança quebrante no `seiva-ports`, logo etiqueta
  `semver-breaking` e subida maior); guardar a ligação num port do próprio
  `seiva-oauth`, com chave na família, deixando o `seiva-identity` livre de
  assuntos de OAuth; ou reaproveitar o `device`, que o port documenta como «uma
  ligação opaca a dispositivo ou sessão» e que seria uma mentira. **Nada foi
  ligado entretanto**, porque um grant de refresh que saltasse a ligação ao
  cliente serviria ao cliente B a sessão do cliente A.
- **Sem introspecção nem revogação.** O `POST /oauth/introspect` (RFC 7662) e o
  `POST /oauth/revoke` (RFC 7009) não existem.
- **Sem cascata de revogação na reutilização.** O OAuth 2.1 diz que o servidor
  DEVERIA revogar os tokens já emitidos para um código reutilizado. Esta fatia
  detecta e recusa; a cascata precisa do armazém do ADR 0035 ligado, e é fatia
  posterior.
- **Sem adaptador persistente.** Os armazéns em memória são as únicas
  implementações.

O estado é **Aceite (2026-12-16; construído em parte — ver «Estado da
implementação»)**.

### Acrescentado em 2026-12-28

- **Uma excepção à correspondência exacta do URI de redirect**, como pedem o OAuth 2.1 e o RFC
  8252 (secção 7.3). Um cliente público que registou `http://127.0.0.1/…` ou `http://[::1]/…`
  pode usar aí qualquer porto, porque uma aplicação nativa recebe o seu porto do sistema. O
  esquema, o endereço, o caminho e a query continuam a ter de ser iguais. O `localhost` não está
  incluído: um nome pode apontar para outro lado.
- **O dono escolheu onde fica ligado o grant de refresh: um port do próprio `seiva::oauth`**, o
  `RefreshGrantStore`, com chave na família da sessão. Guarda o cliente, os âmbitos e o código que abriu a
  sessão. O `identity` continua livre de OAuth, e nenhum tipo publicado mudou.
- **Construído, com a feature `oauth-server`:** o `/oauth/authorize`, com uma página de consentimento que a
  aplicação pode substituir, o `/oauth/token`, o `/oauth/revoke` e o `/oauth/jwks.json`. Cunham tokens ES256
  com o `AccessTokenIssuer`. Um código usado duas vezes termina a sessão que abriu. O `SqlxOAuthStore` guarda
  os clientes, os códigos e os grants. Isto substitui os quatro primeiros pontos de «Por construir», e os dois
  últimos, salvo o que se diz abaixo.
- **A troca de tokens (RFC 8693) juntou-se à decisão**, para um job de CI que não guarda nenhum segredo nosso.
  A aplicação diz em quem confia pelo emissor, pela audiência e pelo sujeito exacto (`WorkloadTrust`).
- **Os refresh tokens do OAuth têm resumos próprios.** O login da aplicação pode guardar as suas sessões no
  mesmo armazém, e um cliente poderia de outro modo apresentar aí o seu token e obter todas as permissões da
  pessoa.
- **Continua por construir:** a introspecção (RFC 7662), a revogação de um access token, uma chave de
  assinatura anterior ao lado da actual, o id token do OpenID Connect e o documento de metadados (RFC 8414).
- **Aceite:** se o segundo uso de um código chegar antes de o primeiro ter guardado o seu grant, a sessão não é
  terminada. O segundo uso é recusado na mesma.
