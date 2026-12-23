# Desempenho e prontidão cloud-native

A vantagem estrutural do Seiva é que é **nativo e compilado**: sem interpretador, sem
GC, um único binário. Esta página é onde isso se materializa.

## Sem GC, sem runtime

Um serviço Seiva é um binário Rust sobre um runtime assíncrono (tokio). Não há um
colector de lixo a pausar sob carga nem sobrecarga de interpretador por pedido, pelo
que o débito é alto e — mais importante para uma plataforma crítica — a **latência de
cauda é previsível** (sem stop-the-world do GC no p99). Esta é a aposta "nativo, não
interpretado": o ganho não é apenas o débito médio, é a forma da distribuição de
latência.

## Um binário distroless, não-root

O `Delonixfile` gerado constrói uma imagem **distroless** de várias fases: apenas o
binário e as suas bibliotecas de runtime, sem shell, sem gestor de pacotes, a correr
como uid 65532. Implementar é "copiar um binário", não "entregar um runtime
Python/Node e a sua árvore de dependências". Imagem mais pequena, superfície de
ataque menor, arranque a frio mais rápido. Ver
[tutorial parte 9](../getting-started/shop/part-9-monolith-to-microservices.md).

## Prontidão e drenagem graciosa

`/health/ready` e `/health/live` expõem um ciclo de vida
`Starting → Ready → Draining`; o `SIGTERM` drena os pedidos em curso antes de sair.
Uma actualização contínua não larga um pedido nem serve um antes de o serviço estar
pronto.

## Eficiente por construção

- Os corpos são delimitados (1 MiB) e os pedidos têm limite de tempo (30 s) por omissão.
  Aperta mais uma rota cara com `with_route_controls` (ADR 0026).
- Com o sqlx escreves tu o SQL, por isso uma lista é uma consulta e não uma por linha;
  pagina-a por [keyset](pagination.md).
- O trabalho lento sai do pedido: entrega-o a um [job durável](durable-jobs.md).
- O middleware de cache de consultas do CQRS faz cache de leituras onde a invalidação
  é conhecida ([caching](caching.md)).

## Benchmarking

A forma honesta de sustentar a alegação de desempenho é um benchmark publicado e
reproduzível contra serviços equivalentes na mesma carga e hardware (débito e
p50/p95/p99). As razões arquitecturais acima são o *porquê* de os números deverem
favorecer o Seiva, mas os números em si devem ser medidos e publicados, não afirmados.

### Medido

Esse arnês vive em [`benchmarks/rust-frameworks/`](https://github.com/ngolacloud/seiva/tree/main/benchmarks/rust-frameworks)
(`./run.sh all`): um serviço Seiva gerado pelo scaffold contra axum puro, actix-web,
Poem, Rocket e Loco.rs num contrato trivial e **sem base de dados**, com CPUs
fixados, cinco rondas e mediana mais dispersão. Na máquina de referência (Intel Core
Ultra 9 185H, loopback, 4 worker threads em cada um) o Seiva serviu cerca de **60%
do débito do axum puro**, ao nível do Rocket e acima do Loco, com **p99 de cerca de
0,4 ms** à mesma carga oferecida; essa diferença é o custo das camadas sempre
ligadas, cerca de 13 µs de CPU por pedido. As tabelas completas, o custo de
compilação, as versões e as ressalvas estão em [Benchmarks](../benchmarks.md). Os
valores dependem do ambiente: volta a correr o arnês para medir o teu hardware.

## Relacionado

- [Configuração](configuration.md) · [Observabilidade](observability.md) · [Paisagem competitiva](../competitive-landscape.md)

---

*Parte da [documentação do Seiva](../index.md).*
