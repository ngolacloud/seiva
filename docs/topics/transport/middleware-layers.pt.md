# Middleware e a pilha de camadas

Cada serviço Seiva envolve as suas rotas numa pilha fixa de middleware de
transporte, aplicada por `router_with_modules`. A ordem é deliberada e segura por
omissão.

## A ordem (a mais externa primeiro)

```
request_id → security_headers → authn → rate limit → CORS → timeout → body-size limit → route
```

- **`request_id`** e **`security_headers`** são as camadas **mais externas** de
  propósito: cada resposta carrega um id de correlação e os cabeçalhos seguros (CSP,
  `nosniff`, HSTS, …) **mesmo quando uma camada externa faz curto-circuito** — um
  `429` do rate-limit, um `401` de auth, um preflight CORS. (Montado dentro do
  limitador de taxa, um `429` saiu uma vez nu — medido e corrigido.)
- **`authn`** fica dentro das camadas de cabeçalhos (para que um `401` ainda os
  carregue) mas **fora** das rotas (para que corra antes do `permission_guard` de
  cada rota). Ver [Autenticação](../authentication.md).
- **rate limit** (300 pedidos por minuto por cliente), **CORS** (só quando as origens
  estão configuradas), o **limite de tempo** (30 s até a resposta começar, depois `408`)
  e o **limite de tamanho do corpo** (1 MiB, depois `413`) seguem-se.

## A única regra que importa: fundir antes de aplicar as camadas

O `Router::layer` do axum envolve apenas as rotas já presentes. Por isso, fundir as
rotas de um módulo *depois* de aplicar as camadas deixá-las-ia **fora** de todo o
middleware — sem authn, sem cabeçalhos de segurança, sem rate limit.
`router_with_modules` funde os módulos **primeiro** e depois aplica as camadas — a
única ordem que aplica as garantias do framework às rotas dos módulos:

```rust
let modules = Router::new().merge(notes_interface::notes_router(/* … */));
let app = router_with_modules(health.clone(), &security, auth, modules);
```

`seiva module new` liga automaticamente cada módulo neste construtor, por isso
acertas na ordem por omissão. Ver
[a aplicação e a raiz de composição](application-and-composition.md).

## Configurar a postura

`HttpSecurity` controla as defesas ao nível do transporte (OWASP API8). Um `main` gerado
tira-o de `config.security`, por isso ajusta-lo com variáveis e não com código:
`SEIVA_CORS_ALLOWED_ORIGINS`, `SEIVA_RATE_LIMIT_MAX_REQUESTS`,
`SEIVA_TRUST_FORWARDED_FOR`, `SEIVA_REQUEST_TIMEOUT_SECS` e `SEIVA_EXPOSE_DOCS`
([definições](../../reference/settings.md)). Os cabeçalhos de resposta estão sempre
ligados. A opção por omissão é segura e de mesma-origem. Ver [Segurança](../security.md).

## Limitar uma rota cara

Um limite mais apertado para um caminho, por cima dos anteriores (ADR 0026):

```rust
let modules = with_route_controls(
    modules,
    RouteControls::new().route(
        "/v1/reports",
        RouteLimit::new().timeout(Duration::from_secs(5)).max_in_flight(8),
    ),
);
```

## Relacionado

- [A aplicação e a raiz de composição](application-and-composition.md)
- [Segurança](../security.md) · [Autenticação](../authentication.md)

---

*Parte da [documentação do Seiva](../../index.md).*
