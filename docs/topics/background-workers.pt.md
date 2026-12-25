# Trabalho em segundo plano e o runtime de workers

Algum trabalho acontece fora de um pedido: entregar eventos, correr trabalhos, limpeza
periódica. O runtime de workers (`seiva::worker`) corre-o ao lado do servidor HTTP, ou
num processo próprio.

## Um worker é uma passagem, repetida

```rust
use seiva::worker::{run_worker, WorkerConfig};

let config = WorkerConfig::new("cleanup", Duration::from_secs(60)).drain_fast_at(1);
run_worker(config, shutdown_signal(), || async {
    let removed: u64 = remove_expired().await?;
    Ok(removed)
})
.await;
```

A closure faz uma passagem e devolve quantos itens tratou. O runtime repete-a no
intervalo, regista em log uma passagem que falhe e continua, e pára ao sinal de
encerramento. O `drain_fast_at(1)` começa logo a passagem seguinte enquanto houver
trabalho, por isso o intervalo é só a espera de uma fila vazia.

Um projecto gerado liga a feature na raiz de composição:

```toml
seiva = { version = "0.6", default-features = false, features = ["worker"] }
```

## Que ferramenta para que trabalho

| Precisas de | Usa |
|---|---|
| Reagir a algo que um módulo fez | Um subscritor, e [o relay da outbox](messaging-and-events.md) |
| Fazer mais tarde trabalho lento ou que falha, sem nunca o perder | [Um trabalho durável](durable-jobs.md) |
| Fazer algo a cada poucos minutos | Um worker com esse intervalo |

O relay e o executor de trabalhos são eles próprios workers: chamam `run_worker` com a
sua passagem.

Um worker simples não guarda nada entre passagens, e cada réplica corre o seu. Se só uma
deve agir, torna a passagem segura para correr duas vezes, ou tira o trabalho de uma
tabela com `FOR UPDATE SKIP LOCKED`.

## No servidor ou sozinho

Faz `tokio::spawn` do worker antes de servir e ele partilha o processo. Quando precisar
de escala ou recursos próprios, cria um projecto desse tipo:
`seiva new <name> --kind worker`.

## Encerramento gracioso

O `SIGTERM` pára os workers e o servidor HTTP da mesma forma: a passagem actual termina, e
nenhuma outra começa. Um worker lançado acaba com o processo, por isso, se uma passagem
puder durar mais do que o encerramento do servidor, espera pelo seu handle antes de sair
do `main`.

## Relacionado

- [Mensageria e eventos](messaging-and-events.md) · [Trabalhos duráveis](durable-jobs.md)
- [A aplicação e a raiz de composição](transport/application-and-composition.md)

---

*Parte da [documentação do Seiva](../index.md).*
