# Configuração (12-factor)

Um serviço Seiva lê a sua configuração do ambiente no arranque — um único
`ServerConfig` tipado, validado uma vez, com uma guarda de segurança de produção.
Sem ficheiro de config, sem globais.

## `ServerConfig::from_process_env()`

A raiz de composição chama-o primeiro; perante uma configuração inválida regista em
log e sai com código diferente de zero em vez de arrancar meio-configurado:

```rust
let config = match ServerConfig::from_process_env() {
    Ok(config) => config,
    Err(error) => { tracing::error!(%error, "invalid configuration"); return ExitCode::FAILURE; }
};
```

Variáveis centrais:

- **`SEIVA_HTTP_ADDR`** — o endereço de escuta (p. ex. `0.0.0.0:8080`). Sem ele, o
  `PORT` escuta em todas as interfaces nessa porta, como esperam as plataformas de
  alojamento; sem nenhum dos dois, o serviço escuta em `127.0.0.1:8080`.
- **`APP_ENV`** — o ambiente (`development` / `staging` / `production`). Conduz a guarda de
  segurança de produção `AppEnv`: a produção recusa predefinições inseguras que são
  aceitáveis em desenvolvimento.
- **`SEIVA_SHUTDOWN_DRAIN_SECS`** — o atraso de drenagem no encerramento. Com
  `SIGTERM`, `/health/ready` passa logo a `503`, mas o serviço continua a servir
  durante estes segundos enquanto o Kubernetes retira o pod dos endpoints (o que
  acontece de forma assíncrona), e só depois deixa de aceitar ligações e termina os
  pedidos em curso. Por omissão `5` fora de desenvolvimento, `0` em
  desenvolvimento; `0` desactiva-o.

A postura de transporte também tem variáveis: as origens permitidas, o limite de taxa, o
proxy de confiança, os docs públicos e os limites de tempo. O `main` gerado passa-as como
`config.security`. Ver a [referência de definições](../reference/settings.md).

## As tuas próprias definições

Lê as variáveis do teu módulo com o mesmo crate. Implementa `FromEnv` para uma struct, e
o `seiva::config::load()` indica todas as variáveis em falta ou erradas de uma vez, no
arranque:

```rust
struct MailConfig { host: String, port: u16 }

impl FromEnv for MailConfig {
    fn from_env(env: &mut EnvReader) -> Option<Self> {
        let host = env.require_var("SMTP_HOST");
        let port = env.optional_parsed("SMTP_PORT", 587);
        Some(Self { host: host?, port: port? })
    }
}
```

## Autenticação (OIDC/JWT)

O servidor constrói um `JwtAuthenticator` quando as variáveis OIDC estão definidas;
um conjunto parcial falha o arranque (fail-closed):

- **`SEIVA_OIDC_JWKS_FILE`** — o JWKS contra o qual verificar os tokens;
- **`SEIVA_OIDC_ISSUER`**, **`SEIVA_OIDC_AUDIENCE`** — claims validadas;
- substituições opcionais do nome da claim para tenant e permissões.

Ver [Autenticação](authentication.md).

## Camada de dados

O esquema do projecto, `schema/<project>.schema`, nomeia as bases de dados do
projecto em qualquer camada de dados (ADR 0055). O seu `datasource db` é a base de
dados do monólito, lida de **`DATABASE_URL`** num projecto novo. A base de dados
própria de um módulo separado é o `datasource <module>`, lido de
**`<MODULE>_DATABASE_URL`** (`ORDERS_DATABASE_URL`). O DORM só lê o seu DSN de
**`DELONIX_ORM_DSN`**: o `seiva db` exporta com esse nome a variável que o
`datasource db` nomeia, para as ferramentas DORM que corre, e um esquema sem `url`
(projectos mais antigos) continua a querer dizer `DELONIX_ORM_DSN`. Ver
[a camada de dados](data-layer/index.md) e [múltiplas bases de dados](data-layer/multiple-databases.md).

## A postura twelve-factor

A configuração é ambiente, não código: o mesmo binário corre em dev e prod com
ambiente diferente. A imagem gerada define `APP_ENV=production` e
`SEIVA_HTTP_ADDR=0.0.0.0:8080`, e a plataforma injecta os segredos — nada é embutido.
A lista completa de variáveis está na [referência de definições](../reference/settings.md).

## Relacionado

- [A aplicação e a raiz de composição](transport/application-and-composition.md)
- [Referência de definições](../reference/settings.md) · [Desempenho e cloud-native](performance.md)

---

*Parte da [documentação do Seiva](../index.md).*
