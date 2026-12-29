# Definições e ambiente

O Seiva é configurado inteiramente através do ambiente (12-factor). Esta é a lista
completa das variáveis que o framework e a CLI lêem.

## O serviço (`ServerConfig`, lido no arranque)

| Variável | Significado |
| --- | --- |
| `SEIVA_HTTP_ADDR` | O endereço de escuta, e.g. `0.0.0.0:8080`. |
| `PORT` | Só uma porta, como a definem as plataformas de alojamento: escuta em `0.0.0.0` nessa porta. Usado só quando `SEIVA_HTTP_ADDR` não está definido. Sem nenhum dos dois, o serviço escuta em `127.0.0.1:8080`. |
| `APP_ENV` | `development`, `staging` ou `production` (por omissão, quando não está definida); conduz a guarda de segurança de produção `AppEnv` (produção recusa valores por omissão só-de-dev). Os dados de demonstração só carregam em desenvolvimento. O `seiva start` define `development`. |
| `SEIVA_REQUEST_TIMEOUT_SECS` | Quanto tempo, em segundos inteiros, pode demorar um pedido até a resposta começar; passado o limite responde `408`. O corpo conta, por isso aumenta-o para carregamentos em ligações lentas, ou envia partes mais pequenas. Uma resposta já em curso não é cortada. Por omissão `30`; `0` impede o arranque. |
| `SEIVA_HTTP_HEADER_TIMEOUT_SECS` | Quanto tempo, em segundos inteiros, um cliente tem para enviar o cabeçalho completo de um pedido; depois a ligação é fechada. Fecha também uma ligação parada, por isso mantém-no acima do tempo de inactividade do balanceador à frente (60 s na maioria). Por omissão `75`; de `1` a `3600`, qualquer outro valor impede o arranque. |
| `SEIVA_SHUTDOWN_DRAIN_SECS` | Atraso de drenagem, em segundos inteiros, no `SIGTERM`/Ctrl-C: `/health/ready` passa logo a `503` (`/health/live` mantém-se `200`), mas o listener continua a servir durante este tempo, para o orquestrador tirar o pod de rotação antes de as ligações serem recusadas; depois os pedidos em curso terminam. Por omissão `5` (staging/produção), `0` em desenvolvimento; `0` desactiva-o. Mantém-no bem abaixo de `terminationGracePeriodSeconds`. |
| `SEIVA_SHUTDOWN_GRACE_SECS` | Quanto tempo, em segundos inteiros, as ligações abertas têm para terminar depois do atraso de drenagem. As que restam, como um fluxo de eventos, são então fechadas e contadas no log. Por omissão `20`; de `1` a `86400`, qualquer outro valor impede o arranque. Somado ao atraso de drenagem, mantém-no abaixo de `terminationGracePeriodSeconds`. |

Uma configuração inválida ou incompleta faz o arranque falhar (o serviço regista e
sai com código não-zero) em vez de arrancar meio-configurado. Ver
[Configuração](../topics/configuration.md).

## Segurança HTTP

Um `main` gerado aplica-as através de `config.security`.

| Variável | Significado |
| --- | --- |
| `SEIVA_CORS_ALLOWED_ORIGINS` | Origens, separadas por vírgulas, de onde um navegador pode chamar, e.g. `https://app.example.com`. Sem ela: só a mesma origem. |
| `SEIVA_RATE_LIMIT_MAX_REQUESTS` | Pedidos por cliente em cada janela. Por omissão `300`; `0` desliga o limitador. |
| `SEIVA_RATE_LIMIT_WINDOW_SECS` | Duração da janela, em segundos. Por omissão `60`. |
| `SEIVA_TRUST_FORWARDED_FOR` | `true` conta os clientes pelo `X-Forwarded-For`. Define-a só atrás de um único proxy inverso de confiança. Por omissão `false`. |
| `SEIVA_EXPOSE_DOCS` | `false` responde `404` em `/openapi.json`, `/docs`, `/redoc` e `/scalar`. Por omissão `false` em produção, `true` em desenvolvimento e staging. |

## Diagnóstico

Estas duas só actuam num serviço que as use. O binário `seiva-server` usa-as; um `main`
gerado não, até lhe juntares a chamada aqui indicada.

