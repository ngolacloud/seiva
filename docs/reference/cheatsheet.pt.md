# Cheatsheet do CLI

Todos os comandos do `seiva` numa página, e o que mudou desde a 0.4.0. Para a
explicação completa de cada comando vê [o CLI `seiva`](cli.md); `seiva <comando> --help`
mostra exemplos.

## Do nada a um serviço a correr

```console
$ seiva new shop                      # o projecto
$ cd shop
$ seiva module new orders             # um módulo dono dos seus dados
$ seiva db init                       # a camada de dados, uma vez por projecto
$ seiva db dev create_orders          # cria uma migração
$ seiva db migrate                    # aplica-a
$ seiva start                         # corre, e recarrega quando o código muda
$ seiva check                         # antes de um pull request
```

## Projecto e módulos

| Comando | O que faz |
|---|---|
| `seiva new <nome>` | Cria um projecto (atalho de `seiva project new`) |
| `seiva new <nome> --kind worker` | Outra natureza: `api` (por omissão), `worker`, `gateway`, `event` |
| `seiva new <nome> --data seaorm` | Outra camada de dados: `sqlx` (por omissão), `seaorm`, `dorm`, `external` |
| `seiva module new <nome>` | Acrescenta um módulo, com um crate por camada |
| `seiva module new <nome> --shape lite` | As mesmas cinco camadas num só crate |
| `seiva module new <nome> --field price:u64` | Os teus campos; `nome:tipo:optional` pode faltar |
| `seiva module new <nome> --persist` | Guarda os registos em PostgreSQL |
| `seiva module new <nome> --admin` | Mostra também o módulo na consola de administração |
| `seiva module reshape <nome> --to layered` | Converte um módulo entre `lite` e `layered` |
| `seiva generate operation <módulo> <nome>` | Acrescenta uma operação, em todas as camadas |
| `seiva generate operation <módulo> <nome> --route "PATCH {id}"` | O mesmo, com verbo e caminho próprios |
| `seiva service add <módulo>` | Põe o módulo também como microserviço |
| `seiva service remove <módulo>` | Remove esse serviço; o módulo fica no monólito. Alterações por gravar no git pedem `--allow-dirty` |
| `seiva ext add console-admin` | Monta a consola de administração |
| `seiva upgrade` | Traz um projecto antigo para as convenções desta versão |

`seiva g` é o atalho de `seiva generate`, que também aceita `module`, `service` e
`migration`.

## Correr e desenvolver

| Comando | O que faz |
|---|---|
| `seiva start` | Corre o projecto; recarrega a cada mudança se o `cargo watch` estiver instalado |
| `seiva start --port 3000` | Noutra porta |
| `seiva start --service <módulo>` | Corre o serviço próprio de um módulo em vez do monólito |
| `seiva task` | Lista as tarefas do projecto (`[tasks]` no `seiva.toml`) |
| `seiva task <nome> -- <args>` | Corre uma, com argumentos extra |
| `seiva user create --username <nome>` | Cria uma credencial; a palavra-passe vem da entrada padrão |

## Base de dados

| Comando | O que faz |
|---|---|
| `seiva db init` | Prepara a camada de dados, uma vez por projecto |
| `seiva db dev <nome>` | Cria a próxima migração |
| `seiva schema sync --name <nome>` | Em sqlx e DORM, escreve-a a partir do que mudou no esquema ou nas linhas |
| `seiva schema check` | Falha quando um sync tem que fazer, para a CI |
| `seiva db migrate` | Aplica as migrações |
| `seiva db status` | Mostra as migrações já aplicadas |
| `seiva db rollback` | Desfaz a última migração (sqlx, DORM, SeaORM) |
| `seiva db rollback --to <versão>` | Desfaz até uma versão, que fica aplicada (sqlx, DORM) |
| `seiva db seed` | Carrega os dados de referência de cada módulo; `--demo` junta os de demonstração |
| `seiva db pull --dsn <dsn>` | Escreve as entidades de uma base de dados existente (SeaORM) |
| `seiva db reset --yes` | Apaga o esquema e volta a aplicar todas as migrações |
| `seiva db reset --yes --confirm-target <host/base>` | O mesmo, para uma base de dados noutra máquina |

!!! danger "O `seiva db reset` apaga todas as tabelas e linhas"
    Nunca o corras contra uma base de dados de produção. Recusa quando o `APP_ENV`
    significa produção, mas não sabe para que serve cada base de dados: lê o endereço
    que ele mostra.

## Contrato

| Comando | O que faz |
|---|---|
| `seiva routes` | Lista as rotas e a permissão que cada uma exige |
| `seiva openapi > openapi.json` | Escreve o documento OpenAPI 3.1 |
| `seiva client generate --out <ficheiro>` | Escreve um cliente TypeScript com tipos; `--lang rust` para Rust |
| `seiva proto --out <pasta>` | Escreve um ficheiro `.proto` por facade |
| `seiva proto --facade <nome>` | Mostra o documento de um facade |
| `seiva expand -p <crate>` | Mostra o código que as macros geram (precisa do `cargo-expand`) |

## Qualidade e ferramentas

| Comando | O que faz |
|---|---|
| `seiva check` | Formatação, clippy, arquitectura, desvio do OpenAPI e testes, de uma vez |
| `seiva check --no-test` | O mesmo, sem os testes |
| `seiva lint` | Só as regras de arquitectura |
| `seiva doctor` | Verifica se o ambiente tem o que o projecto precisa |
| `seiva completion zsh` | Mostra o script para completar comandos na consola |
| `seiva version` | Mostra a versão e como começar |

## Opções e código de saída

