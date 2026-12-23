# Definições e ambiente

O Seiva é configurado inteiramente através do ambiente (12-factor). Esta é a lista
completa das variáveis que o framework e a CLI lêem.

## O serviço (`ServerConfig`, lido no arranque)

| Variável | Significado |
| --- | --- |
| `SEIVA_HTTP_ADDR` | O endereço de escuta, e.g. `0.0.0.0:8080`. |
| `APP_ENV` | `development` ou `production`; conduz a guarda de segurança de produção `AppEnv` (produção recusa valores por omissão só-de-dev). |
| `SEIVA_REQUEST_TIMEOUT_SECS` | Quanto tempo, em segundos inteiros, pode demorar um pedido até a resposta começar; passado o limite responde `408`. O corpo conta, por isso aumenta-o para carregamentos em ligações lentas, ou envia partes mais pequenas. Uma resposta já em curso não é cortada. Por omissão `30`; `0` impede o arranque. |
| `SEIVA_HTTP_HEADER_TIMEOUT_SECS` | Quanto tempo, em segundos inteiros, um cliente tem para enviar o cabeçalho completo de um pedido; depois a ligação é fechada. Fecha também uma ligação parada, por isso mantenha-o acima do tempo de inactividade do balanceador à frente (60 s na maioria). Por omissão `75`; de `1` a `3600`, qualquer outro valor impede o arranque. |
| `SEIVA_SHUTDOWN_DRAIN_SECS` | Atraso de drenagem, em segundos inteiros, no `SIGTERM`/Ctrl-C: `/health/ready` passa logo a `503` (`/health/live` mantém-se `200`), mas o listener continua a servir durante este tempo, para o orquestrador tirar o pod de rotação antes de as ligações serem recusadas; depois os pedidos em curso terminam. Por omissão `5` (staging/produção), `0` em desenvolvimento; `0` desactiva-o. Mantém-no bem abaixo de `terminationGracePeriodSeconds`. |

Uma configuração inválida ou incompleta faz o arranque falhar (o serviço regista e
sai com código não-zero) em vez de arrancar meio-configurado. Ver
[Configuração](../topics/configuration.md).

## Autenticação (OIDC/JWT)

O servidor constrói um `JwtAuthenticator` quando estas estão definidas; um
conjunto parcial faz o arranque falhar (fail-closed).

| Variável | Significado |
| --- | --- |
| `SEIVA_OIDC_JWKS_FILE` | Caminho para o JWKS usado para verificar tokens. |
| `SEIVA_OIDC_ISSUER` | `iss` esperado. |
| `SEIVA_OIDC_AUDIENCE` | `aud` esperado. |
| `SEIVA_OIDC_TENANT_CLAIM` | Claim que guarda o inquilino (opcional; por omissão `tenant`). |
| `SEIVA_OIDC_PERMISSION_CLAIM` | Claim que guarda as permissões (opcional; por omissão `permissions`, com `scope` delimitado por espaços suportado). |

Ver [Autenticação](../topics/authentication.md).

O `SEIVA_TLS_CERT_FILE`, `_KEY_FILE`, `_CLIENT_CA_FILE`, `_CLIENT_AUTH` e `_CRL_FILE`
configuram o TLS mútuo num serviço que serve com `serve_router_mtls_with_drain`
(feature `mtls`, ADR 0047). Um serviço que fosse servir HTTP simples com um deles
definido, sem o ter lido, recusa-se a arrancar.

## Camada de dados

Os nomes vêm dos blocos `datasource` do esquema do projecto (ADR 0055), seja qual
for a camada de dados.

| Variável | Significado |
| --- | --- |
| `DATABASE_URL` | A base de dados do monólito: o `datasource db` do `schema/<project>.schema` de um projecto novo. Lida pelo sqlx, pelo SeaORM e pelo `seiva db init` (sqlx); para o DORM, o `seiva db` passa-a como `DELONIX_ORM_DSN`. |
| `<MODULE>_DATABASE_URL` | A base de dados própria de um módulo separado (`ORDERS_DATABASE_URL`): o `datasource <module>`, que o `seiva service add` escreve no esquema e no `compose.yaml` do serviço. |
| `DELONIX_ORM_DSN` | O único nome de onde o runtime e a CLI do DORM lêem o DSN — uma string libpq para PostgreSQL/CockroachDB (`host=… dbname=…`) ou um URL para MySQL (`mysql://…`). É também o que quer dizer um esquema sem `url` (projectos mais antigos). |

Ver [a camada de dados](../topics/data-layer/index.md) e [múltiplas bases de dados](../topics/data-layer/multiple-databases.md).

## CLI / ferramentas

| Variável | Significado |
| --- | --- |
| `SEIVA_EMIT` | Define como `openapi` ou `proto` para fazer a raiz de composição imprimir esse documento e sair em vez de servir (como `seiva openapi`/`proto` documentam um projecto). |
| `SEIVA_FRAMEWORK_DIR` | Sobrepõe o checkout do framework para onde aponta o `[patch.crates-io]` provisório de um projecto gerado (até os crates serem publicados). |
| `SEIVA_DORM_BIN` | O binário da CLI `dorm` a que `seiva db` delega (senão `dorm` no `PATH`). |
| `SEIVA_DORM_DIR` | Um checkout local do DORM para o patch provisório da camada de dados (senão o irmão `../DORM`; ausente → resolve o DORM a partir do crates.io). |

## Relacionado

- [Configuração (guia de tópico)](../topics/configuration.md) · [A CLI `seiva`](cli.md)

---

*Parte da [documentação do Seiva](../index.md).*
