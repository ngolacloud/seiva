# Parte 9: Do monólito aos microserviços

A loja foi entregue como um binário. Agora duas preocupações precisam de sair por
conta própria: **payments** tem de correr num deployment isolado (os seus próprios
segredos, o seu próprio raio de impacto), e **notifications** faz trabalho lento e
em rajadas que deveria escalar independentemente. Na maioria das stacks isso é uma
reescrita. No Seiva é uma mudança de composição — o código do módulo não se move.

## Dar a um módulo o seu próprio serviço

```console
$ seiva service add payments
$ seiva service add notifications
$ seiva start --service payments      # only payments, on its own port
```

`seiva service add` dá a um módulo um serviço autónomo: ganha a sua própria raiz
de composição (`apps/payments-service`), a sua própria imagem, o seu próprio porto e a
sua própria base de dados (`PAYMENTS_DATABASE_URL`), enquanto os **exactamente mesmos**
crates `modules/payments/` compilam para dentro dele. O monólito não é tocado: continua
a servir também o `payments`, para mudares o tráfego quando estiveres pronto. O
`seiva service remove payments` desfaz tudo; se alteraste o serviço, faz primeiro o
commit, ou o comando recusa apagá-lo.

Nada dentro de `modules/payments/` mudou — nem a fachada, nem a regra de domínio,
nem o caso de uso. É esse todo o objectivo de programar a camada de aplicação
contra portas e manter os módulos independentes (Partes 2–3): *onde* um módulo
corre é uma decisão de deployment, tomada por último.

## Os eventos agora atravessam a rede

No monólito, um subscritor recebe o `orders.placed.v1` no mesmo processo. Quando o
`payments` corre noutro sítio, o *mesmo* evento tem de atravessar um **tópico de
broker**. A publicação já aconteceu dentro da transacção da encomenda e aterrou na
outbox (Parte 4), por isso nenhum evento se perde: um subscritor que encaminha para um
broker é mais um registo ([mensagens](../../topics/messaging-and-events.md)). A entrega é
**pelo-menos-uma-vez**, por isso o lado que recebe mantém uma inbox e descarta o que já
tratou. O código da reacção é idêntico; só mudou o transporte por baixo dele. O
`seiva service add` não escreve esta ligação por ti.

```text
monolith:      orders ──(outbox → in-process subscriber)──▶ payments.charge
microservices: orders ──(outbox → broker topic)──▶ payments service ──▶ payments.charge
```

A permissão `payments.charge` (Parte 5) guarda as rotas HTTP do novo serviço tal como
fazia no monólito, por isso uma separação não alarga a superfície de ataque.

## Quando separar — e quando não

Começa como um monólito. Um deploy, uma transacção, um lugar para olhar — até um
módulo ter uma *razão* para se mover: isolamento (payments), escalonamento
independente (notifications), uma equipa separada, um runtime diferente. O Seiva
deixa-te adiar essa decisão porque a fronteira é real desde o primeiro dia; separar
é barato precisamente porque não tiveste de o prever.

A loja agora corre como um monólito modular e, onde isso compensa, como uma frota
de serviços — o mesmo código, um botão de deployment. Restam duas partes: dar ao
back office uma UI sem código de frontend, e uma SPA virada ao cliente na sua
própria origem.

## Seguinte

[Parte 10: Uma consola admin, sem frontend escrito](part-10-admin-console.md).

---

*Parte da [documentação do Seiva](../../index.md).*
