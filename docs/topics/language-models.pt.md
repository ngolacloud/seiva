# Modelos de linguagem

> **Estado: fases G1–G3 e G7 do [ADR 0048](../adr/0048-ai-gateway-and-llm-harness.md).** O
> port do modelo, as rotas e os codecs dos fornecedores estão no `seiva::llm` (feature `llm`);
> as etapas do gateway (identidade, orçamento, mascaramento, guardrails, auditoria) no
> `seiva::ai_gateway` (feature `ai-gateway`), in-process ou atrás de endpoints compatíveis com OpenAI e Anthropic (o
> binário `apps/ai-gateway`), para chat e para embeddings.

Um caso de uso que precisa de um modelo depende de uma **rota**, nunca de um fornecedor. A
rota diz que upstreams a podem servir, por ordem de fallback, e para onde os dados podem ir.

## Rotas e residência

```rust
use seiva::llm::{Residency, Route, Router};

let router = Router::builder()
    .provider(anthropic, Residency::Abroad)   // processes data outside the country
    .provider(local, Residency::InCountry)    // a model on the organisation's network
    .route(Route::new("hr-assistant", Residency::InCountry).requires("llm.hr").upstream("local", "llama3.3"))
    .route(
        Route::new("support-chat", Residency::Abroad)
            .requires("llm.support")
            .upstream("anthropic", "claude-sonnet-5-5")
            .upstream("local", "llama3.3"),
    )
    .build()?;
```

O `build()` recusa uma tabela errada em vez de falhar na altura do pedido:

- uma rota `in_country` com um upstream `abroad` — os dados pessoais poderiam sair do país;
- uma rota sem `.requires("permission")` nem `.public()` — a mesma regra fail-closed de um
  método de facade sem `#[requires]` ([ADR 0019](../adr/0019-fail-closed-authorization.md));
- um fornecedor desconhecido, uma rota sem upstream, um nome repetido.

## Rotas de embeddings

Uma rota serve um tipo de chamada: chat por omissão, ou embeddings. Uma rota de chat nunca
responde a uma chamada de embeddings, nem o contrário, salvo se foi declarada para os dois.

```rust
use seiva::llm::{Residency, Route, RouteKind, Router};

let router = Router::builder()
    .provider(openai.clone(), Residency::Abroad)
    .embedder("openai", openai, Residency::Abroad)      // o mesmo fornecedor, o lado dos embeddings
    .embedder("local", local_embedder, Residency::InCountry)
    .route(
        Route::new("docs-embed", Residency::InCountry)
            .with_kind(RouteKind::Embedding)             // ou RouteKind::ChatAndEmbedding
            .requires("llm.embed")
            .upstream("local", "bge-m3"),
    )
    .build()?;

let vectors = router.embed("docs-embed", &texts).await?;
```

Os upstreams de uma rota de embeddings têm de estar registados com `.embedder(..)` (senão o
`build()` di-lo), e a regra de residência é a mesma. O próprio router é um `Embedder` cujo
`model` é a rota, por isso um ingestor guarda o router e nomeia a rota. Para chamadas feitas
em nome de pessoas, faz os embeddings pelo gateway (abaixo).

## Chamar um modelo

```rust
use seiva::llm::{ChatModel, ChatRequest};

let chat = router.route("support-chat")?;          // a ChatModel
let answer = chat.complete(&ChatRequest::new(512).system("Be brief.").user("Olá")).await?;
println!("{} (served by {:?})", answer.text(), answer.upstream);
```

O `max_tokens` é obrigatório. O `stream(..)` devolve os pedaços e acaba sempre com
`StreamEvent::Completed`, com a resposta inteira. As ferramentas são `ToolSpec`; as chamadas
do modelo voltam como `Content::ToolUse`, e os resultados seguem como `Content::ToolResult`.

## Retry, timeouts e fallback

