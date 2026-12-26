# Como mudar um módulo para DORM

O [DORM](../dorm/index.md) é uma camada de dados experimental. A camada por omissão é o
sqlx, e para um serviço que vai para produção começa por
[como persistir um módulo](persist-a-module.md). Escolhe o DORM quando quiseres consultas
tipadas e migrações geradas a partir do esquema, e aceitares que ainda está a mudar.

1. **Escolhe a camada.** Para um projecto novo:

   ```console
   $ seiva new shop --data dorm
   ```

   Num projecto existente, muda o `seiva.toml`:

   ```toml
   [data]
   layer = "dorm"
   ```

2. **Configura a camada de dados e cria as tabelas.** Estes comandos precisam do comando
   `dorm` (`cargo install dorm-cli`):

   ```console
   $ seiva db init                 # PostgreSQL; or --backend mysql | sqlite
   $ export DATABASE_URL=postgres://seiva:seiva@127.0.0.1:5432/shop
   $ seiva db dev initial
   ```

   O `db dev` escreve a migração a partir do `namespace` do módulo em
   `schema/<project>.schema`, e aplica-a. Com `--backend mysql` ou `sqlite`, usa a string
   de ligação desse motor.

3. **Escreve o repositório e liga-o.** O scaffold continua a gerar o que está em memória:
   implementa o `RecordRepository` sobre os modelos gerados, em `infrastructure`. Na raiz
   de composição, põe-no no lugar do `InMemoryRecordRepository`, e tira do
   `seiva-persistence` a unidade de trabalho, os ids e o publicador de eventos
   (`DormUnitOfWork`, `UuidIdGenerator`, `DormOutboxPublisher`).

4. **Corre o relay do DORM**, o `seiva_persistence::dorm::relay`, para entregar os eventos. O
   `SqlxOutboxRelay` não lê a outbox do DORM.

A fachada, o domínio e o caso de uso não mudam: programam contra as portas.

## Relacionado

- [Usar o DORM a partir do Seiva](../dorm/using-from-seiva.md) · [As migrações do DORM](../dorm/migrations.md)
- [A camada de dados](../topics/data-layer/index.md) · [Múltiplas bases de dados](../topics/data-layer/multiple-databases.md)

---

*Parte da [documentação do Seiva](../index.md).*
