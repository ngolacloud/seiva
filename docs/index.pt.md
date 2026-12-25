# Documentação do Seiva

<div class="seiva-hero" markdown>
# Delonix Seiva
Uma framework de backend em Rust para sistemas robustos e de alta criticidade —
**tratamento ergonómico de pedidos** e **baterias incluídas**, entregue como um
único binário compilado, sem GC. Os teus handlers são simples `async fn`; um
módulo é dono dos seus dados e expõe **um contrato legível por máquina**, e a
partir dele o Seiva *deriva* as rotas HTTP, a documentação interactiva da API, as
verificações de permissões e o serviço gRPC — por isso escreves comportamento,
não boilerplate.
</div>

> **Novo por aqui?** Lê o [Seiva num relance](getting-started/seiva-at-a-glance.md),
> e depois o [Guia de instalação rápida](getting-started/quick-install.md). Vens
> de uma framework dinâmica? Começa pelo [teu primeiro dia](first-day.md). Queres
> construir algo ponta-a-ponta? O [tutorial](getting-started/shop/part-1-the-modular-monolith.md)
> constrói uma loja de cinco módulos como monólito e depois dá a um módulo o seu
> próprio microserviço.

!!! note "Este site acompanha o `main`"
    Parte do que descreve pode ser mais recente do que a versão no crates.io: está em
    **Unreleased**, no [CHANGELOG](https://github.com/ngolacloud/seiva/blob/main/CHANGELOG.md).
    Para usar isso hoje, instala a CLI a partir de um checkout
    ([instalação rápida](getting-started/quick-install.md)).

## Porquê o Seiva

<div class="grid cards" markdown>

-   :material-flash: **Assíncrono por omissão**

    Os handlers são `async fn` nativos sobre um runtime Tokio multi-thread — um
    modelo mental assíncrono familiar, sem GC e sem surpresas de event-loop.

-   :material-file-document-check: **Documentação que nunca escreves**

    Cada serviço serve `/openapi.json` e **Swagger UI** interactivo (`/docs`),
    **ReDoc** (`/redoc`) e **Scalar** (`/scalar`) prontos a usar, gerados a partir
    do contrato. Sem anotações, sem especificação para manter.

-   :material-shield-lock: **Seguro e tipado ponta-a-ponta**

    Permissões com negação por omissão por método, problemas RFC 9457, e DTOs
    cujos campos reais são publicados no OpenAPI — o compilador mantém o fio
    honesto.

-   :material-arrange-send-backward: **Monólito *ou* microserviços**

    Começa como um binário modular; promove qualquer módulo ao seu próprio serviço
    com `seiva service add` quando precisares — o mesmo código, um botão de
    implantação.

</div>

## Como a documentação está organizada

Esta documentação está organizada em quatro modos — o modelo
[Diátaxis](https://diataxis.fr) — porque mantém o *aprender* separado do
*consultar*. (Vê [o mapa da estrutura](STRUCTURE.md) para perceberes como as
secções se encaixam.)

<div class="grid cards" markdown>

-   :material-school: **[Tutoriais](getting-started/index.md)**

    ---

    Lições orientadas à aprendizagem, guiadas passo a passo, que te levam de um
    checkout vazio a um serviço a correr, autenticado e empacotado.

    [:octicons-arrow-right-24: Começar o tutorial](getting-started/shop/part-1-the-modular-monolith.md)

-   :material-book-open-variant: **[Guias temáticos](topics/index.md)**

    ---

    Discussões orientadas à compreensão de cada camada: a camada de dados, o
    transporte, a validação, a identidade, a segurança, a observabilidade, os
    eventos.

    [:octicons-arrow-right-24: Usar o Seiva](topics/index.md)

-   :material-file-document-multiple: **[Referência](reference/index.md)**

    ---

    Descrições orientadas à informação, exaustivas, da CLI, das definições, do
    descritor de contrato e dos crates.

    [:octicons-arrow-right-24: Consultar](reference/index.md)

-   :material-wrench: **[Guias práticos](howto/index.md)**

    ---

    Receitas orientadas a tarefas para problemas específicos: adicionar um módulo,
    guardar os seus dados em Postgres, implantar distroless.

    [:octicons-arrow-right-24: Receitas](howto/index.md)

</div>

### Destaques

<div class="grid cards" markdown>

-   :material-sitemap: **[Arquitectura](architecture.md)**

    ---

    As camadas, o contrato de fachada, e os transportes gerados a partir dele.

-   :material-speedometer: **[Benchmarks](benchmarks.md)**

    ---

    Débito e latência medidos no caminho de produção, contra stacks
    interpretados.

</div>

## Primeiros passos

- [Seiva num relance](getting-started/seiva-at-a-glance.md)
- [Guia de instalação rápida](getting-started/quick-install.md) · o
  [quickstart](quickstart.md) mais completo
- O tutorial: [1 · Um monólito modular](getting-started/shop/part-1-the-modular-monolith.md)
  → [2 · Contratos](getting-started/shop/part-2-modules-own-their-data.md)
  → [3 · Eventos](getting-started/shop/part-3-events-between-modules.md)
  → [4 · Camada de dados](getting-started/shop/part-4-the-data-layer.md)
  → [5 · Autorização](getting-started/shop/part-5-authorization.md)
  → [8 · Testes](getting-started/shop/part-8-testing.md)
  → [9 · Do monólito aos microserviços](getting-started/shop/part-9-monolith-to-microservices.md)
  ([as onze partes](getting-started/shop/index.md))
- [A vir de uma framework dinâmica](first-day.md)

## As camadas (guias temáticos)

Um guia por preocupação que um backend tem de resolver:

| O que precisas | Guia |
| --- | --- |
| Guardar e consultar dados | [A camada de dados](topics/data-layer/index.md) |
| Expor HTTP & gRPC | [A camada de transporte](topics/transport/index.md) |
| Validar dados de entrada | [Validação e DTOs](topics/validation.md) |
| Documentar a API | [Documentos da API (OpenAPI / UI de docs / proto)](topics/api-documents.md) |
| Autenticar & autorizar | [Autenticação](topics/authentication.md) · [Autorização](topics/authorization.md) |
| Endurecer por omissão | [Segurança](topics/security.md) |
| Ver o que se passa | [Observabilidade](topics/observability.md) |
| Reagir a eventos & correr trabalho | [Mensagens & eventos](topics/messaging-and-events.md) · [Workers em segundo plano](topics/background-workers.md) · [Jobs duráveis](topics/durable-jobs.md) |
| Guardar ficheiros | [Armazenamento de objectos](topics/object-storage.md) |
| Enviar para os browsers | [Tempo real](topics/real-time.md) |
| Avisar um utilizador | [Notificações](topics/notifications.md) · [Enviar email](topics/sending-email.md) |
| Chamar outros serviços em segurança | [HTTP de saída e webhooks](topics/outbound-http.md) |
| Usar modelos de linguagem | [Modelos de linguagem](topics/language-models.md) · [Agentes](topics/agents.md) · [Recuperação](topics/retrieval.md) |
| Separar leituras de escritas | [Despacho CQRS](topics/cqrs.md) |
| Testar sem servidor nem BD | [Testes](topics/testing.md) |
| Configurar para produção | [Configuração](topics/configuration.md) |
| Correr rápido & cloud-native | [Desempenho & cloud-native](topics/performance.md) |

## Referência

- [A CLI `seiva`](reference/cli.md) · [Cheatsheet do CLI](reference/cheatsheet.md)
- [Definições e ambiente](reference/settings.md)
- [O descritor de contrato](reference/contract-descriptor.md) ·
  [Esquema de fio](reference/wire-schema.md)
- [Os crates](reference/crates/index.md)

## O projecto Seiva

- [Arquitectura](architecture.md) e os [detalhes internos de desenho](internals/index.md)
- [Registos de Decisões de Arquitectura](internals/adrs.md) (o directório [`adr/`](adr/0001-seiva-foundations.md))
- [FAQ](faq/index.md) · [Glossário](glossary.md)
- [Panorama competitivo](competitive-landscape.md) e o [roadmap](roadmap.md)
- [Notas de lançamento](releases/index.md) e o [registo de engenharia](progress.md)
- [Estado da publicação](publishing.md) · [Contribuir](internals/contributing.md)

---

*Esta documentação segue o modelo [Diátaxis](https://diataxis.fr).
O que está construído e o que não está é seguido em [progress.md](progress.md) e nos ADRs.*
