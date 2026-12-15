# O teu primeiro dia no Delonix Seiva

Esta página é para quem vem de uma framework de backend dinâmica — FastAPI,
Django, Rails, Express, Laravel — e quer orientar-se no Seiva num dia de
trabalho. Mapeia cada hábito comum para o seu equivalente no Seiva, diz o que já
funciona hoje, e é honesta sobre o que ainda falta.

> **Estado: medido contra a 0.3.0 a 2026-12-15**, com o CLI instalado do
> crates.io para um `CARGO_HOME` limpo (`cargo install seiva-cli --locked`). Cada
> ✅ abaixo foi corrido e teve o código de saída lido; um ⏳ está desenhado e não
> está ligado ponta-a-ponta.

## O modelo mental

| Um hábito que tens | No Seiva | Porquê a diferença |
| --- | --- | --- |
| Um decorador de rota numa função (`@post("/notes")`) | Um método numa *facade* (`#[seiva::facade]`); a rota é gerada do descritor | O contrato é a fonte da verdade; o transporte é derivado, não escrito à mão |
| Um modelo de corpo tipado | `Valid<T>` + `impl Validate` | Validação rigorosa à entrada; uma recusa é um problema `422` RFC 9457 |
| `Depends(get_db)` por rota | Portas (`UnitOfWork`, `IdGenerator`, `EventPublisher`, `Clock`) injectadas no construtor do serviço da camada `application` | Injecção estática, verificada em compilação, trocável por *test doubles* (`seiva-testing`) |
| `/docs` (Swagger UI) e `/redoc` automáticos | `GET /docs` (Swagger UI), `/redoc` (ReDoc) e `/scalar` (Scalar) sobre o `/openapi.json` do serviço | ✅ hoje |
| Um `/openapi.json` automático | `GET /openapi.json`, gerado de **todas** as fachadas montadas (descobertas em tempo de link) | ✅ hoje |
| `HTTPException` | `Problem` (RFC 9457 `application/problem+json`) | Um formato só, que carrega o `request_id` de correlação |
| Uma flag de recarga no servidor de desenvolvimento (`--reload`) | O `seiva start`, que recompila e reinicia à mudança quando há `cargo watch` | ✅ hoje |

## Os primeiros dez minutos

```bash
cargo install seiva-cli --locked   # ✅ 61 s para um CARGO_HOME limpo
seiva project new demo             # ✅ workspace: seiva.toml, apps/demo-api, shared/kernel, modules/
cd demo
seiva module new notes             # ✅ as cinco camadas: facade, domain, application, infrastructure, interface
cargo build                        # ✅ 69 s, directamente do crates.io — sem patch, sem git
cargo test                         # ✅ 9 s
seiva lint                         # ✅ a fitness function: recusa dependências proibidas entre camadas
seiva openapi                      # ✅ imprime o OpenAPI 3.1 das fachadas ligadas
seiva start                        # ✅ serve em 127.0.0.1:8080 (hot-reload quando há `cargo watch`)
```

Com o servidor de pé, o `GET /health/live` responde `200`, o `GET /openapi.json`
responde `200`, e o `http://localhost:8080/docs` é a referência interactiva. Os
tempos acima foram medidos a 2026-12-14, com cache fria, numa máquina só: leia-os
como ordem de grandeza, não como benchmark.

Um *módulo* é um módulo de **negócio**, e só um projecto `api` aloja um
([ADR 0024](adr/0024-project-kinds.md)). Um projecto criado com
`--kind worker`, `--kind gateway` ou `--kind event` estende-se no
`apps/<projecto>-api/src/main.rs`.

## O que já tens, em forma de produção

- **Erros RFC 9457** (`problem+json`) com `X-Request-Id` ponta-a-ponta.
- **Um middleware de autenticação que nega por omissão**
  ([ADR 0006](adr/0006-identity-and-authentication.md)): `Authorization:
  Bearer`, uma `X-API-Key` opaca e — com a feature `mtls` — um certificado de
  cliente verificado. O autenticador é a única autoridade sobre a identidade;
  nenhum cabeçalho ou campo do corpo define o sujeito, o tenant ou as permissões.
- **Uma guarda de permissões que nega por omissão** (`permission_guard`): uma
  rota guardada sem principal responde `403`, nunca admite.
- **Posse por tenant** (`Principal::require_owns`) para autorização ao nível do
  objecto (BOLA).
- **Cabeçalhos de segurança** por omissão (CSP, HSTS, `nosniff`,
  `X-Frame-Options`) e **CORS** por allowlist explícita.
- **Rate limiting** por cliente, com `Retry-After`.
- **Lockout de autenticação** (`seiva_auth::LoginThrottle`) e hashing
  **Argon2id**.
- **Health** como `Starting / Ready / Draining`, mapeável ao `liveness` e ao
  `readiness` do Kubernetes, com **graceful shutdown** (o SIGTERM drena o que
  está em curso).
- **Configuração 12-factor** validada no arranque, com guarda contra atalhos de
  desenvolvimento em produção.
- **Uma aplicação gerada que é um servidor a sério**, não um esqueleto: a raiz de
  composição em `apps/<projecto>-api/src/main.rs` monta as fachadas dos módulos e
  serve-as.

## O que ainda falta

| Lacuna | Estado |
| --- | --- |
| Um mapa de erros por campo no `Valid<T>` — hoje uma recusa carrega uma mensagem só. O `ValidationError` é `#[non_exhaustive]`, portanto o mapa entra sem quebrar nada | ⏳ desenhado |
| O `seiva openapi` introspeccionar as fachadas do **teu** projecto: o runtime descobre-as em tempo de link, por isso o CLI isolado só vê o que ele próprio linka | limitação inerente, documentada |
| Etiquetas de maturidade por crate, para o workspace | ⏳ por fechar |

## Leitura a seguir

- [`quickstart.pt.md`](quickstart.md) — o arranque passo a passo.
- [`architecture.pt.md`](architecture.md) — as cinco camadas, as portas e as fitness functions.
- [`progress.pt.md`](progress.md) — o diário de engenharia, fase a fase.
