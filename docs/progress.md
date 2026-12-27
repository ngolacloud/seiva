# Progress — Delonix Seiva

> Tracker canónico do Seiva. Uma sessão nova começa por ler o prompt único e
> este ficheiro. O lado DORM da campanha tem o seu tracker em
> `../DORM/docs/progress-dorm-seiva.md`.

## Estado (2026-12-27) — verbos HTTP e caminhos aninhados, construídos (ADR 0065)

A [ADR 0065](adr/0065-http-verbs-and-nested-paths.md) decide que um método da facade pode declarar o verbo
e o caminho com `#[route]`, e que uma facade pode viver sob um recurso pai (`projects/{project}/vms`). Quem
nada declara mantém a rota de hoje. Um campo `Change<T>` distingue, num `PATCH`, o omitido do `null`.
Estão construídos os seis passos: a `seiva_core::contract::resolve_route` é a única regra das rotas, sem
mudar nenhum URL, o `seiva_core::wire::Change<T>` permite limpar um campo, o `#[route]` dá a um método o seu
verbo e caminho, e o `path` põe a facade sob um pai, com o arranque a comparar as rotas uma a uma. A
consola, as ferramentas de agentes, o cliente TypeScript e o `seiva generate operation` lêem essas rotas.
O `examples/vms` é a referência: uma facade sob um projecto, com os cinco verbos, onde quem é de outro tenant
recebe `404`. Falta a consola `/admin/dx`, cujo script é construído noutro repositório.

## Estado (2026-12-26) — ORM nativo sobre sqlx (ADR 0063)

A [ADR 0063](adr/0063-native-orm-over-sqlx.md) decide que o DORM passa a `seiva::orm`: a API do
Django, com o sqlx como motor, na transacção do `SqlxUnitOfWork`. Construídas a fatia 1 (consultas,
relações, bloqueios, versões e transacções aninhadas, com provas de concorrência contra o
PostgreSQL), a fatia 2 (as migrações do sqlx e as structs escritas a partir do esquema do projecto,
hoje no `seiva schema sync` da ADR 0064) e a fatia 3: o `seiva module new --data dorm` escreve um
módulo em `seiva::orm`, com o `examples/books` como referência. A fatia 4 retirou o DORM publicado deste repositório: saíram o
`seiva_persistence::dorm`, o `apps/dorm-e2e` e a feature `dorm`; o registo de entregas de webhooks
passou a `SqlxDeliveryLedger`. A outbox do sqlx passou a
levar o trace do pedido até ao subscritor (ADR 0027). O repositório do DORM está arquivado, com uma
nota aos seus utilizadores. Saiu na 0.7.0.

## Estado (2026-12-26) — um só contrato de persistência (ADR 0062)

A [ADR 0062](adr/0062-one-persistence-contract.md) decide que o DORM, o SeaORM e o sqlx são
implementações do mesmo contrato, escolhidas por serviço. Construídas as cinco fatias, no branch
`feat/persistence-contract`: a suite `seiva_core::testing::persistence`, que as três camadas
passam contra o PostgreSQL; o `abort` do DORM e o `purge_expired` do duplo, que falhavam nela;
e a entrega de eventos do SeaORM. A fatia 2 juntou o
`seiva-data-dorm`, o `seiva-data-seaorm` e o `seiva-outbox-relay` no `seiva-persistence`, e
passou os crates não publicados para `adapters/`. A fatia 3 deu o `--data` ao `service add`: o
serviço de um módulo com `--persist` pode correr em SeaORM enquanto o monólito corre em sqlx;
em DORM é recusado até ao ORM nativo. A fatia 4 deu ao `seiva::rag` um índice que segue o outbox
de qualquer camada (`IndexSubscriber`), e retirou o `seiva-rag-worker` e o `seiva-mcp`. A fatia 5
passou o `seiva::sqlx` a `seiva::persistence::sqlx`; o nome antigo saiu na 0.8.0. Falta
o `--data dorm` num módulo persistido, que espera pelo ORM nativo.

## Estado (2026-12-26) — uma estrutura, dois lados, e serviços publicáveis sozinhos (ADR 0064)

Branch `feat/service-isolation-schema-sync`. A [ADR 0064](adr/0064-one-structure-two-sides.md)
junta o esquema, as linhas em Rust e as migrações: o `seiva schema sync` leva uma mudança de um
lado ao outro, e o `seiva schema check` é o portão. É o único comando e o único registo
(`schema/<projecto>.lock`), também para o ORM da ADR 0063. O `seiva service add` passa a gerar `k8s/`,
`Makefile` e as migrações do módulo, que o `<module>-service migrate` aplica. Falta: aplicar os
manifestos a um cluster, o SeaORM, e o empacotamento do monólito.

## Estado (2026-12-23) — quatro crates publicados (ADR 0061)

A [ADR 0061](adr/0061-four-published-crates.md) decide publicar só `seiva`, `seiva-core`,
`seiva-macros` e `seiva-cli`, com as capacidades como features do `seiva`, e não levar
a 0.5.0 ao crates.io: a consolidação sai como 0.6.0.
Construída a fatia 1: o portão `published_names`, e `publish = false` em doze crates nunca
publicados. Construída a fatia 2: o `seiva-core`, a partir de quatro crates, e o scaffold e o lint no
`seiva-cli`. Construída a
fatia 3: o grupo HTTP e servidor é o `seiva` com features, e o lint lê o caminho do módulo.
Construída a fatia 4: todas as capacidades são módulos. Construída a fatia 5 (2026-12-25): o
`seiva upgrade` muda um projecto antigo para os nomes novos. A árvore tem 11 crates. A 0.6.0
está no crates.io (2026-12-25) e o canário passou. Construída a decisão 8 (2026-12-25): os 32
crates antigos têm a 0.4.1, o último patch, que aponta para os novos. A ADR está toda construída.

## Estado (2026-12-23) — o primeiro dia: token, campos e persistência (ADR 0059, ADR 0060)

Branch `feat/cli-first-day`. O `seiva start` entrega ao servidor uma chave ES256 deste
checkout (`target/seiva/`) pelas variáveis `SEIVA_OIDC_*`, e o `seiva token` assina com ela; o
servidor não mudou. Testes: `crates/seiva-cli/src/dev_token.rs`,
`crates/seiva-cli/tests/runtime.rs`. `seiva module new --field nome:tipo` gera os campos do
registo (`crates/seiva/src/scaffold/fields.rs`). `--persist` acrescenta
o adaptador sqlx, as migrações e a ligação (`crates/seiva/src/scaffold/persist.rs`,
`crates/seiva-cli/tests/persist.rs`); nenhum job de CI corre ainda o gerado contra o PostgreSQL.

## Estado (2026-12-22) — o formato lite de módulo (ADR 0058)

Branch `feat/lite-module-shape`. `seiva module new <m> --shape lite` gera um módulo num só
crate, com as cinco camadas como módulos Rust, a partir dos mesmos modelos de camada do formato
de cinco crates (que continua a ser o padrão). O `seiva lint` lê o código-fonte de cada camada
e aplica-lhe a regra de camadas inalterada; o `service add` separa-o como a um layered e o
`generate operation` edita os seus três ficheiros de camada; o `--data dorm` pavimenta o adaptador DORM tipado
atrás de uma feature `dorm` do próprio crate; `seiva module reshape <m> --to layered|lite`
converte um módulo entre os dois formatos, com os crates que dependem dele. Referência: `examples/bookmarks`.
Testes: `crates/cargo-seiva/src/lite.rs`, `examples_layering`, `crates/seiva-cli/tests/lite_shape.rs`.

## Estado (2026-12-14) — o esquema do projecto deixa de depender do ORM (ADR 0055)

Branch `fix/schema-independente-do-orm`. O `schema/<project>.schema` passa a ser o descritor
das bases de dados e dos namespaces do projecto em qualquer camada de dados; o DORM consome-o,
não o define. Um projecto novo escreve `datasource db { … url = env("DATABASE_URL") }`. O
`seiva module split <m>` acrescenta `datasource <m>` (`<M>_DATABASE_URL`), o `compose.yaml` do
serviço define essa variável (e `DELONIX_ORM_DSN` só num projecto DORM), e a mensagem e o README
dependem da camada; o `merge` retira o bloco. O `data/dorm.schema` leva um só datasource, o
`db`, e o `seiva db` exporta para o DORM, como `DELONIX_ORM_DSN`, a variável que o esquema
nomeia. Um esquema em falta é recriado pelo `module new`, pelo `module split`, pelos comandos
`seiva db` e pelo `seiva upgrade` (que também dá `url` a um `datasource db` antigo e acrescenta
namespaces e datasources de módulos separados). Testes unitários das transformações puras e
três testes de ponta a ponta do binário (`crates/seiva-cli/tests/schema_lifecycle.rs`).

## Estado (2026-12-04) — webhooks: escritas no ledger vedadas pelo claim (ADR 0050, para a 0.3)

Branch `feat/webhooks-lease-fencing`. Cada `claim_due` dá à linha um `ClaimToken` novo (um
contador por linha), e o `DeliveryLedger::record` passa a recebê-lo: só escreve se a linha
continuar `in_flight` sob esse token e, caso contrário, devolve `LedgerError::Fenced` sem
alterar nada. Assim, uma escrita lenta (um resultado ou uma libertação) que chega depois de
o lease expirar e de outra réplica ter reclamado a linha já não a sobrescreve; antes, uma
libertação tardia fazia um terceiro claim reenviar o webhook. O motor conta estas escritas
em `TickReport::fenced`. O ledger DORM ganha a coluna `claim_token` (um `ALTER TABLE … ADD
COLUMN IF NOT EXISTS` no `delivery_migrations()`) e um `UPDATE` condicional. Quebra de API
para a 0.3 (no CHANGELOG, em **Upgrading**): `record` com mais um parâmetro, e campos ou
variantes novos em `Delivery::claim`, `LedgerError::Fenced` e `TickReport::fenced`. Testes
de regressão que falham sem a vedação: em memória, no motor, e ao vivo no DORM.

## Estado (2026-12-04) — release 0.2.6 (fiabilidade)

