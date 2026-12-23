# Parte 3: Eventos entre módulos

Os módulos da loja nunca se chamam uns aos outros. Cooperam através de **eventos de
domínio**: um módulo publica um facto sobre os seus próprios dados, e outros
módulos reagem. É isto que os mantém independentes — e o que torna possível a
separação em microserviços da Parte 9.

## Um caso de uso, uma transacção, um evento

Cada caso de uso de escrita corre dentro de uma única `UnitOfWork::transaction`, e
publica o seu evento **dentro dessa transacção**. Com uma base de dados
(Parte 4) o evento aterra numa **outbox** transaccional na *mesma* transacção que a
mudança de negócio, por isso as duas confirmam juntas ou não confirmam de todo.
Aqui está `orders.place`, de `shop-orders-application`, condensado:

```rust
self.uow.transaction(scope, || async {
    self.repository.save_order(&order).await?;
    self.events.publish(OrderPlaced::TOPIC, &payload).await   // same transaction
}).await?;
```

O `scope` é o inquilino para o qual a transacção corre, lido do `Ctx` de quem chama:
toda a transacção tem de nomear um. O tópico, `orders.placed.v1`, vem do contrato
tipado do evento, na fachada, e não de uma string escrita aqui.

A camada de aplicação depende apenas da **porta** `EventPublisher` — não sabe se o
evento vai para um gravador em memória (testes), um log, ou um broker. Essa decisão
pertence à raiz de composição.

## O fluxo da encomenda

No `apps/shop-api` há uma reacção viva: colocar uma encomenda reserva o seu stock, sem
chamada directa entre os dois módulos.

```text
orders.place ──▶ orders.placed.v1 ──▶ outbox ──▶ InventorySubscriber ──▶ inventory.reserve
```

- `orders` publica **`orders.placed.v1`** com as linhas da encomenda.
- O `InventorySubscriber` reserva stock para cada linha através do verdadeiro caso de
  uso do `inventory`. A entrega é pelo-menos-uma-vez, por isso uma inbox descarta um
  evento já tratado: a mesma encomenda nunca reserva duas vezes.

Os outros módulos também publicam — `inventory.reserved`, `payments.captured` ou
`payments.declined`, `notifications.sent` — mas ainda ninguém subscreve esses. Cobrar
quando há reserva e confirmar quando há pagamento seriam, cada um, mais um subscritor
na raiz de composição.

Cada módulo só alguma vez toca nos seus próprios dados. O fluxo é uma sequência de
*factos*, não uma pilha de chamadas.

## Quem liga as reacções?

A **raiz de composição** (`apps/shop-api`) possui a ligação: o `InventorySubscriber`
vive lá, e é registado para o tópico que trata.

```rust
let mut registry = SubscriberRegistry::new();
registry.register(OrderPlaced::TOPIC, Arc::new(inventory_subscriber));
```

Os módulos ficam alheios; troca a ligação e os mesmos módulos comportam-se de forma
diferente. Falta quem drene a outbox. O exemplo fá-lo no seu teste ponta-a-ponta
(`apps/shop-api/tests/choreography_e2e.rs`) com o `drain_in_process`; o binário só
serve HTTP. Um serviço com base de dados corre o `SqlxOutboxRelay` num worker (Parte 4).

Esta é também a costura para a Parte 9: quando um módulo ganha o seu próprio serviço,
nada no módulo muda — apenas *onde* a sua reacção corre e *como* o evento lhe chega (um
barramento em processo torna-se um tópico de broker).

Ver [Mensagens e eventos](../../topics/messaging-and-events.md) para as opções de
broker e o envelope CloudEvents, e
[Trabalhadores em segundo plano](../../topics/background-workers.md) para o relay
da outbox que encaminha os eventos confirmados.

## Seguinte

[Parte 4: A camada de dados](part-4-the-data-layer.md).

---

*Parte da [documentação do Seiva](../../index.md).*
