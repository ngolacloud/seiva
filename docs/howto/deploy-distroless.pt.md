# Como fazer deploy de uma imagem distroless

Um projecto gerado é cloud-native de origem — a receita é sobretudo "construir a
imagem que ele já tem".

1. **Constrói a imagem.** O `Delonixfile` gerado é um build multi-estágio,
   distroless e non-root:

   ```console
   $ delonix stack up        # or `docker compose up` — builds the Delonixfile
   ```

   A imagem final leva apenas o binário e as suas bibliotecas de runtime (sem
   shell, sem gestor de pacotes) e corre como uid 65532.

   Um projecto criado com a 0.4.0 ou anterior tem de mudar à mão uma linha do seu
   `Delonixfile`, senão a imagem não arranca: `FROM rust:1-slim AS builder` passa a
   `FROM rust:1-slim-bookworm AS builder`.

2. **Configura via ambiente.** Nada fica embebido: define `SEIVA_HTTP_ADDR`
   (a imagem usa por omissão `0.0.0.0:8080`), `APP_ENV=production`, as variáveis
   OIDC e a `DATABASE_URL` quando um módulo usar base de dados; a plataforma injecta os segredos. Ver
   [Definições](../reference/settings.md).

3. **Sonda a prontidão com httpGet.** O distroless não tem shell para um
   healthcheck por CMD, por isso usa uma sonda de prontidão httpGet do Kubernetes
   em `/health/ready` (e uma sonda de vivacidade em `/health/live`). Em `SIGTERM`
   o serviço põe a prontidão a `503`, continua a servir durante
   `SEIVA_SHUTDOWN_DRAIN_SECS` (por omissão `5`) enquanto o Kubernetes o retira
   dos endpoints, e depois escoa os pedidos em curso, por isso uma actualização
   rolante é graciosa. Mantém `terminationGracePeriodSeconds` acima do atraso de
   drenagem mais o teu pedido mais lento.

4. **Define os limites de tempo.** O `SEIVA_REQUEST_TIMEOUT_SECS` limita quanto tempo
   um pedido pode demorar a começar a ser respondido; aumenta-o para envios por
   ligações lentas. Se um proxy termina o TLS, deixa as `SEIVA_TLS_*` por definir: um
   serviço que as tem e não as consegue usar recusa arrancar.

5. **Migra antes do rollout.** Corre o `seiva db migrate` como um passo próprio, com a
   mesma `DATABASE_URL`; o serviço não migra no arranque.

## Serviços de apoio por adesão

O `compose.yaml` gerado corre só a aplicação. Põe uma base de dados ou um broker num
ficheiro teu, como `compose/postgres.yaml`, e inclui-o explicitamente:

```console
$ delonix stack up -f compose.yaml -f compose/postgres.yaml
```

## Relacionado

- [Tutorial parte 9](../getting-started/shop/part-9-monolith-to-microservices.md) · [Desempenho e cloud-native](../topics/performance.md)

---

*Parte da [documentação do Seiva](../index.md).*
