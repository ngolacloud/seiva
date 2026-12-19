# ADR 0040 — O fluxo de login OIDC completo com rotação automática de JWKS (estende o `seiva-identity`)

- Estado: Aceite (2026-12-19; a verificação e a costura de rotação estão construídas, a busca e a perna de login não — ver «Estado da implementação»)
- Data: 2026-11-23
- Decisores: NgolaCloud
- Segue: ADR 0006 (identidade e autenticação), ADR 0019 (autorização fail-closed), ADR 0038 (authorization server OAuth 2.1)

## Contexto

O `seiva-identity` verifica um bearer, mas não **autentica um utilizador**. O ADR
0006 traçou a linha de propósito: o `JwtAuthenticator` guarda um `JwkSet` **por
valor**, e «buscá-lo do `jwks_uri` do issuer e rotacioná-lo é uma preocupação
separada (um futuro refresh port), deixada de fora para o crate ficar network-free
e deterministicamente testável». Esse adiamento é agora a lacuna aberta. Um
`JwkSet` estático significa que, quando um IdP externo rotaciona as suas chaves de
assinatura — o que todo o IdP faz, por calendário — cada token assinado pela nova
chave é rejeitado até um humano reinjectar o conjunto de chaves. Em produção isso é
uma indisponibilidade. O composition root ficou encarregue de resolver, e entre
produtos resolve-se de forma diferente ou nem se resolve.

O *driver* precisa de mais do que verificação: o delonix-meet autentica utilizadores
**através de um IdP externo** (o seu SSO Odoo é a referência — a org e o directório
de um utilizador nascem do 1º login). Esse é o fluxo completo de **OpenID Connect**
como relying party: descobrir o IdP, redireccionar para ele, receber e validar um
`id_token`, mapear os seus claims para um `Principal`, e fazer **just-in-time
provisioning** da org/utilizador à primeira vista. A *metade* authorization-server é
o ADR 0038; este ADR é a metade *relying party* e, criticamente, **fecha a lacuna de
rotação de JWKS que o ADR 0006 deixou aberta**.

As forças:

- **A rotação de JWKS tem de ser automática e resiliente.** A peça em falta é uma
  cache indexada por `kid` que se refresca por calendário e num miss de `kid`
  desconhecido — nunca um fetch por pedido (uma armadilha de latência e de
  amplificação de DoS), nunca um conjunto estático que fica obsoleto. Quando uma
  chave roda, a verificação tem de continuar a funcionar sem um humano.
- **O login é uma cerimónia, a verificação é uma primitiva.** O fluxo de relying
  party (discovery → authorize+PKCE → callback → validação do `id_token` → mapeamento
  de claims) é mecanismo horizontal; *que* IdPs são confiáveis, *como* os claims
  mapeiam para papéis, e *que* org um novo login integra são a política do produto.
- **JIT provisioning, fail-closed.** Num primeiro login válido, a org e o utilizador
  são criados a partir dos claims verificados (o padrão SSO-Odoo) — mas só através de
  uma regra do produto, nunca confiando num claim não validado para conceder tenancy.
- **Só algoritmos assimétricos, como no ADR 0006.** Só RS256/ES256, nunca `HS*` ou
  `none`; `iss`/`aud`/`exp`/`nbf` validados; `nonce` e `state` vinculam o round-trip;
  o JWKS é buscado por TLS de um issuer em **allowlist** (a preocupação de SSRF que o
  ADR 0006 marcou para a camada de wiring, agora assumida aqui).
- **Fail-closed quando o JWKS está indisponível.** Se um refresh falha *e* o `kid` do
  token é desconhecido, a verificação é **recusada** — uma chave em cache obsoleta mas
  válida ainda pode servir, mas uma chave desconhecida com um JWKS morto nunca é
  deixada passar.

## Decisão

Estender o **`seiva-identity`** com um fluxo de relying party OIDC e uma cache de
JWKS automática e resiliente — o `JwtAuthenticator` continua a funcionar a partir de
um conjunto estático, e uma nova camada acrescenta o fetch+rotação e a cerimónia de
login por cima.

- **Discovery** — um `DiscoveryClient` lê `/.well-known/openid-configuration` de um
  issuer em **allowlist** (só TLS), cacheando os endpoints `jwks_uri`, `authorization`
  e `token`; o documento é cacheado, não re-buscado por login.
