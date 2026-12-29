# Autenticação

> O **sistema de autenticação** integrado do Seiva — verificação primeiro e
> agnóstico ao transporte.

Em vez de te entregar *primitivas* OAuth2/JWT e deixar o resto contigo, o Seiva traz
uma camada de identidade de **negação por omissão** que transforma um token bearer
num `Principal` criptograficamente verificado antes de correr a verificação de
permissão de qualquer rota. O desenho está registado na
[ADR 0006](../adr/0006-identity-and-authentication.md).

## Um `Principal`, um `Authenticator`

Um único módulo sem transporte, `seiva::identity`, detém o modelo para que HTTP e MCP
não possam derivar para auth incompatível:

```rust
pub struct Principal {
    pub subject: String,
    pub tenant: Option<String>,
    pub permissions: BTreeSet<String>,
}

pub trait Authenticator {
    fn authenticate(&self, bearer: &str) -> Result<Principal, AuthError>; // deny by default
}
```

- **`TokenAuthenticator`** — um mapa estático, para dev e testes.
- **`ApiKeyAuthenticator`** — um `X-API-Key` opaco, para quem chama ser um programa.
  Só se guarda o digest SHA-256 da chave.
- **`JwtAuthenticator`** — verifica um OIDC/JWT com a crate auditada `jsonwebtoken`
  (sobre `aws_lc_rs`). Os algoritmos são uma **allowlist apenas de RS256 e ES256** — sem
  segredo partilhado HS\*, nunca `alg: none`. Valida `iss`, `aud`, `exp`, `nbf`
  contra um `JwkSet` injectado, e mapeia claims → `Principal` (`sub` → subject; uma
  claim de tenant configurável; permissões a partir de uma claim configurável, com
  suporte a `scope` delimitado por espaços).

