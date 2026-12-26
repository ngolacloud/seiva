# O Seiva num relance

O Seiva permite-te escrever um backend como um **binário Rust compilado**:
tratamento rápido de pedidos com uma única fonte de verdade e documentação gerada,
mais as *baterias* que esperas — uma camada de dados, um sistema de autenticação,
segurança por omissão e um gerador de projectos.

## A grande ideia

**Um módulo é dono dos seus dados e expõe um único contrato legível por máquina.
Todo o transporte é derivado desse contrato — nunca escrito à mão.**

Escreves uma *fachada* — um trait versionado anotado com `#[seiva_core::facade]`:

```rust
#[facade(version = "v1")]
pub trait Notes {
    #[requires("notes.create")]
    async fn create(&self, cmd: CreateNote) -> Result<NoteDto, NotesError>;
}
```

A partir dessa única declaração, o Seiva deriva:

- a **rota HTTP** (`POST /v1/notes`) via `#[seiva::controller]`;
- o **documento OpenAPI 3.1** — com as formas *reais* de pedido/resposta, porque
  os DTOs derivam [`WireSchema`](../reference/wire-schema.md) (sem envelope `cmd`,
  sem marcadores opacos);
- a **verificação de permissão** (`notes.create`), imposta antes de o handler
  correr;
- um documento de serviço **proto3** (`seiva proto`).

Sem reflection: está tudo conhecido em tempo de compilação, e cada macro tem um
equivalente documentado escrito à mão («sem magia escondida»).

## Um módulo são cinco camadas

Por omissão cada camada é um crate, por isso é o compilador que impõe a
arquitectura — não consegues violar a regra de dependência e mesmo assim compilar
(ver [Arquitectura](../architecture.md)):

```
interface ─▶ application ─▶ domain
   │             │
   └─▶ facade ◀──┘        infrastructure ─▶ application
```

- **facade** — o contrato versionado + os DTOs de wire (`serde`, `Validate`, `WireSchema`).
- **domain** — entidades e regras; não depende de nada além do kernel partilhado.
- **application** — o caso de uso sobre *portas* só-trait; livre de transporte e de
  camada de dados, por isso testa-se em unidade sem servidor nem base de dados.
- **infrastructure** — adaptadores (um módulo novo começa em memória; `seiva::persistence::sqlx`
  para Postgres).
- **interface** — o `#[seiva::controller]` e a geração do OpenAPI.

Um módulo pequeno pode manter as cinco camadas num **só** crate (`seiva module new
<name> --shape lite`); a mesma regra é então verificada pelo `seiva lint`.

## O que recebes

- **Linguagem / runtime** — Rust, sem GC, um único binário compilado.
- **OpenAPI + UI de docs automáticos** — fiéis, gerados a partir do contrato.
- **Validação orientada a tipos** — `serde` + `Validate`, problemas RFC 9457.
- **Camada de dados** — sqlx por omissão, com outbox transaccional; SeaORM, DORM
  (experimental) ou a tua própria fonte por escolha. O `seiva db` conduz as migrações.
- **Geração de projecto** — `seiva project new` / `seiva module new`.
- **Autenticação incorporada** — JWT/OIDC verificado, chaves de API e sessões
  rotativas via `seiva::identity`, negação por omissão.
- **Trabalho fora do pedido** — eventos, workers, jobs duráveis, mail, notificações.
- **Ficheiros e actualizações ao vivo** — armazenamento de objectos (local ou S3), WebSocket e SSE.
- **Build cloud-native** — distroless, não-root, `/health/live` e `/health/ready`.
- **Consola de admin** — uma extensão por adesão, `seiva ext add console-admin`.

A aposta do Seiva: **uma experiência de desenvolvimento ergonómica e com baterias
incluídas, sem GC, implantada como um único binário distroless.** Para um boletim
honesto e medido contra outras stacks, ver o
[panorama competitivo](../competitive-landscape.md).

## O que existe hoje

Tudo o que está na lista acima está construído e testado. O Seiva é **pré-1.0**, por
isso uma versão minor ainda pode mudar a API ([estabilidade](../stability.md)).
Decidido e só em parte construído: um ORM nativo, o `seiva-orm`, e um grafo de crates
desenhado à volta de um `seiva-core` sem I/O
([ADR 0056](../adr/0056-cloud-native-platform-framework.md)). O
[registo de engenharia](../progress.md) e os [ADRs](../internals/adrs.md) guardam o
registo.

---

*Parte da [documentação do Seiva](../index.md). A seguir:
[Instalação rápida](quick-install.md).*