- **Rotação automática de JWKS (a lacuna fechada)** — um `JwksCache` indexado por
  `kid` que: (a) refresca por TTL; (b) num miss de verificação para um **`kid`
  desconhecido**, dispara um único refresh limitado (coalescido, para que uma rajada
  seja um fetch); (c) serve **stale-while-revalidate** quando o issuer está
  brevemente inalcançável; (d) **falha fechado** quando o `kid` é desconhecido *e* o
  refresh falha. Isto substitui o `JwkSet` por-valor do ADR 0006 por uma fonte de
  chaves viva e auto-reparadora — com um port `JwksSource` para os testes injectarem
  um conjunto determinista e nenhuma rede.
- **Login authorization-code + PKCE** — um `begin_login` que constrói o URL de
  authorize (com `state`, `nonce`, `code_challenge` PKCE) e um `complete_login` que
  trata o callback: verifica o `state`, troca o code no token endpoint, e valida o
  **`id_token`** devolvido (assinatura via o `JwksCache`, `iss`/`aud`/`exp`/`nbf`, e o
  `nonce` contra o emitido no `begin_login`).
- **Mapeamento claim → `Principal`** — os claims validados do `id_token`/`userinfo`
  mapeiam para o único `Principal { subject, tenant, permissions }` (ADR 0006) através
  de um mapeamento configurado pelo produto (que claim é o subject, o tenant, os
  papéis).
- **JIT provisioning** — um port `ProvisioningHook` que o produto implementa: num
  subject visto pela primeira vez, cria a entrada de org/utilizador/directório (o
  padrão SSO-Odoo «org nascida do 1º login») sob as **regras de entrada de org** do
  produto — o framework nunca concede tenancy a partir de um claim cru.

O cliente de rede entra atrás de uma feature; o `JwksSource`/`DiscoveryClient`/
`ProvisioningHook` são ports com duplos em memória, para que o fluxo de login fique
testável em unidade sem um IdP vivo. O `seiva-oauth` (ADR 0038) pode ele próprio ser
o IdP, fechando o ciclo para o SSO de 1ª parte.

## Alternativas consideradas

- **Manter o `JwkSet` estático e reinjectar na rotação (status quo, ADR 0006).**
  Rejeitado: isso é uma indisponibilidade agendada à espera de acontecer — o IdP
  rotaciona, os tokens falham, um humano corre a apagar o fogo. A rotação automática é
  o mínimo para qualquer SSO real.
- **Buscar o JWKS por pedido.** Rejeitado: acrescenta a latência do IdP a cada
  chamada e torna o IdP num ponto único de falha e num amplificador de DoS. Uma cache
  indexada por `kid` com stale-while-revalidate é ao mesmo tempo mais rápida e mais
  resiliente.
- **Refrescar a cache mas falhar *aberto* quando o JWKS está em baixo.** Rejeitado em
  absoluto: aceitar um token cuja chave não se consegue verificar é o pecado cardeal
  da autenticação. As chaves em cache obsoletas podem servir; um `kid` desconhecido
  com um JWKS morto falha fechado (ADR 0019).
- **Construir o fluxo de login em cada produto por cima do verificador do
  `seiva-identity`.** Rejeitado: isso volta a derivar discovery, PKCE, vínculo de
  `nonce`/`state` e — o mais perigoso — a rotação de JWKS por produto, cada um
  subtilmente diferente. O propósito todo de o ADR 0006 ter deixado um «futuro refresh
  port» era aterrá-lo aqui, uma vez.

## Consequências

- **Performance.** O JWKS e os documentos de discovery são **cacheados**, não buscados
  por pedido (fechando o custo implícito do ADR 0006); os refreshes são coalescidos
  para que uma rajada de troca de chave seja um único fetch; o caminho quente de
  verificação continua a ser o `JwtAuthenticator` em memória. Zero-cost para um
  serviço que não faz SSO.
