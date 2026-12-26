# HTTP de saída e webhooks

Quando o teu serviço chama um URL que outra pessoa escolheu, essa pessoa pode apontá-lo à
tua própria rede. O alvo habitual é `http://169.254.169.254/`, onde uma máquina na cloud
guarda as suas credenciais. Este ataque chama-se SSRF.

## Chamar através da guarda

O `seiva::egress` (feature `egress-client`) é um cliente HTTP que recusa esses endereços:

```rust
let client = GuardedClient::builder(EgressPolicy::https_only(), Arc::new(SystemResolver)).build()?;
let response = client.get("https://partner.example/orders")?.send().await?;
```

- **Só `https`**, e nunca um endereço privado, de loopback, link-local, multicast ou
  reservado, nem um endereço IPv6 que leve um desses dentro (NAT64, 6to4).
- **Verifica o endereço, não só o nome**, e liga-se ao que verificou, por isso um nome que
  mude entre as duas coisas não ganha nada.
- **Cada redireccionamento é verificado de novo**, como se fosse um URL novo.

Nomeia os hosts quando os conheces: `.allow_host("api.partner.example")`, ou
`.allow_host(".partner.example")` para os seus subdomínios. O `permit_blocked_cidr` é a única
forma de chegar a uma gama interna; usa-o em testes, ou para um endereço que controlas.

O `with_breaker` deixa de chamar um host que falha repetidamente.

## Receber um webhook

Verifica a assinatura sobre os bytes crus, antes de interpretar o JSON:

```rust
fn verify(secret: &str, headers: &HeaderMap, body: &[u8]) -> Result<(), WebhookError> {
    let header = |name| headers.get(name).and_then(|value| value.to_str().ok()).unwrap_or("");
    let signed = SignedHeaders {
        id: header("webhook-id"),
        timestamp: header("webhook-timestamp"),
        signature: header("webhook-signature"),
    };
    Webhook::new(secret)?.verify(&signed, body, SystemTime::now(), DEFAULT_TOLERANCE)
}
```

Também recusa um timestamp antigo, por isso um pedido capturado não pode ser enviado de novo
mais tarde. Dentro dessa janela pode: guarda cada `webhook-id`, e salta um que já trataste.

O formato é o [Standard Webhooks](https://www.standardwebhooks.com/), por isso bibliotecas
noutras linguagens conseguem lê-lo e escrevê-lo.

## Enviar webhooks

Assinar um é uma linha:

```rust
let signature = Webhook::new(secret)?.sign(event_id, unix_seconds, &payload);
```

Entregá-los é mais do que isso: novas tentativas, um registo por entrega, um segredo por
cliente. O `seiva::webhooks::delivery` (feature `webhook-delivery`) faz isso. Um evento torna-se uma entrega por cada
subscrição (`DeliverySubscriber`), e o `run_delivery_worker` envia o que está na hora.

Guarda o registo das entregas em PostgreSQL com o `SqlxDeliveryLedger`, do
`seiva::persistence::sqlx`: recebe o pool, e o `delivery_migrations()` tem a sua tabela. Várias
réplicas podem partilhá-lo, porque cada uma reserva linhas diferentes. Um serviço completo está em
[`apps/webhook-delivery-service`](https://github.com/ngolacloud/seiva/tree/main/apps/webhook-delivery-service).

## Relacionado

- [Segurança](security.md) · [Mensageria e eventos](messaging-and-events.md)
- [ADR 0045 — guarda de saída](../adr/0045-egress-ssrf-guard.md) · [ADR 0033 — entrega de webhooks](../adr/0033-webhook-delivery-engine.md)

---

*Parte da [documentação do Seiva](../index.md).*
