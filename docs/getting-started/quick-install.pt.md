# Guia de instalação rápida

## Pré-requisitos

Uma toolchain estável e recente do Rust. Podes geri-la com `rustup` e o Cargo, ou
com [**`dx`**](https://ngolacloud.github.io/dx/) — o gestor de pacotes Rust da
Delonix ao estilo do UV, totalmente compatível com o Cargo (comanda o
`cargo`/`rustc` por baixo). Este guia mostra ambos; escolhe um. Uma base de dados é
opcional — um projecto gerado corre em memória até ligares uma.

## Instalar a CLI

A CLI `seiva` é uma ferramenta global, por isso instala-a com o Cargo — está
publicada no crates.io, e um checkout instala o mesmo binário:

```console
$ cargo install seiva-cli                     # a partir de um checkout: cargo install --path crates/seiva-cli
$ seiva --version
```

> **A usar o `dx`?** O `dx` é o gestor de pacotes do *projecto* (comanda o teu
> build e as dependências — ver abaixo). Para fixar o `seiva` como ferramenta
> local ao projecto e offline, em vez de uma instalação global, usa
> `dx tool install --path crates/seiva-cli` e corre-o com `dx tool run seiva …`.

!!! note "Este site acompanha o `main`"
    O crates.io tem a última versão. O que estas páginas descrevem e ela ainda não tem está em
    **Unreleased**, no [CHANGELOG](https://github.com/ngolacloud/seiva/blob/main/CHANGELOG.md);
    para o usares já, instala a CLI a partir de um checkout.

## Criar e correr um projecto

```console
$ seiva project new demo
$ cd demo
$ seiva module new notes       # a module, auto-wired into the composition root
$ seiva start                  # run it (hot-reloads when cargo-watch is installed)
```

O serviço serve `/health/live`, `/health/ready`, `/openapi.json`, a documentação interactiva
(`/docs` = Swagger UI, `/redoc` = ReDoc, `/scalar` = Scalar) e o `POST /v1/notes`
do módulo. (`/admin` é uma extensão opcional — ver
[Documentos de API](../topics/api-documents.md); a base devolve `404` para ele.)
O `seiva doctor` verifica a toolchain, a camada de dados do projecto e as ferramentas de que precisa.

## Verificar

```console
$ seiva openapi | grep '/v1/notes'      # the project's own contract
```

Depois abre <http://localhost:8080/docs> para a Swagger UI, onde podes experimentar
a chamada `POST /v1/notes` contra o serviço em execução.

## A seguir

Segue o [tutorial](shop/part-1-the-modular-monolith.md), ou, se chegas de uma
framework dinâmica, começa pelo [teu primeiro dia](../first-day.md). O percurso
mais completo é o [quickstart](../quickstart.md).

---

*Parte da [documentação do Seiva](../index.md).*
