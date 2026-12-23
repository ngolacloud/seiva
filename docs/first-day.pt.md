# O teu primeiro dia no Delonix Seiva

Esta página é para quem vem de uma framework de backend dinâmica — FastAPI,
Django, Rails, Express, Laravel — e quer orientar-se no Seiva num dia de
trabalho. Mapeia cada hábito comum para o seu equivalente no Seiva, diz o que já
funciona hoje, e é honesta sobre o que ainda falta.

> **Estado: medido contra a 0.4.0 a 2026-12-15**, com o CLI instalado do
> crates.io para um `CARGO_HOME` limpo (`cargo install seiva-cli --locked`). Cada
> ✅ abaixo foi corrido e teve o código de saída lido; um ⏳ está desenhado e não
> está ligado ponta-a-ponta.

## O modelo mental

| Um hábito que tens | No Seiva | Porquê a diferença |
| --- | --- | --- |
| Um decorador de rota numa função (`@post("/notes")`) | Um método numa *facade* (`#[seiva_core::facade]`); a rota é gerada do descritor | O contrato é a fonte da verdade; o transporte é derivado, não escrito à mão |
| Um modelo de corpo tipado | `Valid<T>` + `impl Validate` | Validação rigorosa à entrada; uma recusa é um problema `422` RFC 9457 |
| `Depends(get_db)` por rota | Portas (`UnitOfWork`, `IdGenerator`, `EventPublisher`, `Clock`) injectadas no construtor do serviço da camada `application` | Injecção estática, verificada em compilação, trocável por *test doubles* (`seiva-core`) |
| `/docs` (Swagger UI) e `/redoc` automáticos | `GET /docs` (Swagger UI), `/redoc` (ReDoc) e `/scalar` (Scalar) sobre o `/openapi.json` do serviço | ✅ hoje |
| Um `/openapi.json` automático | `GET /openapi.json`, gerado de **todas** as fachadas montadas (descobertas em tempo de link) | ✅ hoje |
| `HTTPException` | `Problem` (RFC 9457 `application/problem+json`) | Um formato só, que carrega o `request_id` de correlação |
| Uma flag de recarga no servidor de desenvolvimento (`--reload`) | O `seiva start`, que recompila e reinicia à mudança quando há `cargo watch` | ✅ hoje |

## Os primeiros dez minutos

```bash
cargo install seiva-cli --locked   # ✅ 66 s para um CARGO_HOME limpo
seiva project new demo             # ✅ workspace: seiva.toml, apps/demo-api, shared/kernel, modules/
cd demo
seiva module new notes             # ✅ as cinco camadas: facade, domain, application, infrastructure, interface
cargo build                        # ✅ 251 s a frio, directamente do crates.io — sem patch, sem git
cargo test                         # ✅ 18 s
seiva lint                         # ✅ a fitness function: recusa dependências proibidas entre camadas
seiva openapi                      # ✅ imprime o OpenAPI 3.1 deste projecto, lido das fachadas dele
seiva start                        # ✅ serve em 127.0.0.1:8080 (hot-reload quando há `cargo watch`)
```

Com o servidor de pé, o `GET /health/live` e o `GET /health/ready` respondem
`200`, o `GET /openapi.json` responde `200` com `openapi: 3.1.0`, e o `/docs`, o
`/redoc` e o `/scalar` são as referências interactivas. O `GET /v1/notes`
responde `401` `problem+json`: a guarda nega por omissão, e ainda ninguém se
autenticou. Acrescenta `-H "Authorization: Bearer $(seiva token)"` ao `curl` e responde
`200`: um servidor corrido pelo `seiva start` confia no token deste projecto
([ADR 0059](adr/0059-development-token.md)). A 0.4.0 publicada ainda não o tem.

O `seiva openapi`, o `seiva routes` e o `seiva proto` constroem o projecto e
correm o composition root dele para ler as **suas próprias** fachadas, por isso o
primeiro deles paga um build; depois do `cargo build` acima, cada um responde em
cerca de um segundo.

Os tempos foram medidos a 2026-12-15, numa máquina só: leia-os como ordem de
grandeza, não como benchmark. A maior parte dos 251 s do primeiro build é
descarregar e compilar a árvore de dependências — uma reconstrução com o registo
já em cache leva 87 s, e **64 desses 87 s são o `aws-lc-sys`**, a biblioteca de
cripto em C por trás do backend que a `jsonwebtoken` 10 obriga um projecto a
escolher e que o Seiva fixa em `aws_lc_rs`. É compilada uma vez e fica em cache.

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
  rota guardada sem principal responde `401`, nunca admite.
- **Posse por tenant** (`Principal::require_owns`) para autorização ao nível do
  objecto (BOLA).
- **Dois formatos de módulo**: cinco crates, ou cinco camadas num só crate
  (`--shape lite`, no `main` e não na 0.4.0).
- **Cabeçalhos de segurança** por omissão (CSP, HSTS, `nosniff`,
  `X-Frame-Options`) e **CORS** por allowlist explícita.
- **Rate limiting** por cliente, com `Retry-After`.
- **Lockout de autenticação** (`seiva::auth::LoginThrottle`) e hashing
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
| Etiquetas de maturidade por crate, para o workspace | ⏳ por fechar |

## Leitura a seguir

- [`quickstart.pt.md`](quickstart.md) — o arranque passo a passo.
- [`architecture.pt.md`](architecture.md) — as cinco camadas, as portas e as fitness functions.
- [`cheatsheet`](reference/cheatsheet.md) — todos os comandos, e o que mudou desde a 0.4.0.
- [`progress.pt.md`](progress.md) — o diário de engenharia, fase a fase.