Cada tentativa tem um limite de tempo (`attempt_timeout`, 120 s por omissão; em streaming,
a espera por cada evento). As falhas transitórias — erro de transporte, timeout, `429`,
`5xx`, o `529` da Anthropic — repetem-se no mesmo upstream com o backoff de todo o framework
(`RetryPolicy`). Uma falha própria de um fornecedor (`401`, `403`, `404`) passa ao upstream
seguinte sem repetir. Um pedido mal formado (`400`, `422`) pára a rota: falharia em todo o
lado. Um stream só faz fallback antes do primeiro evento.

## Fornecedores

| Fornecedor | Construtor | Credencial |
|---|---|---|
| Anthropic | `Anthropic::new(transport, creds)` | `ANTHROPIC_API_KEY` |
| OpenAI | `OpenAiCompatible::openai(transport, creds)` | `OPENAI_API_KEY` |
| Google Gemini | `OpenAiCompatible::gemini(transport, creds)` | `GEMINI_API_KEY` |
| vLLM, Ollama, Azure, um gateway compatível com OpenAI | `OpenAiCompatible::new(name, endpoint, transport, creds)` | opcional, `.with_credential(..)` |

Um endpoint é `https`, a menos que a raiz de composição aceite um em texto claro com
`Endpoint::allow_plaintext(..)` — para um modelo numa rede que a organização controla.

## Credenciais e o transporte

As chaves dos fornecedores vêm de uma `CredentialSource` (`EnvCredentials` por omissão). Um
`Secret` imprime `***`, a chave segue num só cabeçalho marcado como sensível, e um erro nunca
a leva — mesmo quando um fornecedor ecoa o pedido.

Os codecs não ligam nenhum cliente HTTP: enviam pelo port `HttpTransport`. Em produção usa
o `seiva::llm::client` (feature `llm-client`), que nunca segue um redirect (levaria a chave para outro host). É
também nesse port que entra o cliente de saída guardado do
[ADR 0045](../adr/0045-egress-ssrf-guard.md).

## O gateway: cada chamada pelas mesmas etapas

Um produto que chama um modelo **em nome de pessoas** passa pelo `seiva::ai_gateway`, não
directamente pelo router. As etapas correm por uma ordem fixa e cada uma falha fechado;
todos os resultados, recusas incluídas, vão para a auditoria.

```text
Identify → Authorize → Budget.reserve → Mask → Guard.input
        → model → Guard.output → Unmask → Budget.settle → Audit
```

```rust
use seiva::ai_gateway::{BudgetScope, Caller, Gateway, InMemoryBudget};

let gateway = Gateway::builder(router)
    .budget(Arc::new(InMemoryBudget::new(clock, Duration::from_secs(86_400)).per(BudgetScope::Principal, 200_000)))
    .audit(audit_sink)                              // the AuditSink of ADR 0013/0043
    .tool("customer_lookup", "customers.read")     // a tool the model may be offered, and who may offer it
    .area_in_country("hr")                         // HR data never goes to an abroad route
    .build()?;

let caller = Caller::new(principal).in_area("support").with_request_id(request_id);
let gated = gateway.complete(&caller, "support-chat", request).await?;
```

| Etapa | O que faz |
|---|---|
| Identify | recusa um principal anónimo |
| Authorize | a permissão da rota; uma área `in_country` não usa uma rota `abroad`; cada ferramenta oferecida tem de estar registada e o chamador tem de ter a sua permissão |
| Budget | reserva o tamanho do pedido mais o `max_tokens` no orçamento do principal, do tenant e da área; uma falha da base pára a chamada |
| Mask | os dados pessoais passam a `‹TAX_ID_1›`, `‹EMAIL_1›`…; uma credencial recusa o pedido; o resultado das ferramentas vai dentro de `<untrusted_data>` e o modelo é avisado de que é dado |
| Guard (entrada/saída) | os teus `Guardrail`; embutidos: nenhuma credencial na resposta, nenhuma chamada a uma ferramenta que não foi oferecida; o `JsonOutput` e o `SizeLimit` vêm prontos |
| Unmask | os marcadores voltam ao valor original para um chamador com direito a eles (`RevealPolicy`) |
| Settle, Audit | o uso real é contado — e a reserva, para uma chamada que falhou depois de sair ou para o uso que o fornecedor não declarou; um registo por chamada com contagens e nomes, nunca valores |

