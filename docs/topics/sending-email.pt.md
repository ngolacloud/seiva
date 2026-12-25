# Envio de email

Um email é posto na fila durante o pedido e enviado por um worker. O pedido continua
rápido, e um servidor de email em baixo atrasa a mensagem em vez de a perder.

| Módulo | Feature do `seiva` | O que faz |
|---|---|---|
| `seiva::mail` | `mail` | A mensagem, a fila e os limites de envio |
| `seiva::mail::smtp` | `mail-smtp` | Entrega por SMTP, sempre com TLS, e assinaturas DKIM |
| `seiva::mail::templates` | `mail-templates` | Assunto, texto e HTML a partir de modelos |
| `seiva::mail::dns` | `mail-dns` | Verifica se o domínio de um destinatário pode receber email |

## Pôr um email na fila

```rust
let mail = Mail::builder(
    Address::named("Shop", "no-reply@shop.example")?,
    Scope::tenant("acme").ok_or("no tenant")?,
    "Your order is confirmed",
)
.to(Address::new("ana@example.com")?)
.text("Thank you. Order 42 is on its way.")
.build()?;
enqueue_mail(queue, &mail, Some("order-42-confirmed")).await?;
```

`queue` é uma [fila de trabalhos](durable-jobs.md). O último argumento é a chave de
idempotência: pôr o mesmo email na fila outra vez não acrescenta nada.

## Enviá-lo

O worker que corre os teus trabalhos recebe um handler para o email:

```rust
let mailer = SmtpMailer::starttls("smtp.example.com")
    .credentials("apikey", password)
    .build()?;
let handlers = JobHandlers::new().with(MAIL_JOB_KIND, Arc::new(MailJobHandler::new(mailer)));
```

O `starttls` é para a porta 587 e o `implicit_tls` para a 465. Não há forma de enviar sem
TLS. A palavra-passe é [configuração](configuration.md): lê-a do ambiente.

## Modelos

```rust
let mut templates = MailTemplates::new();
templates.register(
    "order-confirmed",
    TemplateSet::new("Order {{ number }} confirmed", "Thank you, {{ name }}.")
        .with_html("<p>Thank you, {{ name }}.</p>"),
)?;
let rendered = templates.render(&scope, "order-confirmed", &json!({ "number": 42, "name": "Ana" }))?;
```

Os valores são escapados no HTML, e um valor em falta é um erro em vez de um espaço em
branco. O `register_for` dá a um inquilino a sua própria versão.

## Limita o que um inquilino pode enviar

O `Outbox::new(queue).with_cap(..)` põe um orçamento em cada inquilino, 600 emails por hora
por omissão. Sem ele, um só formulário abusado pode arruinar a reputação do teu domínio.

## O que saber em produção

- **Um email pode chegar duas vezes.** Se o worker morrer depois de o servidor aceitar a
  mensagem, ela é enviada de novo.
- **«Enviado» quer dizer que o servidor o aceitou.** Uma devolução posterior chega à caixa
  do remetente do envelope; nada aqui a lê.
- **Assina com DKIM** (`.dkim(..)`), e publica os registos SPF e DMARC, ou o email cai no
  spam.

Nos testes, a feature `testing` tem um mailer que só guarda o que lhe deram.

## Relacionado

- [Trabalhos duráveis](durable-jobs.md) · [Notificações](notifications.md)
- [ADR 0041 — email nativo](../adr/0041-native-mail.md)

---

*Parte da [documentação do Seiva](../index.md).*
