# Pedidos e respostas

Como um pedido flui através de um serviço Seiva, e como os resultados e os erros
voltam no wire.

## O ciclo de vida

Um pedido entra nas camadas do framework (a mais externa primeiro), chega a uma
rota de módulo, e o handler gerado corre o caso de uso:

```
request → request-id → security headers → authn → rate limit → CORS →
          timeout → body-size limit → route handler → facade method → response
```

As camadas estão cobertas em [middleware e a pilha de camadas](middleware-layers.md);
esta página é sobre o que o handler lê e devolve.

## Ler o pedido

O handler `#[seiva::controller]` extrai exactamente o que o método precisa:

- um corpo de **escrita** é desserializado e validado como o DTO da fachada
  (`seiva::http::Valid<T>`) — o corpo **é** o DTO (ver [Validação](../validation.md));
- um **`get`** lê o id a partir do caminho; um **`list`** lê uma consulta opcional.

Um corpo de tamanho excessivo (acima do limite por omissão de 1 MiB) é rejeitado com
`413` antes de o handler correr, um que não venha como JSON com `415`, e um campo que o
DTO não declara é recusado com `422`. Para ficheiros grandes, ver
[Armazenamento de objectos](../object-storage.md).

Uma API que foi publicada a ignorar esses campos pode continuar a fazê-lo, uma fachada de cada vez:

```rust
#[seiva::facade(version = "v1", unknown_fields = "ignore")]
```

Cada pedido com um fica no log em `info`, com o DTO e o campo, para saberes quando é seguro tirar a opção. Um campo
opcional mal escrito também passa a ser ignorado, e o cliente não é avisado (ADR 0068).

## Respostas

- **Sucesso** — o valor `Ok` da fachada é serializado para JSON com o estado da
  convenção: `201 Created` para `create`, `200 OK` caso contrário.
  Um `create` também envia `Location`, quando a fachada tem um `get` no mesmo caminho com mais um parâmetro, como
  `{id}`, e a resposta tem um campo com esse nome.
- **Falha** — o tipo de erro da fachada converte-se, pelo seu `From<…> for Problem`, num
  problema RFC 9457
  [`Problem`](../../reference/crates/index.md) (`application/problem+json`): um erro
  legível por máquina com um `type`, `title`, `status` e `detail`. As falhas de
  validação tornam-se `422 Unprocessable Entity`; um `#[requires]` não satisfeito é
  `403` (ou `401` quando não foi fornecida credencial, ou foi uma inválida).

  Uma aplicação cujos clientes já lêem outra forma pode mantê-la, com
  `ErrorFormat::json(…).apply(router)`: escreve o corpo de cada `Problem` a partir de um tipo
  teu, e descreve esse tipo no documento OpenAPI (ADR 0067).

  Uma fachada que precise de dizer ao cliente mais do que o texto pode acrescentar
  membros de extensão RFC 9457 (§3.2) com `Problem::with_extension(name, value)`;
  aparecem ao lado dos membros padrão. Um nome padrão (`type`, `title`, `status`,
  `detail`, `instance`, `request_id`) nunca é sobreposto por uma extensão: o
  `with_extension` ignora-o, e uma compilação de depuração entra em pânico para
  apanhar o engano.

  ```rust
  Problem::conflict("an organisation has at most 5 domains")
      .with_type("urn:example:limit-exceeded")
      .with_extension("limit_key", "org.domains.max")
      .with_extension("effective_value", 5)
  ```

Cada resposta — incluindo uma que foi curto-circuitada (um `429`, um `401`, um
preflight CORS) — carrega os cabeçalhos seguros e um `request-id` de correlação,
porque essas camadas são as mais externas.

## Tipo de conteúdo

Os pedidos e as respostas são JSON. Os DTOs derivam `serde`, e
[`WireSchema`](../../reference/wire-schema.md) publica as suas formas reais no
documento OpenAPI, para que um cliente programe contra os corpos exactos que o
servidor aceita e devolve.

## Relacionado

- [Controladores e encaminhamento](controllers-and-routing.md) · [Middleware e camadas](middleware-layers.md)
- [Validação](../validation.md) · [Segurança](../security.md)

---

*Parte da [documentação do Seiva](../../index.md).*