Todos os crates do framework sobem para 0.2.6. Correcções da mesma revisão da 0.2.5, cada uma
com teste de regressão: RT-4 (o `seiva-server` drena antes de fechar o listener:
`SEIVA_SHUTDOWN_DRAIN_SECS`, 5 s fora de desenvolvimento, `serve_router_with_drain`; o chart
ganha `shutdownDrainSeconds`), AI-1/2/3/7 (`seiva-ai-gateway`: guardrails de saída no stream, a segurar a resposta inteira por omissão,
cobrança da reserva em falhas, timeouts e respostas sem `usage`, também nos embeddings, e
acerto e auditoria de chamadas largadas), DATA-5 (AMQP: só um `ack` de mensagem encaminhada conta; `mandatory` e
persistente), DATA-6 (NATS at-least-once por JetStream, opcional: `connect_jetstream`), DATA-7
(uma linha malformada no outbox vai para `dorm_outbox_dead` numa só transacção com o avanço do
cursor, e o relay segue) e
HTTP-3/HTTP-4/DATA-8 (`seiva-webhooks`: calendário de retentativas de horas com jitter,
5xx/429 contam para o breaker, `Retry-After`, assinatura no envio e nunca para lá do lease).
O `pin-project-lite` foi retirado do crates.io até à 0.2.18: todos os lockfiles passam a 0.2.19 (e o `sha2` 0.11.2, também retirado, passa a 0.11.3 no do `seiva-rag-pgvector`).
Os quinze lockfiles passam com `--locked`. Mudanças de forma (todas no CHANGELOG, em
**Upgrading**): `ServerConfig::shutdown_drain`, `DeliveryConfig::retry: RetrySchedule`, e
campos novos em `HttpResponse` e `TickReport` dos webhooks. Nenhum dos projectos conhecidos as
usa; os que chamam `serve_router` só ganham a drenagem ao passar para
`serve_router_with_drain`. **Depois do merge (dono):** tag anotada `v0.2.6`, release no GitHub
e `cargo publish`.

## Estado (2026-12-01) — `seiva-jobs` no CI e lockfiles dos crates excluídos

O `apps/webhook-delivery-service` (o worker de entrega de webhooks, sobre o `seiva-data-dorm`) passa a
ser compilado, testado e auditado (`cargo deny`) no job `dorm-gateway`, ao lado dos outros
crates acoplados ao DORM; o `tests/drain.rs` foi formatado para passar no `fmt --check`.
Os nove lockfiles de crates excluídos que ainda fixavam os crates seiva em 0.1.0
(`admin-data-e2e`, `dorm-e2e`, `seiva-jobs`, `webhook-delivery-e2e`, `hot-path`,
`seiva-data-dorm`, `seiva-data-seaorm`, `seiva-data-sqlx`, `seiva-outbox-relay`) passam a
0.2.5: só entram os pacotes seiva e as dependências novas deles; nenhuma versão de
terceiros muda. Todos passam com `--locked`. Por decidir: esses jobs correm sem `--locked`
(só o `rag-worker` o usa), por isso os lockfiles podem voltar a ficar para trás.

## Estado (2026-12-01) — release 0.2.5 (segurança)

Todos os crates do framework sobem para 0.2.5 (os mesmos 32 publicáveis). Correcções da
revisão da 0.2.4 e dos projectos que a usam, cada uma com teste de regressão: KMS-1 e KMS-3
(`seiva-kms`), HTTP-6 (`seiva-identity`), DATA-1 (`seiva-storage`), HTTP-1/DATA-4 (guarda de
saída dos webhooks com o parser WHATWG; o `seiva-jobs` deixa de seguir redirects), HTTP-2
(lockout do login sob concorrência), RT-1 (o `seiva-server` termina quando o serve falha),
RT-2 (os mains gerados lêem `config.security` e o OIDC, com o novo `auth_from_config`), RT-3
(o circuit breaker já não fica preso com uma prova cancelada) e DATA-2 (tópicos de realtime
com âmbito de tenant, por opção: `Hub::tenant_scoped`; passa a omissão na 0.3). A API pública
só cresce. Lockfiles actualizados como na 0.2.4: o da raiz e os cinco que acompanham a
versão. Por fazer: o `seiva-jobs` não é compilado no CI, e quatro lockfiles de crates
excluídos ainda fixam versões 0.1.0. **Depois do merge (dono):** tag anotada `v0.2.5`,
release no GitHub e `cargo publish --workspace`.

## Estado (2026-12-01) — release 0.2.4

Todos os crates do framework sobem para 0.2.4 (os mesmos 32 publicáveis da 0.2.3; nenhum
novo no crates.io). Entram: G7 (embeddings pelo gateway; o `seiva-rag-pgvector` fica
excluído e não é publicado), G8 (crates excluídos, não publicados) e a V2 do ADR 0049 (os
KMS de nuvem no `seiva-kms`). Só acréscimos: os tipos públicos que cresceram já eram
`#[non_exhaustive]`, o `Route` tem campos privados e o `Guardrail::check_embedding_input`
tem corpo por omissão; os requisitos `"0.2"` do scaffold ficam iguais. A feature `aws` do
`seiva-kms` herda o MSRV do SDK da AWS. Lockfiles actualizados: o da raiz e os cinco dos
crates excluídos que acompanham a versão (`ai-gateway`, `seiva-llm-reqwest`, `seiva-mcp`,
`seiva-rag-pgvector`, `seiva-rag-worker`). **Depois do merge (dono):** tag anotada `v0.2.4`,
release no GitHub e `cargo publish --workspace`.

## Estado (2026-12-01) — ADR 0049 V2: os KMS de nuvem no `seiva-kms`

Três adaptadores novos atrás do porto `KeyWrapper`, cada um numa feature opcional (o build
por omissão não muda), portados do dxstorage: `GcpKms` (`gcp`: Cloud KMS com dados
associados; ficheiro de token, chave de conta de serviço com JWT RS256 ou servidor de
metadados), `AzureKms` (`azure`: Key Vault / Managed HSM com a versão mais recente da chave;
ficheiro de token, workload identity, segredo de cliente ou identidade gerida) e `AwsKms`
(`aws`: SDK oficial e a sua cadeia de credenciais, rustls + ring, preso a um contexto de
cifra). Formas embrulhadas iguais às do dxstorage (`gcp:v<n>:`, `azure:<alg>:<versão>:`,
`aws:`): os anéis dele abrem com os seus dados associados/contexto (provado no GCP com um anel
lido por `from_dxstorage_json`). Duas correcções face ao dxstorage: o `rewrap` deixa em paz
uma entrada de outra KEK, e o token do Azure só vai para a URL da chave configurada (provado:
uma entrada adulterada não chega a fazer pedido nenhum). Módulo `http` partilhado com o Vault
(cliente sem redireccionamentos, CA própria, leitura de segredos). Testes ponta-a-ponta contra
simulações no processo (GCP 3, Azure 3, AWS 4 pelo SDK real); o job `kms-vault` passa a
`--all-features`. **Falta:** testar contra as nuvens reais; a adopção pelo dxstorage (a F15
dele já está feita) e pelo Sentinel. **Bloqueio fora do KMS:** o `cargo deny --all-features`
falha na `main` desde o RUSTSEC-2026-0620 (`curve25519-dalek` 4.1.3 via `async-nats` →
`nkeys`; só o backend AVX-512, que na 4.x exige nightly — o Seiva compila em stable); decisão
do dono pendente (excepção datada no `deny.toml` ou subir o `async-nats`).

## Estado (2026-11-28) — ADR 0048 G8: o worker DORM pelo gateway e pesquisável pelo `seiva-rag`