O material de chave é **injectado, não obtido** aqui — a crate mantém-se sem rede e
deterministicamente testável. Ver [rotação de chaves](#rotacao-de-chaves) para
substituir as chaves sem reiniciar.

## Como se comporta no fio

Montado à frente da guarda de permissão por `router_with_auth` /
`router_with_modules`:

| Pedido | Resultado |
| --- | --- |
| **Sem** bearer | tratado como `anonymous()` — rotas públicas servem, rotas guardadas `401` com `WWW-Authenticate` |
| Bearer **inválido** | `401` com `WWW-Authenticate`; depois de demasiados do mesmo endereço, `429` ([segurança](security.md)) |
| Bearer **válido** | `Principal` a partir das claims verificadas; o `#[requires(..)]` da rota é verificado |

## Ligá-lo num serviço

O `seiva::server` lê a config OIDC do ambiente e constrói um `JwtAuthenticator` a
partir do ficheiro JWKS, montando `authn` por ti:

```
SEIVA_OIDC_JWKS_FILE=/etc/seiva/jwks.json
SEIVA_OIDC_ISSUER=https://id.example.com/
SEIVA_OIDC_AUDIENCE=my-api
# optional: SEIVA_OIDC_TENANT_CLAIM, SEIVA_OIDC_PERMISSION_CLAIM
```

Um trio parcial falha o arranque (fail-closed). Um `main` gerado chama
`auth_from_config(&config)`, por isso basta definir as variáveis.

## Chaves de API

Junta o caminho `X-API-Key` ao do bearer na raiz de composição. É consultado
primeiro, e cada chave corresponde ao seu próprio `Principal`:

```rust
let keys = ApiKeyAuthenticator::new()
    .with_key(key, Principal::in_tenant("billing-job", "acme", ["orders.read"]));
let auth = auth_from_config(&config)?.with_api_key(Arc::new(keys));
```

O `ApiKeyAuthenticator` é um mapa em memória. Para procurar as chaves no teu próprio
armazém, implementa `Authenticator` sobre ele.

## Sem JWT

O `seiva` com `default-features = false` e a feature `http` tem o router e o teu próprio `Authenticator`, e
não compila código C. O `JwtAuthenticator`, o `JwksCache` e o `AccessTokenIssuer` estão na feature `jwt`,
que a `server`, ligada por omissão, traz.

## Rotação de chaves

A configuração por ambiente lê o ficheiro JWKS **uma vez, no arranque**: depois de o
teu fornecedor de identidade rodar as chaves, reinicia o serviço com o ficheiro novo.
Para rodar sem reiniciar, constrói tu o autenticador sobre uma `JwksCache`:

```rust
let auth = auth.with_jwks_cache(cache.clone());
// from a worker pass, with your own JwksSource doing the fetch:
let refreshed = cache.refresh_if_due(&source, SystemTime::now());
```

Um token assinado por uma chave desconhecida pede uma actualização, e a `JwksPolicy`
limita a frequência com que ela pode acontecer. O primeiro pedido com uma chave nova é
recusado e a repetição passa. Obtém o conjunto de chaves através da
[guarda de egress](outbound-http.md).

## Palavras-passe

Se o teu produto guarda as suas próprias palavras-passe, o `seiva::auth` tem as duas
verificações:

```rust
// creating the account, in the `application`
PasswordPolicy::default().check(&password, &[&username])?;

// logging in; `stored` is `None` when no account has that username
let login = SharedLoginThrottle::new(store, tenant)
    .authenticate(&hashers, &username, &password, stored.as_deref())
    .await?;
```

- **`PasswordPolicy`** segue o NIST SP 800-63B: 15 caracteres ou mais (8 com
  `with_second_factor()`), nenhuma regra sobre algarismos ou símbolos, e a recusa de
  palavras-passe comuns, repetidas e em sequência, ou quase, e do nome de utilizador. Conhece uma
  lista curta, não as palavras-passe divulgadas; junta as tuas com `refusing`. Está
  também em `seiva_core::password`, para uma `application`.
- **`SharedLoginThrottle`** permite 10 tentativas em 15 minutos por nome de utilizador,
  contadas num armazém que todas as réplicas partilham (feature `ratelimit-redis`). Se o
  armazém não responder, o login é recusado. Passa o nome de utilizador escrito de uma só
  maneira, por exemplo em minúsculas. Quem conhece um nome de utilizador pode gastar as
  tentativas dele e deixar o dono de fora: para o evitar, junta à chave o endereço do
  cliente e mantém um segundo limite, mais largo, só com o nome. O hash corre nas threads de
  bloqueio do tokio, por isso uma vaga de logins não pára os outros pedidos,
  e corre no máximo um por CPU de cada vez, porque cada um ocupa 19 MiB.
- **`authenticate_account`** é a mesma verificação para um só processo, com o bloqueio do
  `LoginThrottle` em memória.

Ambos calculam um hash mesmo quando a conta não existe, por isso nem a resposta nem o seu
tempo dizem que nomes de utilizador existem. O `authenticate_account` ainda o mostra num
caso: um login do dono durante um ataque recomeça essa contagem. Mantém isso no teu endpoint: responde a todos
os `BadCredentials` da mesma maneira.

## Dar entrada a outras aplicações (OAuth 2.1)

Com a feature `oauth-server`, o `seiva::oauth::OAuthServer` deixa uma CLI, outra aplicação ou um job de CI
obter um token do teu serviço. As tabelas estão em `oauth_migrations()` e `refresh_token_migrations()`.

```rust
let store = Arc::new(SqlxOAuthStore::new(pool.clone()));
store.register(&Client::public("cli", "Acme CLI")
    .with_redirect_uri("http://127.0.0.1/callback").with_scope("notes.read")).await?;

let stores = OAuthStores {
    clients: store.clone(), codes: store.clone(), grants: store,
    sessions: Arc::new(SqlxRefreshTokenStore::new(pool)),
};
let oauth = OAuthServer::new(stores, issuer, Arc::new(MyAccounts))
    .trusting(Arc::new(TrustedWorkloads::default().trust(
        Arc::new(github),                        // a JwtAuthenticator: issuer and audience
        "repo:acme/shop:ref:refs/heads/main",    // the exact subject
        Principal::in_tenant("ci:shop", "acme", ["releases.create"]),
    )))
    .router();                                   // merge it beside the modules
```

| Rota | O que faz |
| --- | --- |
| `GET`, `POST /oauth/authorize` | Pede o consentimento à pessoa e envia o código ao cliente |
| `POST /oauth/token` | `authorization_code` com PKCE, `refresh_token`, `client_credentials` e troca de tokens (RFC 8693) |
| `POST /oauth/revoke` | Termina a sessão de um refresh token |
| `GET /oauth/jwks.json` | As chaves que verificam os tokens |

O `MyAccounts` implementa `Accounts`: quem tem sessão iniciada, onde a iniciar, e o que uma pessoa pode fazer
com os âmbitos. Esta última pergunta repete-se em cada refresh. O seu `consent` substitui a página.

- **Um access token não pode ser revogado.** Termina por si, ao fim de 15 minutos por omissão.
- **O `sessions` pode ser o armazém do teu próprio login.** Nenhum aceita um token do outro, e o `revoke_all`
  termina os dois.
- **A página de consentimento precisa de HTTPS**, porque o seu cookie é `Secure`. Alguns browsers também
  aceitam o `localhost`.
- **Atrás da autenticação do serviço, um cliente envia o segredo no formulário.** Essa camada recusa o
  `Authorization: Basic`. Fora dela o servidor aceita os dois, mas então junta tu ao router o limite de
  pedidos, o tempo máximo e os cabeçalhos de segurança.
- **Só um cliente sem URI de redirect recebe `client_credentials`.** Os âmbitos dos outros são o que uma pessoa
  pode aprovar. Para uma máquina, regista um cliente próprio.
- **Autoriza pelas `permissions` do token, não pelo seu `scope`.** O `scope` pode ainda nomear uma permissão que
  a pessoa perdeu.
- **O token de um job de CI pode ser trocado mais de uma vez** até expirar. Dá poucas permissões à confiança.

## Segundos factores, passkeys e aprovisionamento

Estes crates são opcionais, e cada um deixa a política no teu produto:

| Crate | O que acrescenta |
| --- | --- |
| `seiva::auth` | Hashing de palavras-passe com Argon2id, a [política e a verificação do login](#palavras-passe) |
| `seiva::mfa` | Códigos TOTP, códigos de recuperação e step-up |
| `seiva-passkeys` | Passkeys: cerimónias de registo e de autenticação |
| `seiva::oauth` | Um [servidor de autorização](#dar-entrada-a-outras-aplicacoes-oauth-21) OAuth 2.1; os endpoints vêm com `oauth-server` |
| `seiva::scim` | `/Users` e `/Groups` do SCIM 2.0, enviados por um fornecedor de identidade (features `scim` e `http`) |

## Relacionado

- [Sessões](sessions.md) — emitir e rodar os teus próprios tokens
- [Autorização](authorization.md) — ao nível do objecto, `Scoped<T>` fail-closed (BOLA)
- [Segurança](security.md) — a postura mais ampla de segurança por omissão
- [Referência de configuração](../reference/settings.md) — as variáveis OIDC
- [ADR 0006 — Identidade e autenticação](../adr/0006-identity-and-authentication.md)

---

*Parte da [documentação do Seiva](../index.md).*
