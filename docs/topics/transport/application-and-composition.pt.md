# A aplicação e a raiz de composição

A **raiz de composição** é `apps/<name>-api` — o `main` do serviço. É o único sítio
que escolhe adaptadores concretos e monta os módulos numa aplicação em execução.
Não contém lógica de negócio.

## O que o `main` faz

```rust
#[tokio::main(flavor = "multi_thread")]
async fn main() -> ExitCode {
    observability::init();                            // structured JSON logs
    let config = match ServerConfig::from_process_env() {
        Ok(config) => config,
        Err(error) => { tracing::error!(%error, "invalid configuration"); return ExitCode::FAILURE; }
    };
    let health = Health::starting();
    let security = config.security.clone();           // CORS, rate limit, docs, timeouts
    let auth = match auth_from_config(&config) {      // JWTs, when SEIVA_OIDC_* is set
        Ok(auth) => auth,
        Err(error) => { tracing::error!(%error, "invalid authentication"); return ExitCode::FAILURE; }
    };
    if let Some(report) = seiva::http::route_collision_report() {
        tracing::error!("seiva: {report}");           // two facades on one path
        return ExitCode::FAILURE;
    }
    let modules = Router::new();
    // seiva:module-merges (managed by the seiva CLI)
    // seiva:extensions (managed by the seiva CLI)
    let app = router_with_modules(health.clone(), &security, auth, modules);
    match serve_router_with_drain(
        config.http_addr, app, health, config.shutdown_drain, shutdown_signal(),
    ).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => { tracing::error!(%error, "serve failed"); ExitCode::FAILURE }
    }
}
```

As peças de runtime vêm de `seiva::server`: o serve loop, a
[configuração](../configuration.md) 12-factor, a [observabilidade](../observability.md)
e um esvaziamento gracioso em `SIGTERM` (a prontidão passa a `503`, o listener
continua a servir durante o atraso de drenagem, e depois os pedidos em curso terminam). A
superfície do framework — `/health/live`, `/health/ready`, `/openapi.json`, `/docs` — é montada por `router_with_modules`. A consola de
administração (`/admin`) **não** faz parte desta superfície: é uma extensão
opcional (`seiva::console_admin`, ADR 0008) que uma raiz de composição monta
explicitamente com `seiva::console_admin::mount(modules)`, antes das camadas do framework.

## Fundir módulos (ligado automaticamente)

O router gerado de cada módulo é fundido em `modules` **antes** de as camadas do
framework o envolverem (a regra em [middleware e camadas](middleware-layers.md)).
Não fazes isto à mão: `seiva module new` insere a fusão (e as dependências do
módulo) nas âncoras geridas, escolhendo os adaptadores em memória:

```rust
let notes_repo = notes_infrastructure::InMemoryRecordRepository::new();
let _ = notes_infrastructure::load_seed(&notes_repo).await;      // seed/, on every boot
let notes_controller = notes_interface::NotesController::new(
    notes_repo.clone(),
    notes_infrastructure::CounterIdGenerator::default(),
    notes_infrastructure::DirectUnitOfWork,
    notes_infrastructure::LoggingEventPublisher,
);
if load_demo {                                                   // demo/, in development
    let _ = notes_interface::load_demo(&notes_controller).await;
}
let modules = modules.merge(notes_interface::notes_router(notes_controller));
```

Um módulo lite é um só crate, por isso os caminhos são `notes::interface::…` e
`notes::infrastructure::…`; o resto é igual.

Para persistir, liga uma pool e troca estes quatro adaptadores pelo teu repositório sqlx,
um gerador de ids a sério, o `SqlxUnitOfWork` e o `SqlxOutboxPublisher` (ver
[a camada de dados](../data-layer/index.md)). Os workers, como o relay da outbox, também
arrancam aqui. A raiz de composição é o único sítio que nomeia um adaptador concreto.

## Emitir contratos

O mesmo binário pode imprimir o seu próprio contrato em vez de servir:
`SEIVA_EMIT=openapi` (ou `proto`) fá-lo emitir o documento a partir dos seus
módulos ligados e sair — que é como `seiva openapi`/`seiva proto` documentam o
*teu* projecto (ver [documentos de API](../api-documents.md)).

## Relacionado

- [Middleware e camadas](middleware-layers.md) · [Configuração](../configuration.md)
- [Controladores e encaminhamento](controllers-and-routing.md) · [Observabilidade](../observability.md)

---

*Parte da [documentação do Seiva](../../index.md).*
