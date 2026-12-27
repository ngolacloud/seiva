# Fachadas: o contrato

Uma **fachada** é o contrato público versionado de um módulo: um trait anotado com
`#[seiva_core::facade]`. É a única fonte de verdade — as rotas HTTP, o documento
OpenAPI, o serviço proto e as verificações de permissão derivam-se todos dela,
nunca são escritos à mão.

## Declarar uma fachada

```rust
use seiva_core::{facade, WireId, WireSchema};

#[derive(Debug, Clone, serde::Deserialize, serde::Serialize, WireSchema)]
pub struct CreateNote { pub title: String }

#[derive(Debug, Clone, serde::Serialize, WireSchema)]
pub struct NoteDto { pub id: WireId, pub title: String }

#[facade(version = "v1")]
pub trait Notes {
    #[requires("notes.create")]
    async fn create(&self, cmd: CreateNote) -> Result<NoteDto, NoteError>;
}
```

- **`#[facade(version = "v1")]`** — marca o trait como um contrato numa versão. As
  versões vivem lado a lado (`/v1/…`, `/v2/…`). Um `path = "projects/{project}/vms"` opcional põe-no
  [sob um recurso pai](controllers-and-routing.md#uma-fachada-sob-um-recurso-pai).
- **`#[requires("notes.create")]`** — a permissão que um chamador tem de deter para
  este método. Lida do descriptor e imposta antes de o handler correr.
- **`#[route(DELETE, "{id}")]`** — opcional: o verbo HTTP e o caminho, quando o nome do método não dá
  os que queres. Ver
  [declarar o verbo e o caminho](controllers-and-routing.md#declarar-o-verbo-e-o-caminho).
- **Os DTOs** são os tipos do wire: derivam `serde` e
  [`WireSchema`](../../reference/wire-schema.md) para que o documento OpenAPI
  carregue os seus campos reais (não um placeholder opaco). Um DTO de escrita também
  implementa [`Validate`](../validation.md).
- **Cada método diz quem o pode chamar:** `#[requires("…")]`, ou `#[public]` para
  qualquer um.

## O erro é um tipo

Dá à fachada uma variante de erro por cada maneira de falhar, e associa cada uma a um
estado. É o tipo que decide a resposta, nunca o texto de uma mensagem:

```rust
pub enum NoteError { Invalid(String), Internal }

impl From<NoteError> for Problem {
    fn from(error: NoteError) -> Self {
        match error {
            NoteError::Invalid(detail) => Problem::unprocessable_entity(detail),     // 422
            NoteError::Internal => Problem::internal("an internal error occurred"),  // 500
        }
    }
}
```

O `Problem`, o `Validate` e o `Ctx` vêm do `seiva-core`, que não traz transporte: uma
fachada depende dele, do `seiva` e do `serde`, e não do axum.

## Saber quem chama

Um método que precise de quem chama ou do tenant recebe primeiro o contexto do pedido:

```rust
#[requires("notes.create")]
async fn create(&self, ctx: &Ctx, cmd: CreateNote) -> Result<NoteDto, NoteError>;
```

O `ctx.principal()` é quem está a chamar e o `ctx.scope()` é o tenant para a transacção. O
contexto vem do token verificado, por isso não faz parte do corpo nem do contrato
publicado. Ver [Autorização](../authorization.md).

## O que gera (sem magia escondida)

A macro apenas *acrescenta* um `NotesFacade` de tamanho zero cujo `DESCRIPTOR`
lista o nome, a versão e os métodos (cada um com o seu `requires` e assinatura), e
regista-o num inventário em tempo de link. O equivalente escrito à mão está
documentado em `seiva::contract`; corre `seiva expand` para o veres. Nada é
reflectivo — o descriptor é conhecido em tempo de compilação.

Como cada fachada se regista a si própria, o `/openapi.json` de um serviço em
execução (e `seiva openapi`/`proto`) lista **cada módulo montado** sem registo
central para manter — fechando o OWASP API9 (inventário inadequado).

## As camadas à volta dela

A fachada é o topo das cinco camadas de um módulo: `domain` (entidades/regras),
`application` (o caso de uso sobre portas), `infrastructure` (adaptadores) e
`interface` (o controlador). Os DTOs e o trait da fachada são o que os outros
módulos e os transportes vêem; a implementação fica privada. Ver
[Arquitectura](../../architecture.md). As camadas são cinco crates por omissão, ou cinco
módulos de um só crate com `seiva module new <name> --shape lite`; a fachada escreve-se da
mesma forma nos dois casos.

## Relacionado

- [Controladores e encaminhamento](controllers-and-routing.md) · [Validação](../validation.md)
- [O descriptor do contrato](../../reference/contract-descriptor.md) · [ADR 0007 — WireSchema](../../adr/0007-wire-schema-contract-fidelity.md)

---

*Parte da [documentação do Seiva](../../index.md).*