Os detectores embutidos cobrem o bilhete de identidade angolano, o NIF (depois da palavra
NIF), os IBAN (mod-97), os cartões de pagamento (Luhn), o e-mail, os números de telefone e as
credenciais; os teus próprios identificadores entram com um `PatternDetector`. O
mascaramento assenta em padrões: reduz o que um modelo vê, não torna um pedido anónimo. Numa
rota `abroad` corre sempre.

O `stream(..)` retém o texto até 256 caracteres para apanhar uma credencial antes de ela
chegar ao chamador, e nunca liberta meio marcador. Os teus guardrails de saída também
protegem o stream:

- Por omissão um guardrail é `StreamCheck::WholeAnswer`: enquanto houver um instalado,
  nada sai até a resposta inteira passar todas as etapas de saída, tal como o
  `complete(..)` a julga; depois sai de uma vez. Um guardrail escrito para respostas
  inteiras (um tamanho mínimo, uma citação no fim, um esquema, um classificador remoto)
  mantém o seu significado e o seu custo; o stream apenas deixa de fluir.
- Um guardrail que sabe julgar parte de uma resposta opta por `StreamCheck::Prefix` em
  `stream_check()`: antes de libertar texto novo (no máximo uma vez por cada 256
  caracteres) julga o texto mascarado recebido até ali, e a resposta inteira no fim. O que
  julga vai 256 caracteres à frente do que o chamador já tem, por isso uma resposta
  recusada acaba o stream antes de o texto recusado sair. Um guardrail que só verifica a
  entrada também deve optar por ele (o `SizeLimit` fá-lo), senão retém todos os streams
  sem motivo.
- No modo `Prefix` as chamadas a ferramentas **não** são julgadas enquanto passam: o início
  e os fragmentos de argumentos saem (mascarados) à medida que chegam, e só a resposta
  inteira é julgada no fim. Só o `WholeAnswer` impede que os argumentos de uma chamada
  recusada cheguem ao chamador.
- Um stream recusado acaba com o erro que o `complete(..)` devolve para a mesma resposta,
  tal como o `GatewayError::into_llm_error()` o dá (um bloqueio é `LlmError::Status` 400).

O orçamento nunca fica por acertar. Uma chamada que falha depois de sair (um timeout, um erro
do upstream) conta a sua reserva, e o mesmo vale para a parte do uso que o fornecedor não
declara; provocar falhas não é maneira de contornar um orçamento. Um stream que o cliente
larga, ou uma chamada ou embedding cujo chamador desaparece a meio (mesmo enquanto um
guardrail de entrada ainda corre), é acertado na mesma — nada se ainda não tinha saído, a
reserva se já tinha — e auditado com o resultado `cancelled`, uma única vez; o acerto corre como tarefa tokio própria, para que o
chamador que desapareceu não o possa interromper.

### Embeddings pelo gateway

```rust
let gated = gateway.embed(&caller, "docs-embed", texts).await?;
let embedder = gateway.embedder(caller);   // um `Embedder` para o seiva::rag, in-process
```

Uma chamada de embeddings passa pelas mesmas etapas, menos as duas que não têm sobre que
trabalhar: Identify → Authorize (a permissão da rota, o seu **tipo**, a residência de quem
chama) → Budget → Mask → Guard (entrada) → modelo → Settle → Audit. Um vector não leva
texto, por isso não há guarda de saída nem nada a desmascarar; em vez disso verifica-se a
resposta (um vector por texto, uma só dimensão, números finitos).