| Opção | O que faz |
|---|---|
| `-C <pasta>` | Corre como se tivesse começado nessa pasta |
| `-q` | Sem notas de progresso; os erros aparecem na mesma |
| `-v` | Mostra cada comando externo antes de o correr |
| `--dry-run` | Lista os ficheiros que um gerador escreveria, sem escrever nada |

O `--dry-run` é dos comandos que geram código: `new`, `module new`, `module reshape`,
`generate operation`, `service add` e `upgrade`. No `service remove`, lista o que
seria apagado.

| Código de saída | Significado |
|---|---|
| `0` | Sucesso |
| `1` | O comando falhou |
| `2` | A linha de comando está errada |
| `64` | Dados inválidos, ou nada para fazer |
| `65` | Falta um passo manual; a alteração a fazer foi mostrada |

## O que mudou desde a 0.4.0

Está na 0.6.0, a primeira versão no crates.io depois da 0.4.0. O
[CHANGELOG](https://github.com/ngolacloud/seiva/blob/main/CHANGELOG.md) tem os pormenores.

### Novidades

| Área | O que já podes fazer |
|---|---|
| Módulos | Ter as cinco camadas num só crate (`--shape lite`), e converter nos dois sentidos |
| Eventos | Entregar os eventos do outbox em sqlx, com o `SqlxOutboxRelay` |
| Trabalhos | Correr um trabalho por mais tempo do que a sua reserva, que se renova sozinha |
| Armazenamento | Usar S3, e ler parte de um objecto |
| Sessões | Guardar as sessões de login em Postgres |
| Notificações | Guardar a caixa de entrada em Postgres, vê-la por páginas, marcar tudo como lido |
| Servidor | Definir o tempo máximo de um pedido e do seu cabeçalho |
| Identidade | Saber quando um token expira, com `authenticate_until` |
| gRPC | Converter os erros pelo tipo, e não pelo texto da mensagem |
| Facades | Depender deles sem axum, hyper ou tokio |

### Corrigido

| Área | O que estava errado |
|---|---|
| Imagem | A imagem de um projecto novo não arrancava |
| Servidor | Meio pedido prendia a ligação para sempre |
| Servidor | Os ficheiros estáticos esperavam 40 ms |
| Eventos | Em sqlx, os eventos eram gravados e nunca entregues |
| Sessões | Um token usado duas vezes ao mesmo tempo podia dar duas sessões |
| Tempo real | Uma ligação sobrevivia à sessão que a abriu |
| Tempo real | A ponte Redis deixava de receber depois de perder o Redis |
| Trabalhos | As falhas não apareciam nos registos |
| Armazenamento | Um envio novo podia herdar partes de outro inacabado |
| IA | Os modelos mais pequenos não citavam as fontes |
| CLI | Um erro de escrita no `seiva.toml` podia mudar a camada de dados do projecto |
| CLI | Um gerador que falhava deixava meio módulo para trás |
| CLI | Alguns nomes de módulo geravam código que não compilava |
| CLI | A palavra-passe da base de dados podia aparecer na saída |
| CLI | Parar o `seiva start` deixava o servidor a correr e a ocupar o porto |
| CLI | Um módulo gerado enviava os ids como números, que um browser arredonda |
| CLI | Um comando com a saída cortada a meio, como pelo `head`, acabava com um panic |
| CLI | O `seiva db` falhava em projectos SeaORM |
| CLI | O `seiva proto` escrevia ficheiros inválidos com vários módulos |
| Configuração | O nome documentado da definição de permissões era ignorado |
| gRPC | A falta de uma permissão aparecia como «não encontrado» |

### Ao actualizar

| Se tens | Faz isto |
|---|---|
| Um projecto já criado | Corre `seiva upgrade`, `cargo update` e `seiva check`: os crates `seiva-*` antigos passam a features do `seiva` |
| Um `Delonixfile` gerado | Muda `FROM rust:1-slim AS builder` para `FROM rust:1-slim-bookworm AS builder` |
| Clientes ou testes que esperam `403` sem credencial | Espera `401` |
| Um facade com nome terminado em `ch`, `sh`, `x` ou `z` | Muda os clientes para o novo endereço, como `/v1/searches` |
| `SEIVA_TLS_*` definido, e um proxy que termina o TLS | Retira as variáveis, ou o serviço recusa arrancar |
| Vários facades, e um script que corre `seiva proto` | Junta `--out` ou `--facade` |
| Um valor desconhecido no `seiva.toml` | Corrige-o: todos os comandos param com o código de saída `64` |
| Um script que corre `seiva lint` fora de um projecto | Corre-o dentro de um, ou falha |
| Uma pasta de módulo que o `seiva.toml` não regista | Regista-a ou apaga-a, ou o `seiva lint` falha |
| Um script que repõe uma base de dados noutra máquina | Junta `--confirm-target <host/base>` |
| Um script que remove um serviço com alterações por gravar no git | Grava-as primeiro, ou junta `--allow-dirty` |
| Um módulo gerado antes disto, com um id `u128` no DTO | Usa `WireId` no DTO, e `.into()` onde ele é construído; os clientes passam a receber uma string |
| Um facade que depende de `seiva::http` | Passa a depender de `seiva-core` |
| Handlers escritos à mão que recebem `Ctx` | Recebe `RequestCtx(ctx): RequestCtx` |
| Código que usa `seiva::worker` com `default-features = false` | Junta `features = ["worker"]` |
| Um `JobQueue` teu | Implementa `renew` |
| Um `RefreshTokenStore` teu | Troca `mark_rotated` por `rotate` |
| Código que constrói `HttpSecurity` ou `Authenticated` campo a campo | Junta `request_timeout` ou `expires_at` |
| Código que lê `RagError::Embedding` | Espera um `LlmError`, e não texto |

---

*Parte da [documentação do Seiva](../index.md).*
