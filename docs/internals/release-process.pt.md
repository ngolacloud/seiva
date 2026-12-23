# O processo de release

## Versionamento

Os crates versionam em conjunto numa só linha, a `0.4` por agora. O `seiva-ports` — a
fronteira só-de-traits contra a qual a camada de aplicação codifica — é mantido
estável em SemVer por política, para que a `application` de um módulo possa
depender dele sem churn; quebrar as portas é uma mudança maior deliberada e
documentada.

## Publicar os crates

Um projecto gerado depende do framework por versão (`seiva = "0.4"`, …) e
compila só a partir do crates.io. A excepção é uma CLI construída a partir de um
checkout: escreve um `[patch.crates-io]` que aponta para esse checkout, ou para a sua
revisão de git quando foi instalada com `cargo install --git`. Quem publica é o
dono, à mão, com `cargo publish` por ordem de dependência. A ordem, o que está no
registo e o que um bump de versão tem de tocar estão em
[publicação](../publishing.md).

## Notas de release

As mudanças são registadas à medida que aterram (o log de engenharia é
[progress.md](../progress.md)); o que cada release traz está no
[CHANGELOG](https://github.com/ngolacloud/seiva/blob/main/CHANGELOG.md) e em
[releases](../releases/index.md). O que ainda não saiu fica em **Unreleased**, e este
site já o descreve. Uma
mudança arquitectural é também captada num [ADR](adrs.md).

## Relacionado

- [Estado da publicação](../publishing.md) · [Notas de release](../releases/index.md) · [ADRs](adrs.md)

---

*Parte da [documentação do Seiva](../index.md).*