| Variável | Significado |
| --- | --- |
| `SEIVA_EXPOSE_ERROR_DETAILS` | `true` põe o texto real do erro nas respostas `500`, para desenvolvimento; a produção recusa-a no arranque. No teu próprio `main`, passa `config.expose_error_details` a `seiva::http::problem::set_expose_error_details`. |
| `SEIVA_METRICS_ADDR` | Endereço do servidor Prometheus de `/metrics`, separado da porta pública (feature `metrics`). No teu próprio `main`, arranca nele o `seiva::observability::metrics::serve_metrics`. |

## Autenticação (OIDC/JWT)

O servidor constrói um `JwtAuthenticator` quando estas estão definidas; um
conjunto parcial faz o arranque falhar (fail-closed).

| Variável | Significado |
| --- | --- |
| `SEIVA_OIDC_JWKS_FILE` | Caminho para o JWKS usado para verificar tokens. |
| `SEIVA_OIDC_ISSUER` | `iss` esperado. |
| `SEIVA_OIDC_AUDIENCE` | `aud` esperado. |
| `SEIVA_OIDC_TENANT_CLAIM` | Claim que guarda o inquilino (opcional; por omissão `tenant`). |
| `SEIVA_OIDC_PERMISSION_CLAIM` | Claim que guarda as permissões (opcional; por omissão `permissions`, com `scope` delimitado por espaços suportado). `SEIVA_OIDC_PERMISSIONS_CLAIM` é aceite como outra grafia; dois valores diferentes impedem o arranque. |

Ver [Autenticação](../topics/authentication.md).

O `SEIVA_TLS_CERT_FILE`, `_KEY_FILE`, `_CLIENT_CA_FILE`, `_CLIENT_AUTH` e `_CRL_FILE`
configuram o TLS mútuo num serviço que serve com `serve_router_mtls_with_drain`
(feature `mtls`, ADR 0047). Um serviço que fosse servir HTTP simples com um deles
definido, sem o ter lido, recusa-se a arrancar.

Os ficheiros são lidos no arranque. Para aceitar novos sem reiniciar, lança
`files.keep_fresh(mtls.clone(), every)` ao lado do servidor, ou chama `files.reload(&mtls)`. Um conjunto que
não carrega fica no log e o antigo mantém-se. O `mtls.not_after()` diz quando expira o certificado em uso.

## Camada de dados

Os nomes vêm dos blocos `datasource` do esquema do projecto (ADR 0055), seja qual
for a camada de dados.

| Variável | Significado |
| --- | --- |
| `DATABASE_URL` | A base de dados do monólito: o `datasource db` do `schema/<project>.schema` de um projecto novo. Todas as camadas de dados a lêem. |
| `<MODULE>_DATABASE_URL` | A base de dados própria de um módulo separado (`ORDERS_DATABASE_URL`): o `datasource <module>`, que o `seiva service add` escreve no esquema e no `compose.yaml` do serviço. |

Ver [a camada de dados](../topics/data-layer/index.md) e [múltiplas bases de dados](../topics/data-layer/multiple-databases.md).

## Dados de seed e de demonstração

| Variável | Significado |
| --- | --- |
| `SEIVA_LOAD_DEMO` | Com qualquer valor, carrega os dados `demo/` de cada módulo também fora de desenvolvimento. |
| `SEIVA_SEED` | Com qualquer valor, carrega os dados de seed e sai em vez de servir; é assim que funciona o `seiva db seed`. |

## CLI / ferramentas

| Variável | Significado |
| --- | --- |
| `SEIVA_EMIT` | Define como `openapi` ou `proto` para fazer a raiz de composição imprimir esse documento e sair em vez de servir (como `seiva openapi`/`proto` documentam um projecto). |
| `SEIVA_FRAMEWORK_DIR` | Um checkout local do framework para servir de base aos projectos novos: a CLI escreve um `[patch.crates-io]` que aponta para lá. Sem ela, uma CLI instalada usa os crates do crates.io; só uma CLI compilada a partir de um checkout aponta para esse checkout, e uma instalada com `cargo install --git` para a sua revisão de git. |

## Relacionado

- [Configuração (guia de tópico)](../topics/configuration.md) · [A CLI `seiva`](cli.md)

---

*Parte da [documentação do Seiva](../index.md).*
