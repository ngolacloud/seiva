# ADR 0067 — Uma aplicação pode responder os erros no formato que já publicou

- Estado: Aceite (2026-12-28; construído)
- Data: 2026-12-28
- Decisores: NgolaCloud
- Segue: ADR 0007 (fidelidade do contrato), ADR 0003 (uma facade converte os seus erros num `Problem`)

## Contexto

Todos os erros de um serviço Seiva são um `application/problem+json` do RFC 9457. É a escolha certa por
omissão para um serviço novo.

Um produto com uma API publicada tem clientes que lêem outra forma. O delonix-meet responde
`{"error", "code", "details", "request_id"}` em 441 operações, lidas pelo seu cliente web e por um módulo
Odoo. Passar um só módulo para o `#[seiva::controller]` partia-os
([issue 288](https://github.com/ngolacloud/seiva/issues/288)).

## Decisão

**O `ErrorFormat::json` recebe uma função de um `Problem` para um tipo da aplicação. Aplicado ao router,
escreve esse tipo como corpo de todos os erros que o Seiva produz, e descreve-o no documento OpenAPI.**

```rust
let format = ErrorFormat::json(|problem| ApiFailure { /* … */ });
let app = format.apply(router_with_modules(health, &security, auth, modules));
```

1. **O corpo e o schema vêm de um só tipo**, que deriva `Serialize` e `WireSchema`. O documento não pode
   descrever um corpo que o serviço nunca envia.
2. **O estado e os cabeçalhos não são da função.** O `Retry-After` e o `WWW-Authenticate` ficam, e o estado é
   o que o documento indica.
3. **O problema viaja ao lado da resposta**, nas suas extensões, e o corpo é escrito de novo a partir dele.
   Nada é interpretado. Um serviço sem formato paga apenas por o guardar ali.
4. **Pertence a um router**, e não ao processo, por isso dois routers num binário podem diferir.
5. **O componente do documento mantém o nome `Problem`**, para um cliente gerado manter o nome do seu tipo.

## Alternativas consideradas

- **`Fn(&Problem) -> Response`**, como a issue propunha. A função podia esquecer o estado, e nada ligava o seu
  corpo ao documento.
- **Uma definição de todo o processo**, como é o `set_expose_error_details`. É mais curta de construir, e faz
  com que os testes de um processo dependam uns dos outros.
- **Um middleware da aplicação que reescreve o corpo.** Interpreta JSON acabado de escrever, e deixa o
  documento errado.
- **Escolher pelo `Accept`.** Os clientes existentes enviam `application/json` ou nada.

## Consequências

- **O que não é um `Problem` fica como está**: o `404` vazio de um caminho sem rota, o `408` do timeout, e os
  módulos com formato próprio, como o SCIM, o MCP e o gateway de IA.
- **O `seiva openapi` imprime o documento a partir do `main` da aplicação**, que tem por isso de chamar aí o
  `ErrorFormat::describe`. O documento servido não precisa de nada.
- **Os clientes da aplicação perdem o que o RFC 9457 dá** e a função deixa de fora, como o `type`.

## Estado da implementação (2026-12-28)

**Construído.** `seiva::http::ErrorFormat`. Testes: `crates/seiva/tests/controller/error_format.rs`, com a guarda, a
autenticação, um corpo recusado, o limite de pedidos e o documento servido.
