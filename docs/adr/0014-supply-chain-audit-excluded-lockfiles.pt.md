# ADR 0014 — Auditoria da cadeia de fornecimento dos lockfiles excluídos e acoplados ao DORM

- Estado: Aceite (emendado a 2026-12-15: a auditoria cobre todos os lockfiles fora do workspace, não só os do DORM; ver «Emenda»)
- Data: 2026-11-05
- Decisores: NgolaCloud
- Segue: ADR 0004 (gateway DORM)

## Contexto

O `cargo-deny` corre na CI sobre o workspace (por omissão e all-features) — mas o
workspace **exclui** as crates acopladas ao DORM (`seiva-data-dorm`,
`seiva-outbox-relay`, `seiva-rag-worker`, `seiva-mcp`, `apps/dorm-e2e`), por isso
as suas árvores de dependências — o grafo inteiro do DORM — **nunca são
auditadas**. O brief (§9) é explícito: "A análise default/all-features do
workspace principal não cobre automaticamente tudo"; estender a auditoria aos
lockfiles excluídos, registar excepções com expiração, e nunca baixar a política
para passar.

Auditar esses lockfiles fez de imediato aflorar três avisos que o workspace nunca
viu, todos na árvore do DORM:

- **RUSTSEC-2022-0004** (vulnerabilidade) e **RUSTSEC-2025-0025** (não mantido):
  `rustc-serialize`, puxado transitivamente por `eui48` (suporte de endereços MAC
  em `postgres-types`). O `eui48` usa-o apenas para o codec Decodable/Encodable de
  MAC, não para o parser vulnerável de JSON não confiável, por isso o overflow
  específico não é alcançado aqui.
- **RUSTSEC-2025-0134** (não mantido): `rustls-pemfile 2.x`, um invólucro fino
  puxado por `tokio-postgres-rustls` no caminho TLS do DORM. Sem vulnerabilidade
  conhecida.

A correcção para os três vive na árvore de dependências **do DORM**, não do
Seiva.

## Decisão

**Auditar o lockfile de cada crate excluída em busca de avisos RustSec na CI, com
um `deny.excluded.toml` dedicado cujas únicas flexibilizações são três excepções
temporizadas e fundamentadas que apontam o DORM como dono.**

- O job de CI `dorm-gateway` (com token, onde o DORM resolve) corre `cargo deny
  --config deny.excluded.toml check advisories` por crate excluída, depois de as
  construir/lintar/testar. Um aviso **novo** na árvore do DORM falha agora este
  portão em vez de ser invisível.
- O `deny.excluded.toml` não flexibiliza **nada** globalmente: é só `advisories`
  (`yanked = "deny"`), e a sua lista `ignore` nomeia exactamente os três avisos
  acima, cada um com uma razão, a crate que o puxa, o dono (DORM) e uma data de
  revisão (2026-02-28). O `deny.toml` do workspace fica intocado — o portão
  principal mantém toda a sua força; estas crates nunca entram no grafo do
  workspace de qualquer modo.

## Consequências

**Positivo.** A árvore do DORM é agora auditada em busca de avisos na CI; os três
problemas conhecidos são dívida rastreada (fundamentada, datada, com dono) em vez
de lacunas silenciosas; uma regressão (um novo CVE puxado pelo DORM) parte o
portão.

**Negativo / custo.** Três ignores a re-rever na data, e a largar à medida que o
DORM actualiza (`eui48`/`rustc-serialize`, `rustls-pemfile`). A auditoria só corre
quando `DORM_TOKEN` está configurado (como os outros jobs DORM); sem ele as crates
excluídas não são construídas nem auditadas de todo — inalterado face a antes, mas
vale a pena afirmá-lo.

## Alternativas consideradas

- **Acrescentar os ignores ao `deny.toml` do workspace.** Rejeitada: enlameia o
  portão principal com excepções para crates que o workspace nunca puxa; uma
  config só-advisories separada mantém a política principal imaculada e a dívida
  do DORM explícita.
- **Correr o `check` completo (licenças + bans) sobre as crates excluídas.**
  Adiada: a prioridade da §9 é o portão RustSec/CVE; a árvore grande do DORM
  precisaria da sua própria curadoria de allow-list de licenças, um seguimento
  separado. Avisos primeiro.
- **Ignorar os avisos sem uma config / silenciosamente.** Rejeitada
  categoricamente pela §9 ("Ausência de advisory não prova segurança", as
  excepções precisam de expiração).

## Emenda (2026-12-15): a auditoria cobre todos os lockfiles fora do workspace

