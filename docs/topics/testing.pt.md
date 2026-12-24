# Testes

O Seiva é construído para que as **coisas importantes sejam testáveis sem um servidor
ou uma base de dados**, e para que a **própria arquitectura seja testada** — não
apenas o comportamento.

## Testar unitariamente um caso de uso (sem servidor, sem BD)

A camada de aplicação programa contra portas que são só traits, por isso testas um
caso de uso com fakes em memória do `seiva-core`:

```rust
#[tokio::test]
async fn create_persists_commits_and_emits() {
    let service = RecordService {
        repository: FakeRepo::default(),   // your fake of the module's own port
        ids: SequenceIdGenerator::new(),
        uow: InMemoryUnitOfWork::new(),
        events: RecordingEventPublisher::new(),
    };
    let dto = service.create(CreateRecord { title: "hello".into() }).await.unwrap();
    assert_eq!(dto.title, "hello");
    assert_eq!(service.uow.outcomes(), [TxOutcome::Committed]);
    assert_eq!(service.events.topics(), ["catalog.record.created"]);
}
```

Um módulo gerado já traz este teste. O double mostra que o caso de uso fez commit de uma
transacção e publicou o evento, não só que devolveu um valor.

Sem HTTP, sem axum, sem o runtime do framework a escapar para a camada de aplicação —
esse é todo o ponto da [camadização](../architecture.md).

## Testes de controlador / HTTP

O `crates/seiva/tests/controller` prova que um `#[seiva::controller]` gera um router
funcional, conduzido por fachada, de ponta a ponta: rotas guardadas, caminhos
versionados, erros RFC 9457, e que a autenticação se aplica de facto às rotas de
módulo fundidas.

## Funções de fitness arquitectural

A arquitectura é guardada por testes que falham o build se um invariante for
quebrado — corre-os com `seiva lint`, e vê a skill `seiva-pattern-fitness` para o
catálogo de anti-padrões. Exemplos na árvore:

- a camada `interface` **não** deve depender de `infrastructure` (a regra de
  camadização), tanto num módulo de cinco crates como num de um só crate (lite);
- um projecto gerado tem de **compilar autonomamente** (`cargo build` → 0) — um teste
  de fitness compila de facto um projecto gerado + módulo;
- o corpo OpenAPI gerado tem de ser o DTO directamente, não um envelope `cmd`.

Uma função de fitness que *compila ou corre* a coisa vale mais do que uma que apenas
afirma sobre strings — apanha deriva que uma verificação de texto não apanha.

## Testes que precisam de uma base de dados

Os adaptadores são a parte que um fake não prova. Testa o teu repositório contra um
Postgres real, dentro de `SqlxUnitOfWork::transaction` como o caso de uso o corre, com o
URL da base de dados numa variável que o teste lê. O `seiva-jobs`, o `seiva-events`, o
`seiva-notifications` e outros têm uma feature `testing` com armazéns em memória para tudo
o que fica acima do adaptador.

O `seiva check` corre formatação, clippy, as regras de arquitectura, a deriva do OpenAPI e
os testes de uma só vez: aquilo que um pull request deve passar.

## Testes de fidelidade de contrato

Como os documentos OpenAPI/proto são gerados, são testados contra os descritores de
fachada reais e os DTOs `WireSchema` reais — para que o contrato publicado não possa
divergir silenciosamente do que o servidor aceita (ver
[Documentos da API](api-documents.md) e [ADR 0007](../adr/0007-wire-schema-contract-fidelity.md)).

## Relacionado

- [Arquitectura](../architecture.md) · [Tutorial parte 8](../getting-started/shop/part-8-testing.md)
- [Contribuir](../internals/contributing.md)

---

*Parte da [documentação do Seiva](../index.md).*