- **O mascaramento muda o vector.** Corre com a regra do chat — sempre numa rota
  `abroad`, numa rota `in_country` salvo `mask_in_country(false)` —, por isso o modelo faz o
  embedding de `O NIF ‹TAX_ID_1›`, não do número, e uma pesquisa pelo valor exacto de um
  identificador mascarado não o encontra. É o preço de não enviar o valor para fora. Onde
  os identificadores exactos tenham de ser pesquisáveis, faz os embeddings numa rota
  `in_country` com o mascaramento no país desligado. Uma credencial é recusada em qualquer
  caso.
- **Os guardrails** recebem `check_embedding_input(texts)`; por omissão passa os textos ao
  `check_input` como mensagens do utilizador, por isso um guardrail de chat (um `SizeLimit`)
  cobre os embeddings sem mudar.
- **Orçamento**: reserva-se o tamanho dos textos (caracteres ÷ 4) e liquidam-se os tokens
  de entrada do fornecedor — a estimativa quando ele não os indica.
- **Auditoria**: um registo `llm.embed` — número de textos, upstream, dimensão, contagens
  mascaradas; nunca um texto nem um vector.

## O gateway como servidor

O mesmo gateway serve endpoints compatíveis com OpenAI e Anthropic (feature
`ai-gateway-server`): um chat corporativo, uma interface de RAG ou um agente de programação
apontam o seu URL base para ele e herdam todas as etapas. O binário é a app
`apps/ai-gateway`: um ficheiro TOML declara os fornecedores, as rotas, as chaves do gateway
(só o seu SHA-256) e o orçamento.

| Endpoint | Para |
|---|---|
| `POST /v1/chat/completions` | clientes OpenAI, resposta inteira ou em stream |
| `POST /v1/messages`, `/v1/messages/count_tokens` | clientes Anthropic, inteira ou em stream |
| `POST /v1/embeddings` | clientes de embeddings OpenAI (`input` um texto ou vários; vectores em números, ou em base64 quando pedido) |
| `GET /v1/models` | as rotas que este chamador pode usar, cada uma com as suas `capabilities`: `chat`, `embeddings` |

O cliente envia uma **rota** como `model` e uma **chave do gateway** — nunca a de um
fornecedor — como `Authorization: Bearer` ou `x-api-key`; a chave diz quem é o chamador e
de que área. As chaves dos fornecedores ficam no ambiente do gateway. Um agente de
programação (Claude Code, um IDE) oferece as ferramentas que ele próprio corre: dá à sua
chave a permissão `any_tool` do gateway.

Um endereço que apresente 300 chaves erradas num minuto recebe um `429` até o minuto acabar.
Atrás de um proxy, define `trust_forwarded_for = true` em `[limits]`, ou todos os clientes
partilham a contagem do proxy.

No ficheiro TOML, uma rota diz `kind = "embedding"` (ou `"chat+embedding"`); os
fornecedores OpenAI, Gemini e compatíveis com OpenAI servem os dois tipos, o Anthropic só
chat. Qualquer cliente de embeddings OpenAI funciona contra `/v1/embeddings` — incluindo o
embedder `OpenAiCompatible` do próprio `seiva::llm`: URL base o gateway, credencial uma chave
do gateway, modelo uma rota. Um `input` em arrays de tokens é recusado (o gateway mascara
texto), tal como o `dimensions` (a rota decide o modelo).

## Testes

```rust
use seiva::llm::testing::ScriptedModel;   // feature "testing"

let model = Arc::new(ScriptedModel::new("fake").reply_text("Olá!"));
// … build the router over `model`, run the use case …
assert_eq!(model.calls()[0].request.messages.len(), 1);
```

O `ScriptedModel` toca um guião (respostas, chamadas a ferramentas, erros) e regista cada
pedido, para que um teste possa verificar o que o caso de uso enviou — e uma chamada a mais,
inesperada, falha.

## Relacionadas

- [ADR 0048 — gateway de IA e harness de LLM](../adr/0048-ai-gateway-and-llm-harness.md)
- [Configuration](configuration.md) · [Testing](testing.md) · [Security](security.md)

---

*Parte da [documentação do Seiva](../index.md).*