A Decisão acima fechou os lockfiles acoplados ao DORM. O mandato que ela cita — o
«estender a auditoria aos lockfiles excluídos» da §9 — está no plural, e uma
medição a 2026-12-15 mostrou que só foi executado para um dos grupos. Dos **22**
ficheiros `Cargo.lock` versionados neste repositório, **13 estavam auditados** (o
próprio workspace pelo `deny.toml`, os cinco crates cujo job corre o `check`
completo, e os sete do ciclo `dorm-gateway` deste ADR) e **nove não estavam**: os
sete lockfiles dos benchmarks e os dois adaptadores de dados sem DORM, o
`seiva-data-sqlx` e o `seiva-data-seaorm`. **O `seiva-data-sqlx` está publicado no
crates.io** — é um dos 35 crates da 0.4.0 — e a árvore de dependências dele não
passava por portão de avisos nenhum.

O que o buraco custou, medido e não suposto. Auditar os nove descobriu quatro avisos
que os portões deste repositório não conseguiam ver, e **só um dos quatro tinha
alerta do Dependabot**:

| Aviso | Pacote | Quem o puxa | Alerta? |
| --- | --- | --- | --- |
| RUSTSEC-2026-0594 (CVE-2026-140014) | `cookie 0.16.2` | `actix-web 4.22.0` (`^0.16`) | sim |
| RUSTSEC-2026-0258 (DoS, DATA frames vazios) | `h2 0.3.27` | `actix-http 3.22.4` (`^0.3.27`) | **não** |
| RUSTSEC-2024-0449 (sem manutenção) | `unsafe-libyaml 0.2.11` | `serde_yaml_ng 0.10.0` (loco) | **não** |
| RUSTSEC-2026-0543 (sem manutenção) | `chrono 0.4.45` | `loco-rs`/`loco-gen 1.4.0` | **não** |

O quarto só apareceu à segunda medição, e a razão merece ficar registada: a
primeira passagem correu `cargo deny --config deny.toml` sobre estes lockfiles, e o
`deny.toml` já ignora o aviso do chrono pela sua própria razão, que nada tem a ver
com isto — o backend opcional de kafka. Pedir emprestada uma política é pedir
emprestadas as excepções dela, e o achado ficou escondido até o portão correr com a
configuração com que vai mesmo para a CI. Um portão só está medido quando corre o
comando que vai correr na CI.

A negação de serviço do `h2` é o caso que decide a questão: as duas ferramentas
têm zonas cegas complementares. Um aviso que só existe no GHSA é invisível ao
`cargo-deny` (a subida da `jsonwebtoken` no `seiva-identity`, na 0.4.0, é a
imagem ao espelho), e um aviso do RustSec num lockfile que ninguém audita é
invisível às duas. Nenhuma substitui a outra.

Os dois adaptadores mediram **limpo** (`rc 0`) contra a política estrita do
workspace, por isso o portão não lhes custa nada e impede que uma regressão entre
em silêncio.

**A extensão.** O `cargo deny … check advisories` passa a correr também:

- **por adaptador, no job `adapters` que é dono dele**, com configuração própria
  de cada um: o `seiva-data-dorm` mantém o `deny.excluded.toml` (a árvore do DORM
  *é* a dívida lá registada), enquanto o `seiva-data-sqlx` e o
  `seiva-data-seaorm` passam pelo `deny.toml` estrito do workspace. O portão
  pertence ao job que é dono do adaptador: encostar ao `dorm-gateway` para cobrir
  um dos três foi exactamente como este buraco se abriu.
- **sobre os sete lockfiles dos benchmarks, no job `audit`**, que já tem o
  `cargo-deny` instalado, com um `deny.benchmarks.toml` novo. Os quatro ignores dele
  seguem a política de excepções deste próprio ADR — crate que puxa, dono, data de
  revisão — e cada um carrega a **prova** de que a correcção é inalcançável aqui:
  o `cargo update --precise` é recusado para o `cookie` (o `actix-web` exige
  `^0.16`) e para o `h2` (o `actix-http` exige `^0.3.27`), e o `unsafe-libyaml`
  tem `patched = []`, logo não há versão que o corrija. Os projectos de benchmark
  são fixtures: nunca publicados, nunca em produção, cada um a servir uma só rota
  JSON.

Licenças e bans ficam fora do âmbito para os benchmarks, pela razão que este ADR
já deu para a árvore do DORM: uma framework de terceiros que este repositório não
distribui precisaria da sua própria curadoria de allow-list. Avisos primeiro.

## Emenda (2026-12-26) — a árvore do DORM saiu

A ADR 0063 retirou os crates que dependiam do DORM, e o `deny.excluded.toml` com as suas quatro excepções.
Cada crate fora do workspace é agora verificado com o `deny.toml` estrito, pelo job que o compila.
Os benchmarks ficam com o `deny.benchmarks.toml`.