- **Segurança.** Só RS256/ES256 (nunca `HS*`/`none`); `iss`/`aud`/`exp`/`nbf`, `nonce`
  e `state` todos validados; o JWKS e o discovery são buscados por **TLS** de um
  issuer em **allowlist** (a preocupação de SSRF que o ADR 0006 adiou, agora assumida);
  o JIT provisioning concede tenancy só através da regra de entrada de org do produto,
  nunca de um claim cru. Fail-closed de ponta a ponta (ADR 0019).
- **Resiliência.** A rotação de JWKS é **resiliente**: refresh por TTL + refresh no
  miss de `kid` desconhecido + **stale-while-revalidate** + retry limitado mantêm a
  verificação a funcionar através de uma troca de chave do IdP sem humano; e quando o
  `kid` é desconhecido *e* o JWKS está inalcançável, **falha fechado** em vez de
  confiar num token não verificável — transformando a «dívida aceite» do ADR 0006 numa
  fonte de chaves auto-reparadora.
- O delonix-meet reusa o fluxo de login e monta as suas regras de entrada de org do
  SSO-Odoo como a política do `ProvisioningHook` (org e directório nascidos do 1º
  login), apagando a sua canalização de discovery/rotação feita à mão; toda a futura
  plataforma Seiva ganha SSO externo resiliente como uma configuração, não um build.
- **Não** torna o Seiva num IdP — isso é o authorization server do ADR 0038; este ADR
  é o **relying party** que consome qualquer IdP OIDC (incluindo o do próprio Seiva) e
  finalmente fecha a lacuna de rotação de JWKS que o ADR 0006 abriu.

## Estado da implementação (medido a 2026-12-16, a corrigir a entrada de 2026-12-15)

**A verificação de tokens está ligada de ponta a ponta; a descoberta e a perna de
login não.** A entrada de 2026-12-15 fez três afirmações erradas, cada uma a
nomear como ausente algo que afinal está presente. Fica registado em vez de
corrigido em silêncio, porque o erro tem uma forma que vale a pena guardar: uma
pesquisa pelos nomes da própria Decisão, sem ir ver o que o código à volta já faz.

| a entrada de 2026-12-15 dizia | medido |
| --- | --- |
| «não há `JwkSet`» | `crates/seiva-identity/src/jwt.rs:20,65,77` — guardado por valor, de propósito: o módulo mantém-se sem rede. Corrigido a 2026-12-19 de `:18,52,63`, que **esta fatia** invalidou: o campo `jwks: JwkSet` da linha 52 passou a `keys: Keys`, por isso o conjunto fica agora no braço `Keys::Fixed(JwkSet)` (`:65`) e continua a ser recebido por valor pelo `new` (`:77`) |
| «não roda por `kid`» | `jwt.rs:174` lê o `kid` do cabeçalho e `:178-180` escolhe a chave com `jwks.find(&kid)`, em qualquer dos braços; um `kid` desconhecido é `InvalidToken`. Corrigido a 2026-12-19 de `:142-143`, que esta fatia também invalidou — essas linhas são agora o `with_permission_claim` |
| «um IdP externo não pode ser ligado sem escrever esse código à mão» | pode, exportando o JWKS do IdP para um ficheiro — ver abaixo |

### Construído

- **`OidcConfig`** — `crates/seiva-server/src/lib.rs:230`, lido de
  `SEIVA_OIDC_JWKS_FILE`, `SEIVA_OIDC_ISSUER` e `SEIVA_OIDC_AUDIENCE`, mais os
  nomes opcionais das claims de tenant e de permissões.
- **Um trio parcial faz falhar o arranque** (`resolve_oidc`, `:247`): basta uma
  das três estar definida para o serviço se recusar a arrancar, pelo que uma gralha
  não o pode deixar sem autenticação em silêncio. É a propriedade que mais importa
  a este ADR.
- **Ligado no arranque** — o `build_authenticator` (`:462-479`), que o `serve`
  chama em `:540` (corrigido a 2026-12-19: dizia «ligado no `serve` —
  `:465-472`», e o próprio `serve` começa em `:528`, pelo que as linhas nomeadas
  eram de outra função). Lê o ficheiro JWKS, constrói
  `JwtAuthenticator::from_jwks_json(&jwks, issuer, audience)` e aplica os nomes
  das claims.
