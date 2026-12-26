# A camada de dados

> Esta é a **camada de dados** do Seiva — onde vivem os modelos, as consultas e a persistência.

Um caso de uso nunca nomeia uma base de dados. Programa contra **portas só-trait**
(`seiva-core`: `UnitOfWork`, `EventPublisher`, `Clock`, `IdGenerator`, e o trait de
repositório que o seu próprio domínio define), e um adaptador em `infrastructure`
implementa-as. É isso que mantém um caso de uso testável sem base de dados (ver
[Testes](../testing.md)).

```
application ──(RecordRepository port)──▶ infrastructure
                                            ├─ InMemoryRecordRepository   (what the scaffold writes)
                                            ├─ SqlxRecordRepository       (sqlx: you write the SQL)
                                            └─ OrmRecordRepository        (DORM, o ORM nativo; experimental)
```

Um módulo novo começa em memória, por isso o projecto corre antes de haver uma base
de dados. [Como persistir um módulo](../../howto/persist-a-module.md) leva-o para o
PostgreSQL.

## Escolher a camada

`seiva new <name> --data <layer>` regista a escolha no `seiva.toml` (`[data] layer`),
e os comandos `seiva db` conduzem a ferramenta própria dessa camada.

| Camada | O que é | Adaptador | `seiva db` conduz |
|---|---|---|---|
| `sqlx` (por omissão) | SQL escrito por ti, em PostgreSQL | `seiva::persistence::sqlx` | `sqlx` |
| `seaorm` | Um ORM; adaptador de referência, não publicado | `seiva_persistence::seaorm` | `sea-orm-cli` |
| `dorm` | O ORM do próprio Seiva, sobre sqlx; experimental | `seiva::orm`, com `seiva::persistence::sqlx` | `sqlx`, a partir do esquema |
| `external` | A persistência é contigo | o teu | nada |

Todas implementam as mesmas portas e passam a mesma suite de testes
([ADR 0062](../../adr/0062-one-persistence-contract.md)). Dois serviços do mesmo sistema
podem usar camadas diferentes: vê [várias bases de dados](multiple-databases.md#uma-camada-de-dados-por-servico).

## O que o `seiva::persistence::sqlx` te dá

| Peça | O que faz |
|---|---|
| `SqlxUnitOfWork` | Uma transacção de base de dados por caso de uso |
| `with_current_tx` | Corre uma consulta dentro dessa transacção, a partir do repositório |
| `SqlxOutboxPublisher` | Escreve o evento na mesma transacção |
| `SqlxOutboxRelay` | Entrega os eventos depois, com novas tentativas |
| `SqlxIdempotencyStore` | Guarda a `Idempotency-Key` de um pedido |
| `SqlxAuditSink` | Escreve o registo de auditoria |
| `SqlxRefreshTokenStore` | Guarda as sessões de login |
| `rls` | Segurança ao nível da linha, como segunda barreira entre inquilinos |

Liga-se com a feature `sqlx` do `seiva`. Destina-se ao PostgreSQL e precisa do Rust 1.94
ou posterior. Na 0.6 o caminho é `seiva::sqlx`; o `seiva upgrade` reescreve-o.

!!! warning "O filtro por inquilino é contigo"
    O adaptador não acrescenta uma condição de inquilino às tuas consultas. Filtra por
    inquilino em cada uma, e liga a
    [segurança ao nível da linha](transactions.md#seguranca-ao-nivel-da-linha) como
    salvaguarda.

## Nesta secção

- [Modelos e esquema](models.md) — o esquema do projecto, e de onde vêm as tabelas
- [Fazer consultas](queries.md) — a porta de repositório, leituras, escritas, paginação
- [Migrações](migrations.md) — redigir, aplicar, desfazer
- [Transacções e a unidade de trabalho](transactions.md) — escritas atómicas, a outbox
- [Múltiplas bases de dados](multiple-databases.md) — uma base de dados por serviço
- [SQL cru](raw-sql.md) — parâmetros, sempre

## DORM

O [DORM](../../dorm/index.md) é o ORM nativo do Seiva, `seiva::orm`. Corre no pool e na transacção
do sqlx, por isso tudo o que está na tabela acima funciona com ele, e um repositório pode usar os
dois. Começa com `seiva module new <name> --data dorm`, ou vê
[como mudar um módulo para DORM](../../howto/switch-to-dorm.md).

---

*Parte da [documentação do Seiva](../../index.md).*
