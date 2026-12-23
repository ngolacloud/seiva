# Como persistir um módulo em PostgreSQL

Um módulo novo guarda os seus dados em memória. Com o `--persist` guarda-os em PostgreSQL
desde o início: o `seiva` escreve as migrações, o repositório sqlx e a ligação, e o código é
teu para mudar (ADR 0060). Para um módulo que já tens, vê
[Um módulo que já existe](#um-modulo-que-ja-existe).

A fachada, o domínio e o caso de uso são iguais nos dois casos.

!!! note "Precisa da versão em `main`"
    O `--persist` não está na 0.4.0 publicada. Até à próxima versão, instala o CLI a partir
    de um checkout. Os projectos que ele cria usam então os crates desse checkout.

## 1. Cria o módulo

Num projecto `shop`:

```console
$ seiva module new tags --persist --field title:string --field color:string:optional
```

Sem `--field`, ficas com um campo de exemplo, `title`. Acrescenta `--shape lite` para um só
crate em vez de cinco. O comando escreve:

| Onde | O quê |
|---|---|
| `migrations/` | A tabela `tags_records` e, da primeira vez, as tabelas `seiva_outbox` e `seiva_idempotency` do framework |
| `modules/tags/infrastructure/src/lib.rs` | `SqlxRecordRepository` e `UuidGenerator` |
| `apps/shop-api/src/main.rs` | A pool de ligações, o seed, a unidade de trabalho e o relay que entrega os eventos |

## 2. Cria a base de dados e corre-o

```console
$ docker run --rm -d -p 5432:5432 -e POSTGRES_USER=seiva -e POSTGRES_PASSWORD=seiva -e POSTGRES_DB=shop postgres:17
$ export DATABASE_URL=postgres://seiva:seiva@127.0.0.1:5432/shop
$ seiva db migrate
$ seiva start
```

O `db migrate` usa o comando `sqlx`
(`cargo install sqlx-cli --no-default-features --features rustls,postgres`). Num servidor
onde a base de dados ainda não exista, corre primeiro `seiva db init`.

O serviço não arranca sem `DATABASE_URL` nem sem as suas tabelas, e o log diz o que falta.
Noutro terminal, com o mesmo `DATABASE_URL`, cria um registo e vê as tabelas:

```console
$ curl -X POST http://127.0.0.1:8080/v1/tags -H "Authorization: Bearer $(seiva token)" -H 'content-type: application/json' -d '{"title":"urgent"}'
$ psql "$DATABASE_URL" -c 'SELECT * FROM tags_records' -c 'SELECT topic, forwarded_at FROM seiva_outbox'
```

Vês o seed, em desenvolvimento os registos de demonstração, e o teu. Cada registo criado
pelo caso de uso tem um evento com a sua hora de entrega. Reinicia o serviço: os dados
continuam lá.

## 3. Reage a um evento

O caso de uso publica `tags.record.created` na transacção que guarda o registo, e o relay
entrega-o depois. Ainda ninguém está à escuta, por isso os eventos são apenas marcados como
entregues. Regista subscritores em `apps/shop-api/src/main.rs`, no `subscribers` que o
comando criou, como em [Mensageria e eventos](../topics/messaging-and-events.md).

## 4. Muda a tabela

Uma coluna nova é uma migração nova e uma edição do código:

```console
$ seiva db dev add_tags_note
```

Preenche os dois ficheiros e acrescenta o campo aos DTOs, ao `Record`, e ao `INSERT`, ao
`SELECT` e à função `record_from` do repositório. Aplica-a com `seiva db migrate`.

Mantém duas regras quando escreveres as tuas consultas. As escritas passam por
`seiva_data_sqlx::with_current_tx`, que entra na transacção do caso de uso e recusa correr
fora de uma. As leituras usam a pool.

## Um módulo que já existe

O `--persist` só cria módulos. Para persistir um que já tens, gera o seu gémeo num projecto
temporário com os mesmos nomes, e copia as partes que faltam:

```console
$ cd "$(mktemp -d)"
$ seiva project new shop
$ cd shop
$ seiva module new tags --persist --field title:string
```

Passa os campos que o teu registo tem agora, e `--shape lite` se o teu módulo for lite.
Depois traz para o teu projecto:

1. **As migrações,** todos os ficheiros de `migrations/`. Se o teu projecto já tiver um
   `seiva_outbox`, deixa de fora o par que o cria.
2. **As dependências:** as linhas de `seiva-data-sqlx`, `sqlx` e `uuid` no manifesto do
   módulo; em `apps/shop-api/Cargo.toml`, `seiva-data-sqlx`, `seiva-events`, `seiva-ports`
   e a feature `worker` do `seiva`. Se o `Cargo.toml` do teu workspace tiver uma tabela
   `[patch.crates-io]`, também a sua linha `seiva-data-sqlx`.
3. **O adaptador:** na camada de infra-estrutura, o `load_seed` e tudo desde
   `SqlxRecordRepository` até ao fim do ficheiro.
4. **A ligação:** em `apps/shop-api/src/main.rs`, as linhas desde a abertura da pool até ao
   fim do bloco `tags`, no lugar do teu bloco `tags`.

Se acrescentaste métodos ao `RecordRepository`, escreve também as suas consultas.

## Antes da produção

- Filtra por inquilino em cada consulta, e liga a
  [segurança ao nível da linha](../topics/data-layer/transactions.md#seguranca-ao-nivel-da-linha).
  As consultas geradas devolvem os registos de todos.
- Se a base de dados exigir TLS, acrescenta uma das features `tls-*` do sqlx ao manifesto do
  módulo.
- Corre `seiva db migrate` como um passo do deploy, antes de a nova versão arrancar.
- Apaga de vez em quando os eventos entregues, com `SqlxOutboxRelay::purge_delivered`.

## Relacionado

- [A camada de dados](../topics/data-layer/index.md) · [Migrações](../topics/data-layer/migrations.md)
- [Como fazer deploy de uma imagem distroless](deploy-distroless.md)

---

*Parte da [documentação do Seiva](../index.md).*