- **Escolha de chave por `kid`, validação de `iss`/`aud`/`exp`** — `seiva-identity`.
- **`JwksCache`, `JwksSource` e a política de renovação (2026-12-19)** —
  `crates/seiva-identity/src/jwks.rs`. A cache guarda o conjunto actual atrás de
  um lock de leitura e o `JwtAuthenticator::with_jwks_cache` faz um verificador
  lê-lo a cada pedido, pelo que **uma renovação substitui as chaves de confiança
  com o serviço a correr**: o mesmo token que falha antes de uma rotação passa a
  verificar depois dela, que é o teste que diz que a costura é real e não apenas
  declarada. Treze testes no módulo e dois no verificador.
  - **Um `kid` desconhecido é um aceno, não uma busca.** Qualquer um envia um
    token a nomear uma chave que não existe; se cada um provocasse um pedido, um
    endpoint público seria um amplificador apontado ao fornecedor de identidade,
    a atacá-lo com o endereço e as credenciais do próprio serviço. O
    `note_unknown_kid` regista que se viu um e o `refresh_if_due` pergunta à fonte
    no máximo uma vez por `min_refresh_interval` (cinco minutos por omissão),
    pergunte quem perguntar e quantas vezes forem. Um teste inunda-o com dez mil
    `kid` desconhecidos e mede uma busca.
  - **Nada é recordado por `kid`** — um sinalizador e um instante — porque um
    conjunto indexado por uma string dada pelo atacante é memória sem limite com
    passos a mais.
  - **A verificação nunca espera por uma busca.** O `authenticate` é síncrono e
    está no caminho do pedido; uma busca ali seguraria um pedido na latência de um
    serviço externo, e sob uma inundação seguraria todos. Um token cuja chave
    ainda não se conhece é recusado e a repetição do cliente passa depois da
    renovação: primeiro fechar, depois recuperar.
  - **Uma busca falhada mantém as chaves e não abre a janela**, pelo que um
    fornecedor brevemente inalcançável não deita ninguém fora e a tentativa
    seguinte não fica presa a uma janela feita para uma inundação.
  - **Um conjunto parado é rebuscado ao fim do `max_age`** (uma hora por
    omissão), para que uma rotação que ninguém reporta seja apanhada na mesma.
  - **O conjunto de arranque conta como nunca buscado**, pelo que a primeira
    renovação pergunta sempre: um conjunto copiado à mão para um ficheiro há
    meses é o que tem mais probabilidade de estar velho.

Ou seja: um serviço Seiva **aceita hoje** os tokens de um IdP externo sem se
escrever uma linha — basta exportar o JWKS do emissor para um ficheiro e definir
três variáveis.

### Por construir

- **A descoberta.** Não há `DiscoveryClient`, nem leitura de
  `/.well-known/openid-configuration`, nem `jwks_uri`. O operador copia o JWKS à
  mão, e uma rotação de chave no IdP parte a verificação até alguém o copiar de
  novo.
- **Nada busca.** O `JwksSource` é um porto com um duplo de teste atrás e
  nenhuma implementação HTTP, pelo que as chaves só mudam quando um operador
  chama o `install` ou um produto implementa o porto. A busca pertence à
  descoberta, aqui em baixo, e vai atrás da guarda de saída do ADR 0045 — um
  `jwks_uri` lido de um documento de descoberta é um endereço que ao serviço
  **mandaram** discar.
- **Nada no `seiva-server` guarda uma cache.** O `serve` continua a construir o
  verificador a partir do ficheiro JWKS com `from_jwks_json`, pelo que uma
  composição que queira rotação liga a cache ela própria hoje. A ligação chega
  com a busca; uma cache sem nada que a renove seria um botão que mente.
- **A perna de authorization-code.** Não há `begin_login`/`complete_login`, nem
  tratamento de `state`, `nonce` ou `code_challenge`, nem chamada a `userinfo`,
  nem `ProvisioningHook`. O Seiva verifica um token que outro obteve; não
  autentica uma pessoa.

O estado mantém-se **Aceite** (2026-12-19): o desenho é a direcção acordada. A
Decisão é a descoberta mais a perna de login. Nenhuma está construída, mas a
costura de que ambas precisam — um conjunto de chaves que se substitui com
pedidos em voo, e uma política que impede um `kid` desconhecido de virar carga no
fornecedor de identidade — existe agora e está provada. O que falta é quem a
chame.
