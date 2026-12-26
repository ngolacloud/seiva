# Múltiplas bases de dados

Com que base de dados um serviço fala é uma escolha de deployment, a string de ligação.
Com quantas fala segue os módulos: o monólito tem uma, e cada serviço separado tem a
sua.

## Uma base de dados por serviço

O esquema do projecto lista todas as bases de dados que o projecto lê, em qualquer
camada de dados (ADR 0055). O `seiva service add orders` acrescenta:

```
datasource orders {
  provider = "postgresql"
  url      = env("ORDERS_DATABASE_URL")
}
```

Escreve também um `compose.yaml` que arranca um `orders-db` e define
`ORDERS_DATABASE_URL`. Nenhum outro serviço se liga a ela. O `seiva service remove
orders` retira o bloco.

O serviço de um módulo criado com `--persist` já usa `ORDERS_DATABASE_URL`. Qualquer outro
continua a arrancar em memória. Para o persistir, abre uma pool em
`ORDERS_DATABASE_URL` na raiz de composição do serviço e troca o adaptador, como em
[como persistir um módulo](../../howto/persist-a-module.md).

!!! warning "Os dados não se mudam sozinhos"
    O `seiva service add` não copia linhas. Se o módulo já tem dados na base de dados do
    monólito, mudá-los é um passo que tens de planear.

## Uma camada de dados por serviço

As encomendas podem correr em SeaORM enquanto o inventário corre em sqlx. Os casos de uso de
ambos são escritos contra as portas, por isso só a `infrastructure` e a raiz de composição de
cada serviço dizem o nome da sua camada. O que os dois partilham são
[eventos](../messaging-and-events.md), nunca uma tabela.

```console
$ seiva service add orders --data seaorm
```

O monólito fica com a camada do projecto. O que o serviço recebe depende do módulo:

| Módulo | `--data sqlx` | `--data seaorm` | `--data dorm` | `--data external` |
|---|---|---|---|---|
| criado com `--persist` | o repositório do próprio módulo | um repositório SeaORM, no serviço | recusado por agora | em memória, para ligares o teu |
| qualquer outro | em memória | em memória | em memória | em memória |

O repositório SeaORM é o `apps/orders-service/src/repository.rs`. Usa as tabelas que as
migrações do módulo criam. O serviço leva essas migrações, e o `orders-service migrate`
aplica-as. O repositório é escrito a partir dos campos do `Record`: quando acrescentares um, muda
os dois repositórios. O `seiva schema sync` não escreve este, e avisa quando uma coluna muda.

O `seiva-persistence`, que tem a camada SeaORM, não está no crates.io. O projecto tem de tirar
o framework do git, o que acontece quando o `seiva` foi instalado com `cargo install --git`.
Caso contrário, o comando di-lo e não muda nada.

Em SeaORM, o `seiva_persistence::seaorm::outbox_relay` entrega o que o serviço publica. Um subscritor
que escreve pelo SeaORM pode correr duas vezes para um evento, por isso faz com que o efeito
se possa repetir sem dano.

Para verificar um adaptador teu, corre o `seiva_core::testing::persistence` contra ele: é a
suite que o sqlx, o SeaORM e o DORM passam.

## Duas bases de dados num processo

As portas não recebem base de dados, por isso uma raiz de composição pode abrir duas
pools e dar a cada módulo a sua. Uma transacção cobre uma só base de dados: deixa os
módulos cooperar por [eventos](../messaging-and-events.md), nunca por uma transacção
partilhada.

## Que motores

| Camada | Motores |
|---|---|
| sqlx (`seiva::persistence::sqlx`) | PostgreSQL |
| SeaORM (`seiva_persistence::seaorm`) | PostgreSQL |
| DORM | PostgreSQL, MySQL e SQLite (`seiva db init --backend …`) |
| `external` | O que o teu adaptador falar |

O backend PostgreSQL do DORM também foi provado contra o CockroachDB. O SQL Server, o
Oracle e o MongoDB não têm driver. Os pormenores estão na
[página de backends do DORM](../../dorm/backends.md).

## Relacionado

- [A camada de dados](index.md) · [Migrações](migrations.md)
- [Do monólito aos microserviços](../../getting-started/shop/part-9-monolith-to-microservices.md)

---

*Parte da [documentação do Seiva](../../index.md).*
