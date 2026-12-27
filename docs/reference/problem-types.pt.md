# Tipos de problema

Todo o erro que o Seiva devolve é um documento de problema do
[RFC 9457](https://www.rfc-editor.org/rfc/rfc9457), e todo o problema que esta
framework constrói leva um **`type`**: um identificador estável sob
`urn:seiva:`.

```json
{
  "type": "urn:seiva:permission-required",
  "title": "Forbidden",
  "status": 403,
  "detail": "permission `notes.create` is required",
  "instance": "/notes",
  "request_id": "01JF7Q..."
}
```

## Traduza o tipo, nunca o título

O RFC 9457 define o `title` como um resumo legível **para um cliente que não
reconhece o tipo**. É um recurso, não um rótulo: mude-se a frase e qualquer
tradução assente nela parte-se, e um produto que a traduza passa a ter de levar
as frases inglesas do servidor nos seus próprios catálogos.

A chave é o `type`. Um cliente que fala nove línguas procura
`urn:seiva:permission-required` e desenha a sua própria frase, na sua língua e
com as suas palavras — e a prosa do servidor nunca chega a um ecrã.

## Os nomes são contrato

| Regra | Porquê |
| --- | --- |
| Um nome nunca muda depois de publicado | O cliente já o aprendeu; renomear um parte todos os clientes de uma vez |
| O nome é o do **tipo**, não o do sítio | Dois sítios que recusam pela mesma razão levam o mesmo tipo: ao cliente não serve de nada saber que função disse não |
| `urn:` e não `https://` | Um URI desreferenciável promete uma página que alguém tem de servir para sempre; um identificador não precisa de ser página para ser estável |
| Minúsculas com hífenes, ASCII | É um identificador e não prosa — garantido por um teste |

## A lista publicada

As constantes vivem em `seiva_core::wire::problem_type`, e o `problem_type::ALL` é
a lista inteira, para um cliente que queira conferir o seu catálogo contra ela.

| `type` | Estado | Quer dizer |
| --- | --- | --- |
| `urn:seiva:unauthorized` | 401 | A credencial apresentada não autenticou |
| `urn:seiva:authentication-required` | 401 | A operação é guardada e não foi apresentada credencial |
| `urn:seiva:credential-rejected` | 401 | A autenticação correu e recusou a credencial |
| `urn:seiva:forbidden` | 403 | A guarda de permissões recusou quem chamou |
| `urn:seiva:resource-not-owned` | 403 | O recurso é de outro inquilino — não há permissão que o conceda |
| `urn:seiva:permission-required` | 403 | É precisa uma permissão nomeada e quem chama não a tem |
| `urn:seiva:not-found` | 404 | Não existe tal recurso |
| `urn:seiva:conflict` | 409 | O pedido choca com o estado actual do recurso |
| `urn:seiva:idempotency-key-reused` | 409 | A chave já foi usada antes com outro pedido |
| `urn:seiva:idempotent-request-in-progress` | 409 | O primeiro pedido com esta chave ainda está a correr |
| `urn:seiva:idempotency-key-invalid` | 400 | O cabeçalho `Idempotency-Key` falta ou está malformado |
| `urn:seiva:request-body-rejected` | 400/413 | O corpo não se conseguiu ler, ou era grande de mais |
| `urn:seiva:unsupported-media-type` | 415 | O pedido não declara o corpo como JSON |
| `urn:seiva:unprocessable-entity` | 422 | O corpo leu-se mas não validou |
| `urn:seiva:malformed-json` | 422 | O corpo não é JSON bem formado |
| `urn:seiva:unknown-field` | 422 | O corpo leva um campo que o esquema não aceita |
| `urn:seiva:validation-failed` | 422 | Uma regra de validação recusou um corpo bem formado |
| `urn:seiva:too-many-requests` | 429 | Um limite de ritmo foi excedido |
| `urn:seiva:rate-limit-exceeded` | 429 | O limite de ritmo deste chamador foi excedido |
| `urn:seiva:internal` | 500 | O servidor falhou, e a causa não é de quem chama saber |
| `urn:seiva:authentication-unavailable` | 500 | A autenticação não correu, por isso nada se decidiu sobre a credencial |
| `urn:seiva:service-overloaded` | 503 | O serviço largou este pedido para se manter de pé |
| `urn:seiva:rate-limiter-unavailable` | 503 | O armazém partilhado do limite está indisponível e a política fecha |
| `urn:seiva:route-timed-out` | 504 | A rota excedeu o seu próprio prazo |

## O `about:blank` continua a ser uma resposta

O `Problem::new(status, title)` deixa o tipo em `about:blank`, que o RFC 9457
define como «nenhuma semântica além do código de estado». É a resposta honesta
quando quem chama não disse o que correu mal, e é por isso que o `new` é o único
construtor que não define um tipo. Quem sabe, di-lo:

```rust
Problem::new(StatusCode::PAYMENT_REQUIRED, "Payment Required")
    .with_type("urn:acme:subscription-lapsed")
```

Os tipos próprios de uma aplicação pertencem ao espaço de nomes dela, não ao
`urn:seiva:`.

## Relacionado

- [Wire schema](wire-schema.md) — como um DTO descreve a sua própria forma
- [ADR 0007](../adr/0007-wire-schema-contract-fidelity.md) — fidelidade do contrato
