# Validação e DTOs

> A **validação de entrada** do Seiva — entrada validada na fronteira, com erros
> honestos e legíveis por máquina.

Os tipos de fio de um método de fachada são os seus próprios **DTOs** (nunca
entidades de domínio). Um DTO de escrita declara o seu formato com `serde`, as suas
regras com `Validate`, e o seu schema com `WireSchema`. O `Validate` e o
`ValidationError` vêm do `seiva-core`, por isso a fachada não precisa de um crate de
transporte.

```rust
#[derive(Debug, Clone, Deserialize, Serialize, WireSchema)]
pub struct CreateRecord { pub title: String }

impl Validate for CreateRecord {
    fn validate(&self) -> Result<(), ValidationError> {
        if self.title.trim().is_empty() {
            return Err(ValidationError::new("title must not be empty"));
        }
        Ok(())
    }
}
```

## O extractor `Valid<T>`

O controlador gerado lê um corpo de escrita com `seiva::http::Valid<T>`: desserializa
o JSON para `T` e depois chama `T::validate()`. O corpo **é** o DTO — não há objecto
de envolvimento. Em caso de falha:

- um corpo que não venha como `application/json` (ou `application/*+json`), ou sem
  `Content-Type` → `415`;
- um corpo JSON malformado ou uma incompatibilidade de tipo → **`422 Unprocessable
  Entity`**;
- um campo que o DTO não declara → `422`, com o nome do campo;
- um `ValidationError` de `validate()` → `422`, com a tua mensagem;
- um corpo acima do limite de tamanho → `413`.

Cada um é um `Problem` RFC 9457 com o seu próprio `type`, listado em
[Tipos de problema](../reference/problem-types.md).

A validação é um método sobre o tipo, corrida na fronteira, e a falha é uma resposta
de problema tipada — não uma reflexão tardia aparafusada por handler.

## Um campo que se pode limpar

Numa actualização, um `Option<T>` não distingue um campo omitido de um `null`. O `Change<T>`, do
`seiva_core::wire`, distingue:

| No JSON | Em Rust | Significado |
| --- | --- | --- |
| o campo é omitido | `Change::Keep` | deixa como está |
| `"due": null` | `Change::Clear` | remove o valor |
| `"due": "2027-01-31"` | `Change::Set(value)` | guarda este |

```rust
#[derive(Debug, Default, Deserialize, Serialize, WireSchema)]
#[serde(default)]
pub struct UpdateTask {
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Change::is_keep")]
    pub due: Change<String>,
}
```

Aqui o `title` pode mudar e não se pode limpar; o `due` pode ser limpo. O serviço de aplicação
aplica-o à linha que leu, com `cmd.due.apply_to(&mut task.due)`, e o `validate()` verifica o novo
valor com `self.due.value()`.

- Os dois atributos do `serde` são precisos. Sem o `default`, um pedido que omita o campo é um
  `422`; sem o `skip_serializing_if`, escrever um `Keep` é um erro. Nenhum deles limpa nada.
- O `Set` substitui o campo inteiro, incluindo listas e objectos aninhados.
- O documento OpenAPI e o cliente TypeScript mostram o `null` como valor só desse campo.
- Mudar um campo já publicado de `Option<T>` para `Change<T>` dá ao `null` um efeito novo. Um
  cliente que envie `null` no que não preencheu começa a apagar dados.

O `examples/vms` usa-o na nota de uma VM, em `PATCH /v1/projects/{project}/vms/{vm}`. Um `PUT` é para o
outro caso, em que o cliente envia o valor inteiro: aí as etiquetas de uma VM são um simples `Vec<String>`.

## Onde vive a validação

Mantém a validação de *entrada* em `Validate` (formato, campos obrigatórios,
formatos). Mantém as *regras de negócio* na camada de domínio (p. ex. um
`Record::new` que rejeita um título vazio) — o domínio impõe invariantes
independentemente do transporte. O DTO valida o pedido; o domínio valida a verdade.

## Fidelidade de schema

Como o DTO deriva [`WireSchema`](../reference/wire-schema.md), o documento OpenAPI
mostra os seus campos reais e quais são obrigatórios — para que um cliente veja
exactamente o que o `Valid<T>` vai aceitar, sem deriva entre os docs e o servidor
(ADR 0007).

## Relacionado

- [Controladores e encaminhamento](transport/controllers-and-routing.md) · [Pedidos e respostas](transport/request-and-response.md)
- [Documentos da API](api-documents.md) · [ADR 0007 — WireSchema](../adr/0007-wire-schema-contract-fidelity.md)

---

*Parte da [documentação do Seiva](../index.md).*
