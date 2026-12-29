# Trabalhos duráveis

Um trabalho (job) é algo que não queres dentro de um pedido: uma transcodificação, um
relatório, um email. A fila é uma tabela PostgreSQL, por isso um trabalho sobrevive a um
reinício e não precisa de outro servidor.

O `seiva::jobs` (feature `jobs`) tem os tipos e o ciclo; o `seiva::persistence::sqlx::jobs`
(também com a feature `sqlx`) tem a fila PostgreSQL.

## Pôr na fila

```rust
let scope = Scope::tenant("acme").ok_or("no tenant")?;
queue
    .enqueue(
        NewJob::new("video.transcode", "videos/42.mp4", scope)
            .idempotency_key("transcode:42")
            .max_attempts(5),
    )
    .await?;
```

| Opção | O que faz |
|---|---|
| `idempotency_key` | Um segundo pedido com a mesma chave não acrescenta nada |
| `run_at` | Não o corras antes deste momento |
| `max_attempts` | Quantas vezes tentar antes de desistir |

Cada trabalho tem um [âmbito](data-layer/transactions.md#o-ambito), por isso os trabalhos
de um inquilino nunca são listados nem repetidos por outro.

!!! note "Pôr na fila faz parte da tua transacção"
    Dentro de uma [unidade de trabalho](data-layer/transactions.md), o trabalho só fica se a
    alteração fizer commit, e nenhum worker o vê antes. A fila e a unidade de trabalho têm de
    partilhar o mesmo pool: com outro, o trabalho fica logo gravado. Fora de uma também.

Põe na fila no fim da unidade de trabalho, e vários trabalhos com chave sempre pela mesma ordem: até ela acabar,
outro pedido com a mesma chave fica à espera. Fá-lo depois de um bloco `with_current_tx` e não dentro dele, onde é um
erro porque o bloco tem a transacção.

### Com segurança ao nível da linha

Uma unidade de trabalho com um [papel confinado](data-layer/transactions.md) precisa de uma permissão na tabela e de
uma política. Não dês `SELECT` na tabela inteira: ela tem o conteúdo dos trabalhos de todos os inquilinos. Com
`app_role` como papel:

```sql
GRANT INSERT, SELECT (id, scope, idempotency_key) ON seiva_jobs TO app_role;
ALTER TABLE seiva_jobs ENABLE ROW LEVEL SECURITY;
CREATE POLICY seiva_jobs_tenant ON seiva_jobs TO app_role
    USING (scope = 'tenant:' || current_setting('app.tenant_id', true))
    WITH CHECK (scope = 'tenant:' || current_setting('app.tenant_id', true));
```

Os workers têm de se ligar como dono da tabela, que a política não confina. Por isso não uses aqui o `FORCE ROW LEVEL
SECURITY`. Uma unidade de trabalho `Scope::Global` com este papel não pode pôr na fila: a política recusa-a.

## Tratar

```rust
struct Transcode;

#[async_trait]
impl JobHandler for Transcode {
    async fn handle(&self, job: &LeasedJob) -> Result<(), HandlerError> {
        let key = std::str::from_utf8(job.payload()).map_err(HandlerError::permanent)?;
        transcode(key).await.map_err(HandlerError::retryable)
    }
}
```

O `retryable` tenta de novo mais tarde, esperando cada vez mais, de 10 segundos a 5
minutos. O `permanent` desiste logo: usa-o para dados que nunca serão válidos.

**Um trabalho pode correr duas vezes**, quando um processo morre depois do trabalho e
antes da confirmação. Escreve handlers que possam repetir-se sem dano.

## Correr

```rust
let queue = Arc::new(PgJobQueue::new(pool, PgJobsConfig::new()));
queue.migrate().await?; // creates its table

let handlers = Arc::new(JobHandlers::new().with("video.transcode", Arc::new(Transcode)));
let config = WorkerConfig::new("jobs", Duration::from_secs(1)).drain_fast_at(1);
run_worker(config, shutdown_signal(), move || {
    let (queue, handlers) = (queue.clone(), handlers.clone());
    async move {
        let report = job_pass(&*queue, &handlers, &JobPolicy::default()).await?;
        Ok(report.processed())
    }
})
.await;
```

Um worker segura um trabalho com uma lease, de 5 minutos por omissão, renovada enquanto o
handler corre. Um trabalho longo mantém-na, e o trabalho de um processo que morreu volta à
fila quando a lease acaba. Várias réplicas partilham uma fila com segurança.

### Repartir a fila entre inquilinos

Por omissão o trabalho mais antigo vai primeiro, por isso um inquilino com mil trabalhos à espera
faz os outros esperar por todos. O `fair_by_scope` dá a cada âmbito um lugar no lote, depois um segundo:

```rust
let config = PgJobsConfig::new().fair_by_scope();
let queue = Arc::new(PgJobQueue::new(pool, config));
queue.migrate().await?; // adds one index
```

Cada pedido de trabalhos lê todos os âmbitos que têm trabalho. Com milhares à espera ao mesmo tempo
demora mais do que por omissão: medido numa máquina, 0,14 s com 5000. Reparte os pedidos e não os
workers: trabalhos longos de um inquilino ainda os podem ocupar a todos.

## Trabalhos que falharam de vez

Depois da última tentativa um trabalho é guardado, não apagado. O `DeadLetterQueue` trabalha
sobre eles, um âmbito de cada vez:

| Método | O que faz |
|---|---|
| `list_dead` | Lista-os, sem o payload |
| `dead_payload` | Lê um payload |
| `replay` | Repõe um na fila, com as tentativas a zero |
| `purge` | Apaga um de vez |

O `PgJobQueue::counts` diz-te quantos estão à espera e quantos morreram; põe um alerta nos
segundos.

## O que não faz

- **Trabalhos recorrentes.** Usa um [worker](background-workers.md) que ponha na fila no
  seu intervalo, com uma chave por período.
- **Início imediato.** A fila é consultada por polling, por isso um trabalho espera até ao
  intervalo do worker.

## Relacionado

- [Workers em segundo plano](background-workers.md) · [Envio de email](sending-email.md)
- [ADR 0034 — fila de trabalhos durável](../adr/0034-durable-job-queue.md)

---

*Parte da [documentação do Seiva](../index.md).*
