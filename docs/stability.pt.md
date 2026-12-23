# Estabilidade e compatibilidade

O que um número de versão do Seiva promete, e o que não promete. Adoptar um
framework é apostar no futuro dele, por isso esta página diz os termos dessa
aposta em vez de os deixar deduzir do registo de alterações.

## Onde o projecto está

O Seiva é **pré-1.0**. A API pública pode mudar numa release minor, e muda. É
este o facto mais importante desta página: uma linha `0.x` não é uma promessa de
estabilidade, e nenhuma quantidade de CI verde a transforma numa.

O que se promete antes do 1.0 é mais estreito, e cumpre-se:

- **Uma quebra nunca é silenciosa.** Toda a mudança que quebra aparece em
  **Upgrading** no [CHANGELOG](https://github.com/ngolacloud/seiva/blob/main/CHANGELOG.md),
  com a migração, antes de sair.
- **Uma quebra sobe a minor.** Pelas regras do Cargo, um crate `0.x` quebra ao
  passar de `0.3` para `0.4`, nunca de `0.3.0` para `0.3.1`. O cargo aceita
  patches dentro da mesma minor automaticamente, logo publicar uma quebra como
  patch partia compilações sem que os seus donos fizessem nada. A release 0.4.0
  existe porque o `JwtAuthenticator::new` do `seiva-identity` recebe um
  `jsonwebtoken::jwk::JwkSet` e o crate não reexporta o `jsonwebtoken`: mover essa
  dependência para a 10.4 mudou o tipo que quem chama tem de construir. O
  `cargo-semver-checks` não acusa uma quebra desta forma — o caminho do tipo é o
  mesmo e só a origem mudou —, por isso o minor subiu por leitura da assinatura.
  Foi medido, não adivinhado.
- **A afirmação é verificada onde uma ferramenta a consegue verificar.** O job
  `semver` do CI corre o
  [`cargo-semver-checks`](https://github.com/obi1kenobi/cargo-semver-checks) em
  cada pedido de integração, contra o commit que ele visa, para que uma quebra na
  API do próprio crate não passe despercebida. Uma quebra deliberada só é aceite
  com a etiqueta `semver-breaking`, que é o registo de que foi decidida. O que a
  ferramenta não vê é o caso acima — a major de uma dependência pública a mexer
  por baixo de uma assinatura inalterada —, por isso quem faz fé é o CHANGELOG e
  não a ferramenta.

Quando abre a linha 1.0, e com que critério, **não está decidido**. E não fica
prometido aqui por omissão: até esta página dizer outra coisa, conte com as
regras `0.x` acima.

## O que cada número de versão quer dizer

| Mudança | Pré-1.0 (hoje) | A partir do 1.0 |
| --- | --- | --- |
| Mudança que quebra a API | minor (`0.3 → 0.4`) | major |
| API nova, sem quebra | patch ou minor | minor |
| Correcção sem mudança de API | patch | patch |
| Subir a MSRV | minor | minor (ver abaixo) |

Os crates versionam e saem **juntos**, numa só linha. Uma correcção num deles
sobe todos, por isso `seiva-http = "0.4"` e `seiva-server = "0.4"` são sempre um
par testado em conjunto e nunca resolvem para uma combinação que ninguém provou.

## A superfície que se segura de propósito

O `seiva-ports` — a fronteira só de traits que a camada `application` de um
módulo nomeia (`UnitOfWork`, `IdGenerator`, `EventPublisher`, `Clock`,
`IdempotencyStore`, `AuditSink`, `RateLimitStore`) — é mantido estável em SemVer
por política, mais apertado do que o resto. É o crate que os seus casos de uso
nomeiam: agitação nele agita todo o seu código. Quebrá-lo é uma decisão
deliberada e documentada, não um efeito colateral de uma mudança noutro sítio.

É também isto que faz da camada de dados uma escolha e não um acoplamento: o seu
adaptador implementa traits do `seiva-ports`, logo sobrevive a mudanças no
transporte, no CLI ou nos adaptadores que vêm ao lado.

## Superfícies experimentais

O **DORM**, a camada de dados opcional por trás da característica `dorm`, é
**experimental e não está provado em produção**
([ADR 0030](adr/0030-pluggable-data-layer.md), substituído pelo
[ADR 0056](adr/0056-cloud-native-platform-framework.md), que prevê trazê-lo para dentro
como o `seiva-orm` nativo; ainda por construir). Está excluído da compilação por
omissão, e o núcleo do framework nunca depende dele. Trate a API, a DSL de
esquema e as migrações como sujeitas a mudar sem as garantias acima.

O `seiva project new` gera **sqlx** a não ser que peça outra coisa, que é o
caminho provado em produção.

**Treze dos cinquenta e sete crates da árvore nunca foram publicados** — a árvore
medida a 2026-12-23, o registo a 2026-12-15, quando tinha 35 deles na `0.4.0`; outros
nove só esperam pela próxima versão — e
não carregam promessa nenhuma de compatibilidade. O que trava cada um não é a mesma coisa:

- O `seiva-mcp` e o `seiva-rag-worker` dependem do DORM por **revisão de git**, e
  o crates.io recusa isso à partida.
- O `seiva-data-dorm`, o `seiva-outbox-relay`, o `seiva-data-seaorm` e o
  `seiva-controller-test` trazem `publish = false`. Os dois primeiros são a
  fronteira do DORM; o último é um crate de prova para a macro
  `#[seiva::controller]`, não um produto.
- O `seiva-auth-webauthn`, o `seiva-llm-reqwest`, o `seiva-rag-pgvector`, o
  `seiva-jobs-sqlx`, o `seiva-mail-smtp`, o `seiva-mail-dns` e o `seiva-duckdb` podiam ser publicados e simplesmente
  não foram. Estão fora do workspace por omissão (uma dependência MPL-2.0 e Rust
  1.89, no primeiro; uma pilha HTTP/TLS pesada, no segundo; um cliente de
  Postgres, nos dois seguintes; o `lettre` com a pilha de TLS dele; o
  `hickory-resolver`; e uma compilação em C++, no último),
  e cada um compila num job de CI próprio.

Há uma consequência que vale a pena dizer por extenso. O
`seiva project new --data seaorm` funciona e o projecto compila, porque o
scaffold só regista a camada no `seiva.toml` — mas o adaptador de referência do
SeaORM, o `seiva-data-seaorm`, não se instala a partir do crates.io, enquanto o
irmão `seiva-data-sqlx` instala. Até isso mudar, «primeira classe» no
[ADR 0030](adr/0030-pluggable-data-layer.md) quer dizer *na árvore e sob CI*,
não *no crates.io*.

As etiquetas de maturidade por crate, para o resto do workspace, não estão
fechadas. Até estarem, leia cada crate publicado como pré-1.0, pelas regras do
início desta página.

## A versão mínima de Rust suportada

A MSRV é **1.88**, e é **medida, não escolhida**: é o `rust-version` mais alto
entre as dependências fixadas da compilação por omissão. O job `msrv` do CI
prova-o com `cargo +1.88 check --workspace --locked` em cada pedido de
integração, para que o número declarado não possa divergir do verdadeiro.

- Um `cargo update` que suba o piso põe esse job vermelho. O piso muda então numa
  release **minor**, com a razão no registo de alterações.
- Subi-lo nunca é uma release de patch, e nunca é silencioso.
- Excepções conhecidas acima do piso, por causa das dependências delas próprias:
  a característica `aws` do `seiva-kms` e os seus testes (1.94.1), o
  `seiva-data-sqlx`, o `seiva-jobs-sqlx` e o `seiva-rag-pgvector` (1.94), e o `seiva-auth-webauthn`
  (1.89).

O Seiva segue o Rust estável. Não há compromisso com um número fixo de releases
atrás do estável actual, porque o piso segue o ecossistema e não um calendário.

## Depreciação

Antes do 1.0, um item que vai desaparecer é marcado com `#[deprecated]`, com o
substituto nomeado no atributo, e fica **pelo menos uma release minor** antes de
ser removido. A remoção aparece em **Upgrading**. Onde uma janela de uma release
é impossível — uma correcção de segurança, ou uma API que não se consegue tornar
segura — o registo de alterações di-lo, e diz porquê.

## Versões suportadas

As correcções de segurança vão **só para a linha minor mais recente**; hoje, a
**0.4.x**. Não há retroportes para linhas anteriores, nem estão planeados antes do
1.0. Para comunicar uma vulnerabilidade:
[SECURITY.md](https://github.com/ngolacloud/seiva/blob/main/SECURITY.md).

## Plataformas

O CI compila e testa em Linux `x86_64`. O Seiva é Rust puro sobre `tokio`, `axum`
e `tower`, e espera-se que compile onde eles compilam, mas macOS, Windows e outras
arquitecturas **não estão provados por nenhum portão**: uma falha aí é um relato
de defeito válido, não uma regressão contra uma promessa.

## Relacionado

- [Processo de release](internals/release-process.md) · [Registo de alterações](https://github.com/ngolacloud/seiva/blob/main/CHANGELOG.md)
- [Estado da publicação](publishing.md) · [Roteiro](roadmap.md)

---

*Parte da [documentação do Seiva](index.md).*
