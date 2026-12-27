# Mensageria e eventos

Os módulos cooperam por eventos, não por chamadas. Um módulo publica o que aconteceu; a
raiz de composição decide quem reage. Nenhum dos módulos conhece o outro.

```
use case ──publish──▶ outbox (same transaction) ──relay──▶ subscribers ──▶ another module's use case
                                                                      └──▶ a broker
```

## Publicar

A aplicação publica um tópico e um payload, dentro da sua transacção:

```rust
events.publish("orders.placed.v1", &serde_json::to_vec(&data)?).await?;
```

O `EventPublisher` é uma porta, por isso um teste troca-o por um duplo. Em sqlx, o
`SqlxOutboxPublisher` escreve o evento na tabela `seiva_outbox` na mesma transacção da
alteração: ficam ambos guardados, ou nenhum. Fora de uma
[transacção](data-layer/transactions.md) devolve um erro.

Põe uma versão no tópico (`orders.placed.v1`), porque outros dependem da sua forma.

## Reagir

Um subscritor trata um tópico. Vive na raiz de composição, o único lugar que conhece os
dois módulos:

```rust
struct ReserveStock;

#[async_trait]
impl EventSubscriber for ReserveStock {
    fn subscriber_id(&self) -> &str {
        "inventory.reserve-stock"
    }

    async fn handle(&self, event: &CloudEvent) -> PortResult<()> {
        // call the use case of the module that reacts
        Ok(())
    }
}
```

## Entregar

O `SqlxOutboxRelay` lê a outbox e chama os subscritores. Regista-os e corre-o como um
[worker](background-workers.md):

```rust
let mut registry = SubscriberRegistry::new();
registry.register("orders.placed.v1", Arc::new(ReserveStock));

let relay = SqlxOutboxRelay::new(pool, "shop-api", registry, RelayPolicy::default());
let config = WorkerConfig::new("outbox", Duration::from_millis(500)).drain_fast_at(1);
tokio::spawn(run_worker(config, shutdown_signal(), move || {
    let relay = relay.clone();
    async move { relay.pass().await }
}));
```

Precisa de duas tabelas: `outbox_migrations()`, e `idempotency_migrations()` para o
registo de quem já tratou o quê (ver
[Migrações](data-layer/migrations.md#as-tabelas-do-proprio-framework)).

| O que esperar | |
|---|---|
| Uma escrita na mesma base de dados | Acontece exactamente uma vez: faz commit com a marca de entregue |
| Qualquer outro efeito (email, uma chamada HTTP, um broker) | Pelo menos uma vez: torna-o idempotente |
| Ordem | Não é garantida: um evento falhado espera enquanto os seguintes avançam |
| Várias réplicas | Seguro: cada evento é tomado por uma delas |
| Um subscritor que entra em pânico | Conta como falha, e o relay continua |
| Falha repetida | Posto de parte: lista com `dead(limit)`, repete com `replay_dead(id)` |

As linhas entregues ficam até chamares `purge_delivered(age)`.

!!! tip "Mantém os subscritores curtos"
    A transacção fica aberta enquanto um subscritor corre. Para trabalho lento,
    [põe um trabalho na fila](durable-jobs.md).

Em SeaORM, o `seiva_persistence::seaorm::outbox_relay` dá-te este mesmo relay. O DORM usa o
`SqlxOutboxRelay`: os seus eventos estão na mesma outbox.

## Atravessar para outro serviço

Quando o módulo que reage é outro serviço, um subscritor reencaminha o evento para um
broker, e o outro serviço consome-o lá:

```rust
struct ForwardToBroker {
    broker: NatsPublisher, // NatsPublisher::connect_jetstream("nats://127.0.0.1:4222").await?
    topic: &'static str,
}

#[async_trait]
impl EventSubscriber for ForwardToBroker {
    fn subscriber_id(&self) -> &str {
        "broker.forward"
    }

    async fn handle(&self, event: &CloudEvent) -> PortResult<()> {
        self.broker.publish(self.topic, event).await?;
        Ok(())
    }
}
```

O `seiva::messaging` tem um publicador para NATS, Kafka e AMQP, cada um atrás de uma
feature (`messaging-nats`, `messaging-kafka`, `messaging-amqp`). Com NATS, usa
`connect_jetstream`: o `connect` simples perde o evento quando ninguém está à escuta. O
consumidor vê alguns eventos duas vezes, por isso tem de saltar um id de evento que já
tratou.

## O envelope

Cada evento entregue é um **CloudEvent**: `id`, `source`, `type` (o tópico) e `data`. O
relay acrescenta o envelope; a aplicação nunca o vê.

## Relacionado

- [Transacções e a unidade de trabalho](data-layer/transactions.md) · [Workers em segundo plano](background-workers.md)
- [Trabalhos duráveis](durable-jobs.md) · [HTTP de saída e webhooks](outbound-http.md)

---

*Parte da [documentação do Seiva](../index.md).*
