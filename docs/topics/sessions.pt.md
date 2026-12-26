# Sessões

Os serviços Seiva são **baseados em tokens** por omissão, não em sessões — o que é a
predefinição certa para uma API.

## Prefere tokens

Um pedido autentica-se com um token bearer, verificado por pedido num `Principal`
([Autenticação](authentication.md)). Nenhum armazém de sessões é consultado
a cada pedido — o token carrega a identidade e o serviço mantém-se sem estado, que é o que lhe permite escalar horizontalmente e implementar como um
único binário sem sessões aderentes.

## Emitir os teus próprios tokens

Quando é outro fornecedor de identidade a autenticar os utilizadores, só verificas os
tokens dele. Quando o teu serviço **é** o fornecedor de identidade, o `seiva::identity`
emite-os: um token de acesso curto (um JWT assinado) e um refresh token que o renova.

```rust
let sessions = RefreshTokens::new(SqlxRefreshTokenStore::new(pool), clock, RefreshPolicy::default());
let issuer = AccessTokenIssuer::from_ec_pem(&pem, "https://id.example.com", "my-api")?;

// after the password (and any second factor) checked out:
let pair = sessions.issue("user-7", Some("acme"), Some("Ana's phone")).await?;
let access_token = issuer.mint(&pair, &["orders.read".to_owned()])?;

// when the access token expires, the client presents pair.refresh_token:
let pair = sessions.rotate(&presented).await?;
```

- **Um refresh token serve uma vez.** O `rotate` gasta-o e devolve o seguinte.
  Apresentar de novo um token gasto quer dizer que foi roubado, por isso toda a sessão
  é revogada.
- **Valores por omissão** (`RefreshPolicy`): 15 minutos para o token de acesso, 14 dias
  para o refresh token, 90 dias para a sessão, por mais que seja renovada.
- **Termina a sessão** com `sessions.revoke(pair.family_id)`, ou
  `sessions.revoke_all("user-7")` para todos os dispositivos. Um token de acesso já
  emitido continua válido até expirar.
- **Publica as chaves** com `issuer.jwks()`, para que outros serviços verifiquem os
  tokens; o `issuer.authenticator()` verifica-os no mesmo processo.

O `SqlxRefreshTokenStore` (em `seiva::persistence::sqlx`) guarda as sessões em Postgres, só com
um hash de cada token. Cria a tabela com `refresh_token_migrations()`, e apaga de vez em
quando as sessões terminadas com `purge_ended(now)`. Os testes usam o
`InMemoryRefreshTokenStore` do `seiva-core`.

## Ligações de longa duração

Um WebSocket dura mais do que o pedido que o autenticou. O
`JwtAuthenticator::authenticate_until` devolve, com o `Principal`, o momento em que o
token expira, para que a ligação feche com a sessão. Ver [Tempo real](real-time.md).

## Quando precisas genuinamente de estado de sessão

Alguns fluxos têm estado (um assistente de vários passos, um carrinho de compras).
Modela esse estado como **dados** — uma linha que o teu módulo detém, com chave no
subject do `Principal` — através da camada de dados normal, não de um objecto de sessão
mágico. Assim é migrado, consultado e autorizado como quaisquer outros dados, e
sobrevive a um reinício.

> Âmbito: o Seiva não tem um auxiliar de sessão por cookie. Um cliente de navegador que
> guarde o refresh token num cookie define-o e lê-o num handler teu.

## Relacionado

- [Autenticação](authentication.md) · [Configuração](configuration.md)
- [ADR 0035 — Refresh tokens rotativos](../adr/0035-refresh-tokens.md)

---

*Parte da [documentação do Seiva](../index.md).*
