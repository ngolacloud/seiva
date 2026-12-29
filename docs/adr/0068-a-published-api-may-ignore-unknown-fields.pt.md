# ADR 0068 — Uma API publicada pode continuar a ignorar campos desconhecidos

- Estado: Aceite (2026-12-29; construído)
- Data: 2026-12-29
- Decisores: NgolaCloud
- Segue: ADR 0065 (verbos HTTP e caminhos aninhados), ADR 0067 (um formato de erro publicado)

## Contexto

Um controlador gerado recusa um corpo com um campo que o DTO não declara: `422`, `urn:seiva:unknown-field`. Impede que um
cliente envie `role` ou `tenant` a um DTO que se esqueceu do `deny_unknown_fields` (mass assignment), e avisa o cliente de
um nome que escreveu mal.

Um produto com uma API publicada pode ter ignorado esses campos durante anos. Uma aplicação móvel já instalada que envie
mais um campo passaria a receber `422` num pedido que funcionava
([issue 319](https://github.com/ngolacloud/seiva/issues/319)).

## Decisão

**O `#[facade(unknown_fields = "ignore")]` deita-os fora, nos corpos HTTP dessa fachada. Por omissão continua `"refuse"`.**

1. **Está no contrato**, porque é uma promessa aos clientes. É uma fachada de cada vez, à medida que um produto migra.
2. **Cada pedido com um fica no log** em `info`, com o DTO e o primeiro campo. Foi o cliente que escreveu o nome, por isso
   vai escapado e cortado aos 64 caracteres. Nem o valor nem o caminho vão para o log: um caminho pode ter a chave de um
   mapa.
3. **O resto não muda.** O corpo tem de caber no DTO e passar no `Validate`. Um DTO com
   `#[serde(deny_unknown_fields)]` continua a recusar.
4. **As ferramentas de agentes continuam a recusar.** A opção é para clientes já instalados, e um agente lê o esquema de
   cada vez. É pela recusa que ele sabe que escreveu mal um nome.

## Alternativas consideradas

- **Uma configuração para o serviço inteiro.** Abriria os módulos que nunca foram publicados assim.
- **Uma configuração no DTO.** O mesmo DTO pode ser usado por duas fachadas, e só uma ter clientes antigos.
- **Ignorar por omissão, como o axum.** Um serviço novo perderia a protecção sem o saber.

## Consequências

- Um campo ignorado nunca chega ao serviço, porque o DTO não tem lugar para ele. O que se perde é o aviso: um cliente que
  escreva mal um campo opcional recebe um sucesso.
- O `FacadeDescriptor` tem um campo público novo, `unknown_fields`. Um descritor escrito à mão precisa dele.
- O documento OpenAPI não diz que regra tem uma fachada. Antes também não dizia.

## Estado da implementação (2026-12-29)

**Construído.** `seiva::contract::UnknownFields`. Testes: `crates/seiva/tests/controller/published.rs`, com um campo
aninhado, um corpo inválido e o comportamento por omissão; `crates/seiva/tests/ignored_fields_are_logged.rs`.

---

*Parte da [documentação do Seiva](../index.md).*