`seiva-rag-worker` ganha a ponte `LlmEmbedder` (o `Embedder` do DORM sobre uma rota de um
`Embedder` do `seiva-llm`: `Gateway::embedder(caller)` in-process ou o `OpenAiCompatible`
apontado ao gateway — mascaramento, orçamento e auditoria como qualquer embedding). A rota é o
id do embedder que o DORM grava por pedaço (outra rota refaz o embedding; cada rota só encontra
os seus pedaços); contagem, dimensão, finitude e um upstream fixado (`pin_upstream`) são
verificados antes de o DORM ver os vectores; erros do `seiva-llm` → `Config` (sem retry que
resolva) ou `Db`. E o `DormRagIndex`, um `seiva_rag::VectorIndex` sobre a tabela-sombra pela
camada `db` do DORM: o tenant de quem lê (falha fechada), o soft delete e a permissão (nenhuma,
por modelo ou um campo da linha) são o pré-filtro do próprio DORM compilado pelo
`dorm_core::scope`, lido das **linhas do modelo** (as cópias da tabela-sombra ficam velhas numa
mudança só de metadados — provado), no `WHERE` antes do `ORDER BY … LIMIT k` com a pesquisa
iterativa do HNSW; proveniência `dorm://<Modelo>/<pk>`; pontuações = `seiva_rag::cosine`. O
`replace_document` é recusado: as escritas são do worker do DORM. Testes reais contra pgvector
(150 pedaços de outro tenant mais próximos não roubam os `k`; permissão, partilhado, apagado,
mudança de rota, dimensão errada na outbox) num job novo `rag-worker` (com o `DORM_TOKEN`).
**Falta:** nada do ADR 0048 do lado do worker; o DORM tem uma limitação registada (as cópias
da tabela-sombra só se actualizam com novo embedding — por isso o adaptador lê o acesso das
linhas do modelo). A outra (o `pk_subquery` da pesquisa semântica do próprio DORM compilava sem
o `scope`, logo sem o tenant ambiente nem o soft delete; dorm#50) está corrigida no DORM desde
`eb7fcfb` (dorm#51: compila pelo `scope::compile_select`), a revisão que o `seiva-rag-worker` e
o `seiva-mcp` passam a fixar.

## Estado (2026-11-28) — ADR 0048 G7: embeddings pelo gateway e RAG em Postgres (`seiva-rag-pgvector`)

As rotas têm tipo (`RouteKind`: chat por omissão, embedding, ou os dois só quando declarado);
`RouterBuilder::embedder` + `Router::embed` (mesma residência, retry e fallback; o router é um
`Embedder` cujo modelo é a rota). O gateway ganha `Gateway::embed`/`Gateway::embedder(caller)`
com as mesmas etapas (Identify → Authorize com o tipo da rota → Budget → Mask → Guard (entrada)
→ modelo → Settle → Audit `llm.embed`, sem conteúdo); o mascaramento segue a regra do chat
(vectores do texto mascarado). O servidor serve `POST /v1/embeddings` (forma OpenAI, float ou
base64) e o `/v1/models` dá as `capabilities` de cada rota; a app lê `kind` nas rotas. O
`OpenAiCompatible` do `seiva-llm` apontado ao gateway funciona ponta a ponta (in-process e por
HTTP real). Crate novo `seiva-rag-pgvector` (excluído, sqlx, job de CI com
`pgvector/pgvector:pg16`): o filtro no `WHERE` antes do `ORDER BY embedding <=> $q LIMIT k`,
pesquisas iterativas HNSW/IVFFlat (um filtro selectivo continua a encher os `k` — provado:
sem elas, 0 linhas), `replace_document` numa transacção com advisory lock, proveniência,
dimensão, `migrate`, as mesmas pontuações do `InMemoryIndex`. **Falta:** o worker DORM
(`seiva-rag-worker`) a implementar o mesmo port.

## Estado (2026-11-28) — release 0.2.3

Todos os crates do framework sobem para 0.2.3 (32 publicáveis). Pela primeira vez no
crates.io: `seiva-kms` (ADR 0049), `seiva-agent` (G5) e `seiva-rag` (G6). Os requisitos
`"0.2"` do scaffold ficam iguais. Nota de compatibilidade: o `seiva_llm::HttpResponse` passou
a `#[non_exhaustive]` com `headers`; um `HttpTransport` próprio escrito contra a 0.2.2 que o
construía por literal tem de usar `new`/`from_bytes`. Desbloqueia a V0b do Sentinel.

## Estado (2026-11-27) — ADR 0049: cifra por envelope (`seiva-kms`)

Crate novo `seiva-kms` (membro, sem DORM), extraído do dxstorage (F8 `4e23bc7`, F11
`fb98cf6`) para o cofre do Device Sentinel (fatia V0a): o porto `KeyWrapper` com `KmsError`
próprio; o `KeyRing` puro que sela `sv1:<id>:<base64>` com XChaCha20-Poly1305 e dados
associados (`Aad::new(org, propósito, registo)`) e só abre o `kms1:` do dxstorage por uma
chamada explícita (`open_kms1`); o `WrappedRing` validado na leitura (falha fechada) e legível
a partir do anel do dxstorage; os portos `RingStore` (compare-and-swap) e `Reseal`; o
`RingKeeper` (criar, desembrulhar, re-embrulhar após rotação da KEK, `boot` com prazo,
`rotate`, `retire`). Adaptadores: `local` (por omissão; ficheiro com uma chave por linha) e
`vault` (opt-in; transit com token, AppRole e Kubernetes, CA própria, `wait_ready`). Job de CI
novo `kms-vault` contra um contentor `hashicorp/vault`. **Falta:** AWS/GCP/Azure (V2, portados
do dxstorage); auth Kubernetes e Vault com CA privada testados só até à configuração; o
Sentinel subir o Seiva (V0b) e o dxstorage adoptar o crate depois da sua F15.

## Estado (2026-11-27) — ADR 0048 G6: recuperação com permissões e citações (`seiva-rag`)

Crate novo `seiva-rag` (membro, sem DORM): o port `VectorIndex` com uma só pesquisa, que
recebe o `AccessFilter` do principal (tenant e permissões, dentro da consulta: os `k` contam-se
entre os visíveis); o `Ingestor` recusa um documento sem fonte e autor e guarda-os em cada
pedaço; o `Retriever` pesquisa como quem chama; o `answer` numera os pedaços, marca-os como não
confiáveis, pergunta pelo gateway e verifica as citações `[n]` (`uncited`, `unknown_markers`); o
`SearchTool` é a ferramenta `search_documents` do `seiva-agent`. Prova por linha OWASP: LLM04,
LLM08, LLM09. Com isto, as seis fases do ADR 0048 estão feitas. **Falta:** o adaptador
DORM/pgvector do `VectorIndex` no `seiva-rag-worker`; as chamadas de embeddings pelas etapas
do gateway.

## Estado (2026-11-27) — ADR 0048 G5: o harness de agentes (`seiva-agent`)

Crate novo `seiva-agent` (membro, sem DORM e sem cliente HTTP): o ciclo com limites (passos,
tokens, tempo, timeout por ferramenta, `Cancel`) em que cada chamada ao modelo passa pelo
gateway; ferramentas de funções (`FnTool`), de facades no processo (`facades::tools`, com o
`#[requires]` da pessoa) e de servidores MCP na allowlist (`mcp::tools`: JSON ou SSE, sessão,
descrição e esquema fixados por hash — uma ferramenta nova ou alterada não é oferecida até ser
aprovada; sem `readOnlyHint` é escrita); escritas só pelo `Approver` (`DenyWrites` por
omissão); `Hook` antes e depois; `Memory` por principal. O `HttpResponse` do `seiva-llm` ganha
os cabeçalhos (sessão MCP, `retry-after`). Lockfiles dos crates excluídos actualizados para a
0.2.2. **Falta:** G6 (recuperação com permissões e citações); repetir automaticamente uma
escrita depois de aprovada no servidor MCP.

## Estado (2026-11-27) — ADR 0048 G4: ferramentas MCP a partir das facades (`seiva-mcp-server`)

`#[tool(effect = "read" | "write")]` nos métodos da facade (efeito e descrição obrigatórios,
escrita nunca `#[public]`, erros de compilação), `Facade::TOOLS` com valor por omissão (não
parte nenhuma facade) e `#[seiva::tools]` no impl, que gera o despacho como o
`#[seiva::controller]` gera as rotas. Crate novo `seiva-mcp-server` (membro, sem DORM):
Streamable HTTP com respostas JSON (`initialize`, `ping`, `tools/list`, `tools/call`), o
token da própria pessoa pelo `Authenticator` do framework, `#[requires]` verificado e o `Ctx`
da pessoa (o scope do tenant aplica-se), aprovação humana das escritas fora de banda
(`/mcp/approvals/{id}`, uso único, argumentos fixados por digest), `auto_approve` explícito,
auditoria (a escrita antes de correr), `Origin` verificado e metadados RFC 9728. A troca de
tokens (RFC 8693) espera pelo ADR 0038. **Falta:** G5 (`seiva-agent` e o cliente MCP), G6.

## Estado (2026-11-27) — ADR 0048 G3: o gateway como servidor (`apps/ai-gateway`)

`seiva-ai-gateway` ganha a feature `server`: `POST /v1/chat/completions` (OpenAI),
`POST /v1/messages` e `/v1/messages/count_tokens` (Anthropic) e `GET /v1/models`, inteiros e
em stream; chaves do gateway guardadas só em SHA-256 (`GatewayKeys`), que decidem o principal
e a área; erros no formato de cada cliente; `any_tool(permissão)` para agentes de programação.
App nova `apps/ai-gateway` (excluída, job de CI próprio): `seiva-ai-gateway serve | check |
hash-key`, um TOML com `deny_unknown_fields`, `seiva-server` com as sondas de saúde, auditoria
em JSON lines (0600), chamadas pelo `seiva-llm-reqwest`; teste ponta a ponta com HTTP real e
clientes dos dois formatos. **Falta:** G4 (`#[tool]`, `seiva-mcp-server`), G5, G6; revogar
chaves sem reiniciar; um `BudgetStore` partilhado.

## Estado (2026-11-27) — ADR 0048 G2: o gateway in-process (`seiva-ai-gateway`)

Crate novo `seiva-ai-gateway` (membro, sem DORM e sem cliente HTTP): as etapas Identify →
Authorize → Budget.reserve → Mask → Guard.input → modelo → Guard.output → Unmask →
Budget.settle → Audit, por ordem fixa (afirmada por teste) e cada uma a falhar fechado; o que
cada etapa faz entra por trait (`Detector`, `Guardrail`, `BudgetStore`, `AuditSink`). Prova
por cada linha OWASP desta fase em `tests/gateway.rs`: LLM01 (documento injectado não chega a
um estorno), LLM02 (o modelo falso recebe `‹TAX_ID_1›`), LLM05 (`JsonOutput`), LLM06
(ferramentas pelas permissões do chamador), LLM07 (credencial no pedido e na resposta), LLM10
(orçamento gasto e base em baixo). Streaming com retenção de 256 caracteres. **Falta:** G3
(forma servidor, chaves do gateway), G4 (`#[tool]`, `seiva-mcp-server`), G5, G6; um
`BudgetStore` Redis para várias réplicas.

## Estado (2026-11-27) — ADR 0048 G1: o port do modelo (`seiva-llm`)

Crate novo `seiva-llm` (membro do workspace, sem DORM e sem cliente HTTP): tipos neutros
(mensagens, ferramentas, streaming, uso com a cache à parte), traits `ChatProvider` /
`ChatModel` / `Embedder`, `Router` com rotas verificadas no `build()` (fornecedor
desconhecido, rota `in_country` com upstream `abroad`, rota sem `.requires(..)` nem
`.public()` são recusados), retry com o backoff do framework, timeout por tentativa e
fallback; `CredentialSource` com `Secret` que nunca se imprime (e a chave apagada dos erros
mesmo quando o fornecedor a ecoa); codecs Anthropic e OpenAI-compatível (OpenAI, Azure, vLLM,
Ollama, Gemini) pelo port `HttpTransport`. O transporte reqwest/rustls é o crate excluído
`seiva-llm-reqwest` (job de CI próprio, teste ponta a ponta com HTTP real e `cargo deny` do
seu lockfile). `seiva-testing` ganha `llm::ScriptedModel` e `llm::HashEmbedder` (feature
`llm`, passo próprio no `check`). Guia: `docs/topics/language-models.md`. **Falta:** G2 (as
etapas do gateway) e a ligação do `Embedder` ao do DORM no `seiva-rag-worker`.

## Estado (2026-11-27) — gateway de IA e harness de LLM (ADR 0048, Proposto)

[ADR 0048](adr/0048-ai-gateway-and-llm-harness.md) propõe um só caminho controlado
entre um produto e qualquer modelo: port `seiva-llm` neutro quanto ao fornecedor
(rotas com residência, adaptadores pelo cliente de egress do ADR 0045), gateway
`seiva-ai-gateway` como pipeline de behaviors fail-closed (identidade → autorização
→ orçamento → mascaramento → guardrails → modelo → auditoria), in-process ou como
servidor compatível com OpenAI/Anthropic, ferramentas MCP geradas das facades
(`#[tool(effect = …)]`, em nome da pessoa, escritas aprovadas) e o harness
`seiva-agent`. O LiteLLM é só a inspiração, nunca dependência. Aceitação: OWASP Top 10
for LLM Applications (2025), um teste por risco. **Falta:** fases G1–G6 (ver o ADR).

## Estado (2026-11-16) — aceitação da comunidade: contrato estável + scope fail-closed

Re-avaliação contra os 6 pontos de [COMMUNITY_ACCEPTANCE](audits/rust-engineering/2026-11/seiva/COMMUNITY_ACCEPTANCE.md).
Fechadas as duas jogadas que não dependem de `git push`:

- **Ponto 3 — contrato SemVer-estável (parcial, núcleo feito):** `#[non_exhaustive]`
  nos seis tipos do contrato — `Problem`, `ValidationError` (`seiva-contract`) e
  `Scope`, `IdempotencyOutcome`, `RateLimitDecision`, `AuditEntry` (`seiva-ports`).
  `AuditEntry` ganhou um builder (`new` + `in_tenant`/`on_object`/`with_request_id`/
  `with_detail`), já que um struct `#[non_exhaustive]` não se constrói por literal
  fora do crate; os 4 call-sites (seiva-http + adaptadores dorm/sqlx/seaorm)
  migraram. Os `match` externos sobre os enums ganharam uma arm `_` **fail-closed**:
  `seiva-events` recusa um outcome desconhecido (nunca salta o efeito), o bus trata-o
  como conflito, e o gateway DORM faz `panic` antes de correr uma query sem scope.
  **Falta** (sessão própria): `#![deny(missing_docs)]` nos crates estáveis + gate
  `cargo public-api`.
- **Ponto 5 — segurança por default (núcleo feito):** a pipeline CQRS deixa de fixar
  `Scope::Global`. `seiva_http::Ctx::scope()` deriva o scope **server-side** do
  principal (`Scope::Tenant` quando há tenant); `Transactional::new(inner, uow, scope)`
  passa a exigir o scope; o módulo `orders` passa `ctx.scope()`. Prova: o teste
  `an_ok_command_commits…` (seiva-cqrs) assere `uow().scopes() == [Scope::Tenant("acme")]`
  — uma escrita de um caller com tenant já não corre cross-tenant. **Falta** (sessão
  própria, ADR 0029): lint BOLA que recusa `Scope::Global` literal fora de allowlist,
  migrar os 7 exemplos para tenant-scoped, e o teste live 2-tenant.

Gates verdes: `fmt` + `clippy --all-targets --all-features` (0 warnings) + `cargo test
--workspace` (436 lib/integração, 0 falhas; adaptadores excluídos compilam, live
gated saltam). **Não committado / não pushado.**

## Estado (2026-11-15) — camada de dados plugável (ADR 0030)

Reposicionamento: a fronteira de dados já é neutra (`seiva-ports` sem tipos de ORM;
duas implementações provam-no — `seiva-data-dorm` e os duplos in-memory de
`seiva-testing`), mas a história de produto empurrava o DORM como único caminho.

- **[ADR 0030](adr/0030-pluggable-data-layer.md) — A camada de dados é plugável:**
  o DORM é o adaptador por omissão, não um requisito; sqlx e SeaORM passam a
  adaptadores de referência de primeira classe (`seiva-data-sqlx`, `seiva-data-seaorm`),
  cada um atrás da sua feature, nenhum ligado pelo núcleo. A neutralidade torna-se
  fitness function (`seiva lint` recusa um ORM em `application`/`domain`).
- **Fatia 1 (esta): política + posicionamento** — ADR 0030 (EN+pt) e README
  reposicionado ("bring your own data layer"). **Feito.**
- **Fatia 2 (esta): adaptadores de referência sqlx + SeaORM. Feito.** `seiva-data-sqlx`
  (sqlx 0.9) e `seiva-data-seaorm` (sea-orm 2.0) implementam os quatro ports de
  serviço (`UnitOfWork`, `EventPublisher` sobre outbox transaccional, `IdempotencyStore`
  com CAS `INSERT … ON CONFLICT`, `AuditSink`), cada um atrás da sua feature e
  **fora** dos `members` (como o DORM), para o núcleo continuar sem ORM. A transacção
  é **ambiente**: `transaction(scope, closure)` abre a tx, guarda-a num `task_local`
  e os repositórios do módulo encontram-na via `with_current_tx` (o `closure` não
  recebe handle). Provado por efeito contra PostgreSQL real: 5 provas de ports por
  adaptador (commit/rollback com erro tipado preservado, outbox no mesmo tx, 1 efeito
  sob corrida de N, audit redigido, scope exposto) **+** um teste ponta-a-ponta que
  corre o módulo `examples/notes` por cada adaptador (write dentro de `UnitOfWork::transaction`
  + read-back). CI: novo job `adapters` (matriz dorm/sqlx/seaorm, serviço Postgres,
  fmt+clippy+test), tokenless (o gateway DORM resolve `dorm-core`/`dorm-outbox`
  publicados). Os testes vivos são gated por DSN e saltam offline.
- **Fatia 3 (por fazer):** destravar a CLI — `seiva module new --data sqlx|seaorm|external`
  e tornar `seiva db *` honesto fora do DORM (delegar na ferramenta nativa); e a
  fitness function `seiva lint` que recusa um ORM em `application`/`domain`.

## Estado (2026-11-08) — bus de comandos + eventos in-process (ADR 0020/0021)

Dois padrões nativos a seguir ao CQRS, em `feat/cqrs-bus-and-inprocess-events`
(PR #30 sobre main). **Fase 1 + Fase 2 feitas e integradas, workspace verde**
(`fmt`/`clippy -D warnings`/`cargo test --workspace` = 134 grupos `ok`, 0 falhas).

- **[ADR 0020](adr/0020-command-bus-and-pipeline-behaviors.md) — Command bus +
  pipeline de behaviors (opt-in).** Liga o `seiva-cqrs` (estático/zero-cost, antes
  desligado do caminho HTTP) a um pipeline tipado de behaviors.
  - **F1** (`seiva-cqrs`): `Validate` (pré-tx, via trait `Validated`) e
    `Transactional` (handler dentro de `UnitOfWork::transaction`; `Trace` reusa o
    `Instrument`).
  - **F2** (`seiva-http::bus`): `Authorize` (fail-closed, ADR 0019; partilha
    `require_permission` com o guard tower) e `Idempotent` (intra-tx, via `Ctx`:
    `scoped_key`+`fingerprint`, `begin`/`finish`, replay/`409`). `From<BoxError>`
    passou a ser *downcast-aware* → erros das behaviors são status-bearing (403/409
    não remapeados para 500; erros opacos continuam 500 no-leak). Prova:
    `tests/bus_pipeline.rs` (cadeia `Authorize→Validate→Transactional{Idempotent}`).
  - **F3 (FEITA)** — o módulo real `orders` despacha `place` pela **cadeia do bus**.
    Desenho (resolve a inversão de tx + camadas): facade `place(&ctx, cmd)` (o
    `&Ctx` é saltado do wire pela macro); `OrdersService::place_work` = a lógica
    **sem** abrir tx (o `place` directo = `uow.transaction(place_work)` fica p/
    compat); a cadeia monta-se na **interface** (que já depende de seiva-http):
    `Validate → Transactional{ Idempotent → handler(place_work) }` com key, ou
    `Validate → Transactional{ handler }` sem. Como o facade passa a exigir `&Ctx`,
    quem o implementa é o **controller** (não a application) — mesmo padrão do
    `admin-data-e2e` catalog. `OrdersController<R,E,S>` ganha `with_idempotency`;
    `409` status-bearing via `OrdersError::Conflict`. Prova:
    `apps/shop-api/tests/orders_idempotency_e2e.rs` (mesma key = 1 order + 1 evento;
    key+corpo diferente = 409) + testes de interface. Substitui o boilerplate manual
    de idempotência (que o catalog ainda faz à mão) por uma cadeia declarativa.
  - **Ainda por fazer:** activar os seams `#[cached]`/`#[policy]` na macro é o
    default-no-controller que o ADR 0020 adiou (ADR futuro reavalia).
- **[ADR 0021](adr/0021-in-process-event-bus-and-choreography.md) — Event bus
  in-process + choreography.** Fecha o lado que faltava do outbox (já construído).
  - **F1** (`seiva-events`, DORM-free): `EventSubscriber`, `SubscriberRegistry`,
    `dispatch` com dedup de inbox.
  - **F2** (`seiva-events` + `seiva-outbox-relay`): `OutboxReader` + driver
    `drain_in_process` (gémeo DORM-free do `drain`); `InMemoryOutbox` (feature
    `testing`); prova **offline** `orders.placed → inventory.reserved`
    (`tests/choreography.rs`: cursor, dedup de inbox sob redelivery, retry sem
    avançar cursor). Adapter `DormOutboxReader` em `seiva-outbox-relay` compila; o
    teste live `live_drain_in_process_over_the_dorm_outbox` está **gated** em
    `SEIVA_DORM_TEST_DSN`.
  - **F3 (FEITA)** — choreography **viva** no `apps/shop-api`, 100% offline:
    `InMemoryOutboxPublisher` (EventPublisher→CloudEvent no outbox, feature
    `testing`); `OrdersController<R,E>` genérico com `with_events` injecta o
    publisher (substitui o `NoopEventPublisher`); subscriber `inventory` na
    composition root (`orders.placed`→`Inventory::reserve`, stock partilhado via
    `StockRepository for Arc<R>`); `apps/shop-api` partido em `lib.rs`
    (`build_app() -> BuiltApp`) + binário. Prova e2e `tests/choreography_e2e.rs`:
    POST order → `drain_in_process` → stock 10→7; `redeliver`+drain mantém 7 (dedup
    de inbox). 137 grupos de teste `ok`.
  - **F2b (FEITA)** — prova **live** sobre PostgreSQL 17.11 real
    (`live_drain_in_process_over_the_dorm_outbox` passa) + **worker de fundo**
    `run_in_process_dispatch_worker` em `seiva-events` (reusa o `run_worker` do
    framework: intervalo+shutdown gracioso+`WorkerReport`; gémeo do
    `run_relay_worker`, só muda o despachante). Provado offline
    (`the_worker_drains_the_outbox_and_stops_on_shutdown`) e **live**
    (`live_in_process_worker_drains_the_dorm_outbox`, topic dedicado p/ isolar o
    cursor). Fecha o 0021 por completo.

## Estado (2026-11-07) — ids no fio como strings (ADR 0018)

- **`delonix_seiva::WireId`** — um `u128` que serializa no fio como **string** JSON
  (`WireSchema`=string), para nenhum cliente JS perder precisão acima de 2^53.
  Decisão em [ADR 0018](adr/0018-wire-ids-as-strings.md); adoptado pelo
  `examples/shop` (DTOs de id usam `WireId`; path params ficam `u128`).

## Estado (2026-11-04) — transportes · CQRS · server · módulos · docs

**Framework ligado ponta-a-ponta e verde no CI. 14 crates por agentes, 54 grupos de testes.**

### Fundação de assinaturas + transportes gerados de um descritor (3.º fan-out)
- **`FacadeDescriptor` enriquecido:** `#[seiva::facade]` passa a captar as assinaturas —
  `Param { name, ty }` + `MethodDescriptor { params, output }` (tipos renderizados dos tokens
  do trait, normalizados). Desbloqueia os geradores sem reflexão.
- **`seiva-grpc`** — `proto_document(&FacadeDescriptor) -> String` (proto3) + mapa Rust→proto
  auditável; `&Ctx` não é campo de fio; `Result<T,E>`→`T`. Feature `tonic` mapeia erro→`Status`.
- **`#[seiva::controller]`** (em `seiva-macros`, reexportado por `delonix-seiva`) — gera
  `<trait>_router`→axum lendo versão+permissão do descritor; provado em `seiva-controller-test`.
- **`seiva-openapi`** — `openapi_document(ApiInfo, &[FacadeDescriptor])` → OpenAPI 3.1 de modelo
  tipado; `x-seiva-requires`+bearer nos guardados; schemas-placeholder honestos p/ tipos opacos.
- **`seiva-http` `/openapi.json`** passou a servir o documento **gerado** (não stub).

### CQRS + CLI (itens 1-2)
- **`seiva-cqrs`** — bus de aplicação: `Command`/`Query` + handlers, `Mediator<H>` estático
  (handler em falta = erro de compilação), middleware tipado `Instrument` + `CacheQueries`
  (costura p/ `#[cached]`/`#[policy]`).
- **CLI `seiva`** +3 comandos: `openapi`, `proto` (documentos gerados da fachada demonstração),
  `user create` (lê password de stdin).

### `seiva-server` — o substituto do `dorm-api` (decisão do dono: "servidor que monta tudo")
- `serve(config, shutdown)` liga TcpListener + `seiva_http::router` (controllers + `/openapi.json`
  + `/health`), Health `Starting→Ready→Draining`, `axum::serve` graceful; host de workers sobre
  `delonix_seiva::worker::run_worker` (passo demo; relay DORM atrás da feature `dorm`); config
  12-factor (`SEIVA_HTTP_ADDR`>`PORT`>`127.0.0.1:8080`, `APP_ENV`+guarda); bin tokio multi-thread
  ctrl_c+SIGTERM. SEM `[features]` de propósito (clippy `--all-features` não pode puxar excluídos).

### Módulo `accounts` (5 camadas) + `seiva user create` ponta-a-ponta
- **`examples/accounts`** sobre `seiva-auth`: nunca guarda plaintext (prova `verify_password`
  ✓/✗), DTO sem segredos, duplicado rejeitado, evento `accounts.user_created`. 11 testes.
  ADR 0003 respeitada (interface só sobre a fachada; composição em testes/app).
- **`seiva user create`** passou a compor o `AccountsService` na CLI (ports in-process) e a correr
  o caso de uso real (Argon2id + regras + evento), imprimindo `{id, username}` sem segredo.

### Scaffold a emitir transportes (item 1 do 2.º pedido)
- `seiva module new` gera agora módulos com `#[seiva::facade]` + `#[seiva::controller]` (adaptador
  CONCRETO — o genérico não dá `Send` p/ axum) + helpers `openapi`/`proto` do descritor; app
  transport-free; repo in-memory DORM-free. Agente **provou a compilação** do gerado (POST→201).

### Pendências (gestos do dono)
- **PR #30 (DORM)** — depreciar `dorm-messaging`: verificado pronto (MERGEABLE/CLEAN, 3 checks
  verdes); `gh pr merge` BLOQUEADO pelo classificador → merge à mão.
- **Token de CI (item 4)** — CI tem job GATED **`dorm-gateway`** que fmt/clippy/testa os 4 crates
  excluídos contra o DORM privado **só se existir o segredo `DORM_TOKEN`** (sem ele = no-op verde).
  Adicionar o segredo activa-o e desbloqueia ligar a feature `dorm` ao server/gateway.

### Docs
- README reescrito (saiu da fase fundacional), `docs/architecture.md` e `docs/quickstart.md` novos,
  ancorados nos comandos reais (`seiva project new`/`module new`, `openapi`/`proto`/`user create`,
  `seiva-server`, env vars).

---

## Estado (2026-11-04)

**+ 2.º fan-out de 3 agentes: seiva-auth, seiva-config, seiva-webhooks (membros, DORM-free).**

### Segundo lote de agentes especialistas (integrados, membros)
- **`seiva-auth`** — Argon2id em PHC (`hash_password`/`verify_password`), `prompt_password`
  sem eco, `Permission`/`PermissionSet`, `AuthError` compacto. Parte DORM-A (contas, a sair
  do dorm-cli; construído fresco e DORM-free). 6 testes.
- **`seiva-config`** — config tipada 12-factor, **zero deps** (só std): `AppEnv`
  (recusa atalhos de dev em produção via `reject_dev_shortcut`), `ConfigError` que agrega
  todos os problemas, readers tipados. 12 testes.
- **`seiva-webhooks`** — Standard Webhooks: assinar/verificar `HMAC-SHA256({id}.{ts}.{payload})`,
  comparação em tempo constante, janela anti-replay, `now` injectado. Bate no **test vector
  oficial**. 14+1+2 testes.
- Fan-out paralelo (crates disjuntos, `[workspace]` próprio, sem raiz/git); integrei como
  membros. 32 grupos de testes; clippy `--all-features` + doc `-D warnings` limpos; workspace
  continua DORM-free.

## Estado (2026-11-03)

**+ Fan-out de 3 agentes especialistas: HTTP, RAG worker, MCP-HTTP (itens 1-3).**

### Três crates por agentes especialistas em paralelo (integrados)
- **`seiva-http`** (membro, DORM-free) — transporte HTTP axum/tower: erros RFC 9457
  `problem+json`+request_id, extractor `Valid<T>`, guarda de permissão **conduzida pelo
  `MethodDescriptor.requires`** da fachada, health live/ready (Starting/Ready/Draining),
  demonstração a montar `Notes` (versão+permissão vêm do `NotesFacade::DESCRIPTOR`). 7 testes.
- **`seiva-rag-worker`** (excluído, git-coupled) — `run_rag_worker` = `run_worker` sobre
  `dorm_rag::worker::run_once` (genérico sobre `Embedder`). Espelha o relay.
- **`seiva-mcp`** (excluído, git-coupled) — `POST /mcp` com **auth/zero-trust do Seiva** à
  frente, despacho para `dorm_mcp::handle_message`; tenant/writable por pedido vêm do principal.
  8 testes. Só usa a API pública do `dorm-mcp` (sem mudar o DORM).
- **Orquestração:** cada agente num crate disjunto, `[workspace]` próprio p/ build isolado,
  sem tocar no Cargo.toml raiz nem no git; eu integrei (removi `[workspace]`, registei
  membro/exclude, gate do workspace completo). 25 grupos de testes; clippy `--all-features` +
  doc `-D warnings` limpos; build do workspace **continua DORM-free**.
- **Item 4 (ligar `dorm` feature ao gateway) RETIDO:** acopla o build ao DORM privado + exige
  token de CI (decisão/segredo do dono).


**Fundação + núcleo + facade + lint(×2) + scaffolding + módulo ligado + CI + gateway DORM.**

### Runtime de workers (`delonix-seiva::worker`)
- **Ligado ao relay:** `seiva-outbox-relay::run_relay_worker(worker, shutdown, consumer,
  topic, relay_cfg, publisher)` usa o `run_worker` para drenar o outbox em ciclo —
  percurso messaging COMPLETO ponta-a-ponta (write→outbox→worker→broker). Compila
  contra o DORM real; `delonix-seiva` entra no `seiva-outbox-relay` por path (é DORM-free).

- `run_worker(config, shutdown, pass)` — o **ciclo** genérico, DORM-free, que conduz
  qualquer função de **uma passagem** (`forward`/`drain` do relay, `run_once` do RAG,
  leases do dorm-jobs): intervalo, *graceful shutdown* (futuro de shutdown), métricas
  (`WorkerReport{passes,processed,errors}`), e fast-drain (corre já a seguir quando a
  passagem encheu). Um `Err` numa passagem é contado e registado, **nunca fatal**.
- É a metade de framework da fronteira (brief Parte B): as funções de 1 passagem são da
  camada de dados; o ciclo/tempo/shutdown/métricas são do Seiva. Testável com um closure.
- 2 testes (sem BD, sem tempo real: intervalo 0 + shutdown por oneshot). `tokio`
  (time/macros) + `tracing` entraram no `delonix-seiva`.

### Parte DORM-A — 1.ª extracção: `dorm-messaging` → `seiva-messaging`
- **Movido do DORM com histórico preservado** (`git filter-repo` num clone temporário
  → merge de históricos não-relacionados). 6 commits do DORM vieram junto.
- **Adaptado e DORM-free:** erro próprio (`Error::Config`/`Broker`, `Result`), removido
  o `OutboxBus` (ponte outbox→broker, acoplada ao `dorm-outbox`/`db` — vai para um
  worker de relay do Seiva depois). Ficou CloudEvent 1.0 + `Publisher` + backends
  NATS/AMQP/Kafka atrás de features (off por omissão).
- **Dependência oculta revelada pela mudança:** o backend Kafka usava
  `rskafka::chrono::Utc::now()` (feature `clock` do chrono, antes ligada por
  unificação no workspace do DORM); liguei `chrono`/`clock` sob a feature `kafka`.
- Membro do workspace Seiva; testes live acoplados ao outbox removidos (voltam como
  testes do relay-worker). 22 grupos de testes; clippy `--all-features` e doc `-D
  warnings` limpos.
- **Relay-worker re-homed:** o antigo `OutboxBus` (ponte outbox→broker) voltou como
  **`seiva-outbox-relay`** — `forward`/`drain` (uma passagem) sobre o `dorm-outbox`
  (git rev `f43d873`) + `Publisher` do `seiva-messaging`. Compila contra o DORM real;
  excluído do workspace (git-coupled, como o gateway). O ciclo/intervalo/shutdown é o
  runtime de workers do Seiva (por cima destas funções de 1 passagem).
- **FALTA (PR à parte no DORM):** remover/depreciar o `dorm-messaging` no DORM com nota
  de redirecção. ⚠️ dono activo no DORM main (`288fcbc`, 13 PRs merged).

### `UnitOfWork` por escopo + ligado ao DORM (ADR 0004, decisão do dono)
- **Decisão #2 do dono:** o port `UnitOfWork` passa a ser **por escopo** —
  `transaction(|| async {…})`, commit em `Ok`, rollback em `Err` (dispensa
  `on_commit`/DORM-B3). Resolve o desencontro com o `db::atomic` (closure) do DORM.
- Implementado em toda a pilha: `seiva-ports` (port RPITIT genérico), `seiva-testing`
  (`InMemoryUnitOfWork` por escopo), `examples/notes/application` (valida no domínio,
  depois `transaction`), e o gateway (`DormUnitOfWork` → `with_session`+`db::atomic`).
- `NoteRepository::save` passou a `-> impl Future + Send` (o future tem de ser Send
  para correr dentro do `transaction`). ADR 0002 emendada; ADR 0004 regista a resolução.
- **EventPublisher FEITO no gateway:** `DormOutboxPublisher` escreve o evento no outbox
  (`dorm-outbox`) na transacção corrente (padrão transactional-outbox); o relay-worker
  reencaminha depois. O gateway implementa agora **os 4 ports**. `examples/notes` ajustado:
  save+publish dentro do `transaction()` (outbox na mesma tx).

### Travessia da fronteira — `seiva-data-dorm` (ADR 0004)
- **DORM integrado:** os 4 PRs (DORM-C, B1×2, B2) mergeados; DORM `main` em `f43d873`.
- **Gateway `seiva-data-dorm`** (ADR 0004): todo o acoplamento ao DORM num só crate,
  dependente do DORM **por git rev `f43d873`** (nunca path). **Compila e testa contra
  o DORM real** (dorm-core v0.6.0 via git). Implementa `Clock`/`IdGenerator`; `connect`
  constrói o `Database` (connect_with) e **impõe os invariantes B1**: strict sessions ON
  + cursor key configurada. 3 testes (connect com deadpool lazy, sem PG).
- **EXCLUÍDO do workspace** por agora (CI público não tem acesso ao DORM privado sem token)
  → o CI do Seiva continua verde e DORM-free; build do gateway com `CARGO_NET_GIT_FETCH_WITH_CLI=1`.
- **Achado (ADR 0004):** `UnitOfWork`/`EventPublisher` adiados — modelo de transacção do DORM
  é por closure (`db::atomic`), o port `seiva-ports` é por handle (begin/commit). Resolve-se
  a seguir: port com escopo (`run<F>`) **ou** primitiva handle-based do DORM (`on_commit`, B3).
- **Decisões do dono por fazer:** ligar o `dorm` feature → gateway (acopla build + exige token
  de CI para o DORM privado); e a forma final do port `UnitOfWork`.

### Repo publicado + 2.ª fitness function + CI
- **Repo no GitHub:** github.com/ngolacloud/seiva (privado), `main` publicado.
- **`seiva lint` ganhou a 2.ª fitness function — regra de dependência entre camadas**
  (`lint::check_layers`, pura): lê os `Cargo.toml` das 5 camadas de cada módulo e
  recusa dependências proibidas (domain só kernel; application sem framework/data
  layer/camadas inferiores/outro módulo; facade=contrato; infrastructure↛interface;
  interface↛infrastructure/domain). Complementa a imposição do compilador (grafo de
  crates). 4 testes novos (10 no total em `lint`).
- **CI do repo** (`.github/workflows/ci.yml`, espelha o DORM): job `check`
  (fmt + clippy `--all-features -D warnings` + `test --workspace` + smoke `seiva
  doctor`) e job `docs` (`cargo doc -D warnings`). Valide localmente antes de push
  (armadilha docs CI do DORM aprendida).
- 20 grupos de testes verdes; clippy limpo; `cargo doc -D warnings` limpo.

### Módulo de referência ligado ao framework — `examples/notes` (ADR 0003)
- Módulo canónico de 5 camadas no workspace do Seiva, ligado aos crates **reais**
  (`delonix-seiva`, `seiva-ports`, `seiva-testing`): prova de integração + alvo
  que o gerador vai emitir. (Path-deps porque nada do Seiva está publicado ainda.)
- **ADR 0003 (Accepted):** fixa **onde vive a implementação da fachada** — na
  `application` (hexagonal: serviço de aplicação implementa o port de entrada),
  porque `interface` não pode depender de `domain` e `facade` não se implementa a
  si própria. A regra de camadas é sobre dependências **directas**. Grafo:
  `facade→delonix-seiva`; `domain→∅`; `application→domain,facade,seiva-ports`;
  `infrastructure→application,domain,seiva-ports`; `interface→application,facade`.
- **Provado:** `notes-domain` (regra título não-vazio, 1 teste); `notes-application`
  (`NotesService` implementa `Notes`, usa `IdGenerator`/`UnitOfWorkFactory`/
  `EventPublisher`, port `NoteRepository`; 2 testes com os dublês do `seiva-testing`
  + repo falso — sem servidor/broker/BD); facade com `#[seiva::facade]` real;
  `infrastructure` (`InMemoryNoteRepository`); `interface` (`NotesApi<S: Notes>`).
- **Erro mapeado na fronteira:** dentro da app, `PortResult`/`BoxError`; no trait
  da fachada, `-> Result<_, String>` (sem vazar detalhe interno).

### Scaffolding — `scaffold` + `seiva project new`/`module new`
- **`scaffold`** (`delonix-seiva`): geração **pura** (`caminho → conteúdo`,
  testável sem disco) — `project_files`, `module_files` — mais edições puras de
  registação (`add_members_to_workspace`, `register_module_in_seiva_toml`,
  `append_namespace_block`) e `validate_name` (snake_case ASCII). 6 testes.
- **`seiva project new <nome>`**: gera `seiva.toml`, workspace `Cargo.toml`
  (gerido pela CLI, com âncora de membros), `apps/<nome>-api`, `shared/kernel`,
  `schema/<nome>.schema`, `.gitignore`, README.
- **`seiva module new <nome>`**: gera as **5 camadas** (`facade`, `domain`,
  `application`, `infrastructure`, `interface`) + `module.toml`, e **regista** nos
  membros do workspace, no `seiva.toml` e com um bloco `namespace` no schema.
  `--data external` ainda reporta não-implementado (fase da camada de dados).
- **Provado ponta-a-ponta** (projecto gerado `shop` + módulos `notes`/`identity`):
  - `cargo build` do workspace gerado (12 crates) → verde;
  - **regra de camadas imposta pelo compilador**: `domain` a importar
    `application` → `error[E0433] unresolved module` (o grafo de crates recusa);
  - **zero-trust** no projecto gerado: `uses` sem `allow` → exit 1; com `allow` → 0;
  - nomes inválidos (`Bad`, `order-items`) recusados.
- **Corte honesto:** os crates gerados compilam **autónomos** (sem dep do
  framework ainda). Ligar ao runtime (macro `#[seiva::facade]`, ports, HTTP/gRPC,
  DI) é fase seguinte — anotado nos ficheiros gerados.

### Zero-trust de módulos — `manifest` + `lint` (1.ª fitness function)
- **`manifest`** (`delonix-seiva`): parse tipado do `module.toml`
  (`[module]` name/facade/owners, `[[uses]]`, `[[allow]]`) com `serde`+`toml`;
  erros marcam o caminho. 3 testes.
- **`lint::check_contracts`** (puro, sem I/O): impõe a regra do brief — todo
  `[[uses]]` precisa de `[[allow]]` correspondente no fornecedor, versões de
  fachada coincidem, nomes únicos; **tudo negado por omissão**. Regras:
  `uses-without-allow`, `method-not-allowed`, `uses-unknown-module`,
  `facade-version-mismatch`, `duplicate-module-name`. 6 testes.
- **`lint::lint_project`** varre `modules/*/module.toml` (ordem determinística).
- **`seiva lint` deixou de ser stub**: chama a biblioteca (regra CLI-fina).
  Provado ao vivo: contrato coincidente → exit 0; sem `[[allow]]` →
  `uses-without-allow` exit 1; sem `modules/` → nada a verificar exit 0.
- **Falta** (fases seguintes do lint): regra de dependência entre camadas
  (`domain`↛`infrastructure`, etc.), sem FK/leitura entre módulos, verificar que
  os métodos de `[[uses]]` existem no `FacadeDescriptor`, `--owners`, orçamentos
  de latência, análise de segurança.

### Contrato Rust-first — macro `#[seiva::facade]` (ADR 0001)
- **Crate novo `seiva-macros`** (proc-macro; só `syn`/`quote`/`proc-macro2`).
  `#[facade(version = "v1")]` sobre um trait: re-emite o trait **inalterado**
  (consome os atributos auxiliares `#[requires(..)]`, `#[policy(..)]`,
  `#[cached(..)]`) e **adiciona** um ZST `<Trait>Facade` que implementa
  `contract::Facade` com um `DESCRIPTOR` legível por máquina (nome, versão,
  métodos, permissão de cada um).
- **Módulo `contract` no `delonix-seiva`**: `Facade`, `FacadeDescriptor`,
  `MethodDescriptor`. É a fonte que as próximas fases lêem para gerar
  `.proto`/gRPC e impor o zero-trust `[[uses]]`/`[[allow]]` em compile-time.
- **Corte delimitado e honesto:** a macro ainda **não** gera `.proto`/gRPC —
  isso assenta no descritor numa fase seguinte. Extrai o contrato, nada mais.
- **"Sem magia escondida":** equivalente escrito à mão documentado no doc-test
  de `contract.rs` (passa). `delonix-seiva` re-exporta `facade`; usa
  `extern crate self as delonix_seiva` para os caminhos absolutos gerados
  funcionarem também nos testes do próprio crate.
- Teste de integração `tests/facade.rs` (3) + doc-test: descritor com
  nome/versão/3 métodos, `requires` vazio em método sem guarda, consulta por
  nome, e o trait continua implementável e executável.

### Núcleo — ADR 0002 + `seiva-testing`
- **ADR 0002 (Accepted):** fixa os 4 ports do núcleo (`Clock`, `IdGenerator`,
  `EventPublisher`, `UnitOfWork`/`UnitOfWorkFactory`), o modelo de erro
  (`PortResult`/`BoxError` neutro), DI resolvida na compilação (sem service
  locator; porta sem provider = erro de build), e a política de estabilidade do
  `seiva-ports` (SemVer estrito, só traits, única dep `async-trait`). Ports de
  camada de dados (`Connection`, `OutboxStore`, `JobStore`) adiados para a fase
  da camada de dados.
- **Crate novo `seiva-testing`** (dep só de `seiva-ports`; `dev-dependency` dos
  módulos): um dublê por porta — `FixedClock`, `SequenceIdGenerator`,
  `RecordingEventPublisher`, `InMemoryUnitOfWorkFactory`. 6 testes.
- **Prova do payoff:** teste `use_case_runs_against_the_four_doubles_only` corre
  um caso de uso completo só com os 4 dublês — sem servidor, broker ou BD.
- **Defeito de desenho corrigido:** `UnitOfWork` passou de `Send + Sync` para só
  `Send` (uma transacção é movida/consumida por uma tarefa, nunca partilhada; os
  hooks `FnOnce+Send` não são `Sync`). A factory, essa, mantém `Send + Sync`.
- Semântica `on_commit` provada: corre no commit, descartado no rollback. O hook
  é síncrono e, no framework real, **acorda o relay** (não publica inline).

### Fundação (sessão anterior desta campanha)
- Repo `projects/seiva` criado (git `main`), lado a lado com `DORM/`.
- Workspace Cargo com 3 crates, a compilar, testar, clippy e fmt verdes:
  - `seiva-ports` — boundary só de traits, sem runtime/macros/data layer. Ports:
    `Clock`, `IdGenerator`, `EventPublisher`, `UnitOfWork` + `UnitOfWorkFactory`,
    tipo `Id([u8;16])` sem dependência de UUID. 1 teste. (`#![forbid(unsafe_code)]`)
  - `delonix-seiva` — entrypoint do framework; re-exporta `ports`; `VERSION` e
    `DORM_ENABLED`. Feature `dorm` ligada por omissão.
  - `seiva-cli` — binário `seiva` (clap). Árvore de comandos declarada
    (`project new`, `module new/split/merge`, `db dev/migrate`, `lint`, `expand`,
    `start`, `doctor`); só `doctor` e `--version` fazem trabalho real; o resto
    reporta a fase que o implementa (exit 64), sem fingir sucesso.
- ADR 0001 (Accepted): repositório próprio + dependência num só sentido;
  contrato Rust-first (`#[seiva::facade]` → `.proto`); barramento NATS JetStream
  (Kafka/AMQP atrás de feature).
- README, LICENSE-MIT/APACHE (iguais à família), `.gitignore`.

### Provas vivas
- `cargo build/test/clippy/fmt --workspace` → tudo verde.
- `seiva doctor` com feature `dorm` → "DORM"; `--no-default-features` →
  "external". **Decisão 5 ancorada no código**: o núcleo não depende do DORM.
- `seiva project new shop` → mensagem honesta de "not implemented yet" (exit 64).

### Decisões tomadas
- Crates fundadores: `seiva-ports` (SemVer-estável por política), `delonix-seiva`,
  `seiva-cli`. Nenhum depende do DORM; o DORM só entrará por `seiva-data-dorm`
  atrás da feature `dorm` (ADR 0001).
- Dependência do DORM será por git com revisão fixada (`ad5073d`) até o DORM
  publicar a API de biblioteca — **ainda não ligada** (honra decisão 5 + build offline).
- `Id` sem dependência de UUID no boundary; adapters renderizam como UUID/ULID.

## Próximos passos (propostos)
1. ~~Núcleo: ADR dos ports + dublês~~ ✅ (ADR 0002 + `seiva-testing`).
2. ~~Macro `#[seiva::facade]` (1.º corte: descritor de contrato)~~ ✅
   (`seiva-macros` + `contract`). **Falta** sobre o descritor: geração de
   `.proto` + cliente gRPC + testes de contrato; e `seiva expand` real.
3. **Gateway `seiva-data-dorm`**: ligar o DORM por git rev fixada (`ad5073d`),
   implementar `UnitOfWork`/`OutboxStore` sobre o `dorm-outbox`. Adicionar então
   os ports de camada de dados (`Connection`, `OutboxStore`, `JobStore`).
4. **Scaffolding**: `seiva project new` e `seiva module new` (5 camadas + `module.toml`).
5. Pendente: recuperar a lista numerada de fases do prompt (truncada em
   «Precedência (12…») para alinhar a ordem canónica.

## Dependência no DORM (lado DORM da campanha)
Para o Seiva avançar além do núcleo precisa de: API de biblioteca do DORM
(DORM-B4), namespaces (DORM-B2), primitivas transaccionais (DORM-B3) e a saída
do `dorm-messaging` → `seiva-messaging` (DORM-A). Ver `../DORM/docs/progress-dorm-seiva.md`.

## Auditoria de segurança S1 (2026-11-04) — OWASP API Top 10 + gate CVE

Fase S1 da auditoria de segurança. Controlos acrescentados ao transporte e ao CI:

- **API8** — `seiva-http::security`: headers de segurança por omissão (CSP, HSTS,
  nosniff, X-Frame-Options, Referrer-Policy) + CORS por allowlist explícita.
- **API4** — `seiva-http::rate_limit`: rate limiting por IP, janela fixa, relógio
  injetado; `seiva-server` serve com `ConnectInfo` para a chave ser o IP real.
- **API1/BOLA** — `seiva-http::guard::Principal` ganha `tenant` + `owns`/
  `require_owns` (verificação de posse object-level onde o recurso é conhecido).
- **API2** — `seiva-auth::LoginThrottle`: lockout/throttling de tentativas.
- **Gate CVE/KEV** — `deny.toml` + job `audit` no CI (cargo-deny). Gate duro sobre
  features por omissão (limpo hoje); passo informativo `--all-features`.

### Dívida rastreada — advisories dos backends de broker opcionais de `seiva-messaging`

O gate `--all-features` expõe 8 advisories RUSTSEC, **todos** em backends opcionais
(features `nats`/`amqp`/`kafka`, `default = []`; um build Seiva por omissão não os
puxa). O fix real é subir os majors dos clientes de broker (trabalho separado,
precisa de validação da crate `seiva-messaging`):

- `async-nats 0.45` → `rustls-webpki 0.102.8`: **5 vulnerabilidades** de verificação
  de certificados — RUSTSEC-2026-0049, -0098, -0099, -0104, -0382. Subir `async-nats`.
- `lapin 2.5` → `instant` (RUSTSEC-2024-0384) e `rustls-pemfile` (RUSTSEC-2025-0134),
  ambos *unmaintained*. Subir `lapin`/`tcp-stream`.
- `rskafka 0.5` → `zstd-safe 6` (RUSTSEC-2026-0403). Subir `rskafka`.

**Decisão do dono pendente:** (a) manter o gate duro sobre default + fix dos brokers
numa sessão dedicada [recomendado]; ou (b) gate `--all-features` com as 8 exceções
datadas em `deny.toml` até ao bump. Hoje está em (a).

## S3 — Cloud native real (2026-11-04)

- **App gerado = servidor real**: `apps/<name>-api/main.rs` usa `serve_router` +
  `observability::init` + `Health` + graceful shutdown (fim do stub `println!`).
- **Observabilidade**: `seiva_server::observability::init()` instala subscriber
  `tracing` JSON para stdout (12-factor; fecha a lacuna do S0).
- **Packaging**: o scaffold emite `Delonixfile` (multi-stage, distroless
  `cc-debian12:nonroot`, não-root), `compose.yaml` e `.dockerignore`.
- **`seiva start`**: corre o app em dev; hot-reload via `cargo watch` se presente.
- **Fitness**: teste `project_is_cloud_native_ready` (app real + Delonixfile
  distroless/multi-stage/não-root + compose mapeia porta).

### Prova (docker, 2026-11-04)
A receita do Delonixfile aplicada ao `seiva-server` real:
- imagem **28.2 MB**, **sem `/bin/sh`** (distroless), **`User=nonroot`**;
- contentor responde `/health/ready` **200**, `/health/live` **200**, `/docs` **200**;
- `/openapi.json` descobre `/v1/accounts/*` + `/v1/notes` (API9 em runtime);
- logs **JSON** em stdout: `{"timestamp":...,"level":"INFO","fields":{"message":"starting",...}}`.

### Dívida / pendente de S3
- **Projeto gerado não compila standalone**: `FRAMEWORK_CRATES` é path placeholder
  (profundidades app vs módulo inconsistentes). Resolve quando os crates do
  framework publicarem (crates.io/git). A prova acima usa o `seiva-server` real.
- **`seiva-server` arrasta a demo `accounts`**: os pedaços de runtime
  (`serve_router`/`observability`/`shutdown_signal`/`ServerConfig`) deviam viver
  num crate demo-free `seiva-runtime`; `seiva-server` = `seiva-runtime` + demo.
- **Verbos CLI em falta**: `stack up/down`, `cluster on/off`, `logs -f` (açúcar
  sobre `delonix`/compose; o `compose.yaml` gerado já funciona com `delonix stack
  up`/`docker compose up` diretamente).

## S4 — Limpeza do anti-pattern da Parte C (2026-11-04)

Único anti-pattern real da Parte C: `interface -> infrastructure` em produção
(scaffold + accounts), contra a regra do `seiva lint`, não apanhado porque o
`lint_project` só varre `modules/` (os exemplos não têm `module.toml`).

**Decisão do dono: MANTER a regra.** Controller passou a genérico sobre os ports
(`interface` depende só de `application`); a infra é injetada pela raiz de
composição (`seiva-server`); nos exemplos a infra foi para `[dev-dependencies]`.
Scaffold gera módulos lint-clean. Fitness nova
(`generated_interface_does_not_depend_on_infrastructure`) guarda o gerador.
Regra do lint inalterada. (Os exemplos continuam fora do scan do lint por não
terem `module.toml` — a fitness do gerador cobre o artefacto que importa.)

## S5 — Skills e agents (Parte G) + caminho para referência da comunidade (2026-11-04)

Instalados em `.claude/` (versionados via exceção no `.gitignore`; o resto de
`.claude/` fica local): 5 skills (`seiva-security-review`, `seiva-pattern-fitness`,
`seiva-cloud-native-check`, `seiva-dx-parity`, `seiva-community-adr`) + 5 agents
(`security-reviewer`, `rust-framework-architect`, `cloud-native-validator`,
`dx-advocate`, `community-maintainer`). Ver `.claude/README.md`. A auditoria passa
a gate permanente: uma sessão nova usa-os sem reler o prompt original.

### Console dxjs — ADR 0016 (Proposed, 2026-11-06)
[ADR 0016](adr/0016-dxjs-admin-console.md) propõe servir o console `/admin` por uma
SPA **dxjs** (`github.com/ngolacloud/dxjs`, nascida da auditoria StillJS→Seiva),
como mount **opt-in** (`/admin/dx`, módulo externo same-origin sob `script-src
'self'` — CSP estrita mantida) a par do console inline hash-pinned (ADR 0008), que
fica como default/fallback. Cutover completo = ADR futuro, só após paridade. Já
provado: o `examples/seiva-console` dxjs renderiza o contrato real deste backend
(`admin-e2e`) via proxy same-origin, sob CSP estrita, sem violações.

### Hashing de passwords plugável + fluxo de credenciais — ADR 0017 (2026-11-06)
[ADR 0017](adr/0017-pluggable-password-hashing.md): `seiva-auth` ganha o modelo
`PASSWORD_HASHERS` do Django — `trait PasswordHasher` + registo ordenado
`PasswordHashers` (preferido p/ hashes novos, verifica qualquer algoritmo
registado, `needs_rehash` p/ upgrade-on-login), com `Argon2idHasher` default e as
funções livres a delegar (API inalterada). E `authenticate_password(throttle,
hashers, …)` — o fluxo de referência que **põe o `LoginThrottle` em serviço**
(lockout OWASP API2). 17 testes. security-review GO, lint 10/10, cargo deny ok.

### Framework padrão da comunidade — fase futura (fora do âmbito desta auditoria)
Falta, para o Seiva ser referência pública ao nível de axum/loco.rs/shuttle:
- **Getting-started de 5 minutos** executável (quando os crates do framework
  publicarem e um projeto gerado compilar standalone — ver dívida de S3).
- **Site de documentação próprio** (mdBook/rustdoc publicado; hoje há `docs/` + Pages de API).
- **Canal de anúncio de breaking changes** (RFCs/discussions + política de SemVer).
- **`CHANGELOG.md`** seguindo *Keep a Changelog* (hoje ausente).
- **Publicação dos crates** (crates.io ou git tag) — desbloqueia o getting-started
  e o `seiva start` ponta-a-ponta num projeto gerado.

## Brokers: advisories RESOLVIDOS (2026-11-04)

Decisão de S1 fechada na opção (a). Subidos os clientes de broker opcionais de
`seiva-messaging`: `async-nats` 0.45→0.51, `lapin` 2.5→4 (um ajuste de API:
`basic_publish` passou a receber `ShortString`), `rskafka` 0.5→0.6. Os 8
advisories RUSTSEC desapareceram (incl. as 5 vulnerabilidades de verificação de
certificados do `rustls-webpki` 0.102 via `async-nats`). Novo license transitivo
`CDLA-Permissive-2.0` (bundle de certificados CA `webpki-root-certs`, dados)
adicionado à allowlist. O passo `--all-features` do CI passou a **gate duro**
(fim do `continue-on-error`); `deny.toml` sem exceções. Workspace verde com
`cargo test --workspace --all-features`.

## Autorização object-level / BOLA fail-closed (2026-11-04, ADR 0005)

`permission_guard` só cobre API5 (function-level). Para API1/BOLA havia
`Principal::require_owns`, mas era **consultivo**: um handler que o esquecesse
servia dados de outro tenant em silêncio. ADR 0005 fecha a porta por tipo:
`Scoped<T>` (em `seiva-http::guard`) embrulha um recurso com o seu tenant e só
deixa ler o valor via `owned_by(&Principal) -> Result<T, Problem>` — sem
`into_inner`/campo público/`Deref`, logo esquecer a verificação é **erro de
compilação**, não fuga em runtime. `require_owns` fica como escotilha explícita
(ex.: lista já filtrada por `WHERE tenant = $1`).

Dívida aceite: adoção é por-módulo e opt-in; e o primitivo vive em `seiva-http`
(construído na costura do interface), por isso a `application` ainda não devolve
`Scoped<T>` diretamente — mover o primitivo para um crate sem transporte é o
refactor que o primeiro módulo multi-tenant real vai forçar.

## Identidade / autenticação (bloqueador #1 do audit) — ADR 0006 (2026-11-04)

Novo crate transport-free `seiva-identity`: um `Principal` único (subject, tenant,
permissions), o trait `Authenticator` (deny-by-default), `TokenAuthenticator`
(dev/test) e `JwtAuthenticator` (verificação OIDC/JWT contra JWKS injetado —
RS256/ES256 só, nunca HS*/`none`; valida iss/aud/exp/nbf; mapeia claims→Principal
com claims de tenant/permissões configuráveis e fallback `scope`). `seiva-http`
passou a importar o `Principal` daqui (re-exportado; `require_owns` virou o trait
`PrincipalExt`) e ganhou o middleware `authn` + `router_with_auth`: sem bearer →
anónimo (rotas públicas servem, guardadas dão 403); bearer inválido → 401 com
`WWW-Authenticate`; bearer válido → `Principal` dos claims verificados, à frente
do `permission_guard`. Provado por crypto real (fixtures RSA+JWKS) e integração
401/403/200.

**Dívida/ressalvas (datadas 2026-11-04):**
- **Fetch/rotação de JWKS e allowlist de emissor (SSRF, API7) ficam de fora** — o
  `JwtAuthenticator` consome um `JwkSet` estático; um porto de refresh vem depois.
  Emissão de tokens é do IdP, não do Seiva.
- **Composição `merge`-depois-`layer`**: em axum, `router(health).merge(módulo)`
  NÃO aplica as camadas do framework (authn/security/request-id) às rotas do
  módulo mescladas depois. Para a autenticação ser efetiva nas rotas reais, a
  composition root tem de mesclar os módulos ANTES de aplicar as camadas (ou usar
  um helper do framework). Fica como follow-up prioritário (toca o scaffold e o
  `serve_router`), relacionado com o bloqueador #7.
- **Unificação do `seiva-mcp`** sobre o `seiva-identity` (o seu `Principal` tem
  `can_write`, não `permissions`, e está acoplado ao DORM) fica como follow-up
  deste mesmo tema; o crate partilhado já existe para o efeito.

### Identidade efetiva ponta-a-ponta (atualização 2026-11-04)

Resolvida a ressalva da composição `merge`-depois-`layer`: `seiva-http` ganhou
`router_with_modules(health, security, auth, modules)`, que mescla as rotas dos
módulos ANTES de aplicar as camadas — a única ordem que faz a authn/headers/limite
valerem nas rotas de módulos (provado por teste: rota de módulo mesclada → bad
bearer dá 401, não é contornada). O `seiva-server` passou a ler o OIDC do ambiente
(`SEIVA_OIDC_JWKS_FILE`/`_ISSUER`/`_AUDIENCE` [+ claims]; trio parcial falha o
boot) e constrói um `JwtAuthenticator` a partir do ficheiro JWKS, montando o
`authn` via `router_with_auth`. Provado AO VIVO: servidor real com JWKS, sem token
→ 200 (anónimo), bad bearer → 401 + `WWW-Authenticate`, JWT RS256 válido assinado
com a chave da fixture → 200.

Pendente (não bloqueia este tema): adotar `router_with_modules` no `main` gerado
pelo scaffold (ligado ao bloqueador #2, publicação+compilação do projeto gerado);
unificação do `seiva-mcp`.

## Fidelidade do contrato OpenAPI (bloqueador #3) — ADR 0007 (2026-11-05)

O descriptor do facade carrega os tipos como *nomes* (string), por isso o gerador
OpenAPI produzia um contrato infiel de duas formas: (1) o corpo de um write era
embrulhado como objeto chaveado pelo nome do parâmetro (`{"cmd":…}`), quando o
`#[controller]` desserializa o corpo diretamente como o DTO (`Valid<CreateNote>`,
e proíbe >1 param de corpo) — um cliente que seguisse o doc era rejeitado; (2) o
schema de qualquer DTO era `{"type":"string","x-seiva-rust-type":"…"}`, afirmando
*string* onde o fio leva um objeto.

Resolvido com `WireSchema` (ADR 0007), sem reflexão: um DTO descreve-se via
`#[derive(WireSchema)]` (trait `delonix_seiva::schema::WireSchema` + impls dos
escalares/`Vec`/`Option`/`&T`), que implementa o schema (objeto composto campo-a-
campo; `Option` fora de `required`) E regista o tipo por nome num inventário
link-time — o mesmo mecanismo que o `#[facade]` já usa para descobrir facades. O
gerador resolve o nome via `registered_schema` ANTES do placeholder (tipo sem
derive degrada graciosamente). **Aditivo**: o descriptor não muda (`ty: &str`
mantém-se), por isso o gerador gRPC e os checks de contrato ficam intocados. O
corpo de um write passa a ser o schema do DTO diretamente (sem envelope). Exemplos
(notes/accounts) e o template do scaffold derivam `WireSchema`.

Provado por efeito: `seiva openapi` documenta o create de `notes` com corpo
`{title}` e resposta `{id,title}`, **0** `x-seiva-rust-type` no documento real.
Testes: gerador 11/11 (corpo-direto, resposta-do-inventário, placeholder p/ tipo
não registado), schema 4/4, fitness que COMPILA o projeto gerado (DTOs com derive)
a passar, workspace inteiro verde.

**Ressalvas (datadas 2026-11-05):**

- **gRPC/proto continua com placeholder** (lê `ty`, mapeamento próprio) — enriquecer
  a mensagem proto a partir do `WireSchema` fica como follow-up.
- **`Vec<u8>`** compõe como array de inteiros (não o `format:"byte"` do mapeador por
  string) quando chega por campo composto — divergência menor, documentada.
- **Colisão de nomes curtos** entre DTOs de crates diferentes (first-match) — herdada
  dos descriptors chaveados por nome curto.
