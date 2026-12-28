# ADR 0066 — A permissão de uma rota é verificada no pai que o seu caminho nomeia

- Estado: Aceite (2026-12-28; construído)
- Data: 2026-12-28
- Decisores: NgolaCloud
- Segue: ADR 0005 (autorização ao nível do objecto), ADR 0006 (identidade), ADR 0065 (uma facade sob um recurso pai)

## Contexto

O `#[requires("channels.delete")]` faz uma só pergunta: quem chama tem esta permissão? A resposta vem da
credencial, antes de alguém ler o caminho.

Em muitos produtos uma pessoa pertence a várias organizações, com um papel diferente em cada uma. A mesma
pessoa pode fazer `DELETE /orgs/a/channels/1` e não pode fazer `DELETE /orgs/b/channels/1`. Um conjunto de
permissões sem organização não o consegue dizer. Ou a guarda deixa passar as duas, ou cada método do
serviço repete a verificação à mão, que é o que o `#[requires]` existe para evitar.

O ADR 0065 deixa uma facade viver sob `orgs/{org}`, e diz que o pai no caminho não prova nada. Uma
aplicação, o delonix-meet, escreve toda a sua camada HTTP à mão por esta razão
([issue 287](https://github.com/ngolacloud/seiva/issues/287)).

## Decisão

**Uma aplicação pode dar ao router um `ScopedAuthorizer`. A guarda de cada rota protegida cuja facade tem um
pai pergunta-lhe quem é o utilizador sob esse pai, e verifica a permissão na resposta.**

```rust
#[async_trait]
pub trait ScopedAuthorizer: Send + Sync {
    async fn principal_in(&self, principal: &Principal, parents: &Parents)
        -> PortResult<Option<Principal>>;
}

let modules = ScopedAccess::new(Arc::new(Memberships)).protect(modules);
```

1. **Responde com um `Principal`**, e não com uma lista de permissões. O serviço recebe assim um `Ctx` já
   ligado a esse tenant, tal como as chaves de idempotência e o âmbito da transacção que dele saem.
2. **`None` é um `404`.** Quem não é membro não fica a saber se a organização existe. Um membro sem a
   permissão recebe o `403` habitual, e quem não apresentou credencial o `401` habitual.
3. **Um erro é um `503`.** Uma guarda que não consegue saber recusa.
4. **Só um pai conta**: um `{nome}` no `path` da própria facade. O id no caminho de um método não é um pai.
5. **É perguntado para todas essas facades, seja qual for o nome do pai.** Uma facade nova sob
   `{organization}`, onde a aplicação esperava `{org}`, é recusada até a aplicação dizer o que ela é. Ao
   contrário, um nome esquecido numa lista abriria uma rota.
6. **É opcional.** Sem um `ScopedAuthorizer` nada muda. Não se pergunta por um método `#[public]`.

## Alternativas consideradas

- **Devolver o conjunto de permissões**, como a issue propunha. O framework teria de saber qual dos pais é o
  tenant para construir o `Ctx`.
- **Dar o caminho ao `Authenticator`.** Misturaria quem é o utilizador com o que ele pode fazer, e não é
  assíncrono, quando uma pertença é uma linha numa base de dados.
- **Pôr todos os pares na credencial**, como `a:channels.delete`. O token cresce com as pertenças, e uma que
  foi revogada vive até o token expirar.
- **Deixar ao serviço.** O `Scoped<T>` continua a proteger cada registo, mas um método que esquece a
  verificação do papel compila.

## Consequências

- **Mais uma leitura em cada pedido destes**, em geral à base de dados. A aplicação decide se a guarda em
  cache, e durante quanto tempo pode viver um papel revogado.
- **Substitui as permissões da credencial sob um pai.** Um administrador global precisa de uma regra no
  autorizador.
- **Só o HTTP lhe pergunta.** Uma ferramenta de agente de uma facade sob um pai (ADR 0048), o behavior
  `Authorize` e a consola de administração continuam a verificar as permissões da própria credencial. Não
  exponhas uma facade dessas como ferramentas quando a permissão depende do pai. Dívida aceite em 2026-12-28.
- **Não diz nada sobre o registo.** O serviço continua a verificar que o canal é daquela organização.

## Estado da implementação (2026-12-28)

**Construído.** `seiva::http::{ScopedAuthorizer, Parents, ScopedAccess}`, consultado pela guarda que o
`#[seiva::controller]` monta. Testes: `crates/seiva/tests/controller/scoped.rs`. Não construído: a mesma
pergunta para as ferramentas de agentes.
