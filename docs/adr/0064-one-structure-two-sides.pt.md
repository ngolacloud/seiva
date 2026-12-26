# ADR 0064 — Uma estrutura, dois lados: o `seiva schema sync` mantém iguais o esquema e as linhas em Rust, e um serviço leva tudo o que precisa para ser publicado

- Estado: Aceite (2026-12-26; construído em parte — ver «Estado da implementação»)
- Data: 2026-12-26
- Decisores: NgolaCloud
- Altera: ADR 0060 (uma mudança posterior a um campo deixa de ser feita à mão)
- Segue: ADR 0055 (o esquema do projecto), ADR 0060 (persistência gerada), ADR 0063 (o ORM nativo, de que esta usa a linguagem do esquema e o SQL)

## Contexto

Um projecto tem ficheiro de esquema desde o primeiro dia, e cada módulo recebe um `namespace`
com o seu modelo (ADR 0055). Com `--persist`, o módulo recebe também uma migração e um
repositório (ADR 0060). Os três concordavam no dia em que eram gerados, e nada os mantinha
iguais:

- uma coluna acrescentada ao esquema não chegava à base de dados nem ao código;
- um campo acrescentado ao código pedia uma migração, três consultas e uma edição do esquema,
  à mão.

Por isso o esquema não podia ser o sítio onde um engenheiro de base de dados trabalha.
Descrevia uma estrutura decidida noutro lado.

Um serviço criado pelo `seiva service add` tinha uma falta parecida. Tinha uma imagem e um
ficheiro compose, e não tinha manifestos de Kubernetes nem um comando para o publicar. Não
levava as suas migrações: o `compose up` arrancava um serviço sem tabelas, e a pasta
`migrations/` do projecto cria as tabelas de todos os módulos na base de dados em que corre.

## Decisão

**A estrutura das tabelas de um módulo está escrita em dois lados, o `namespace` em
`schema/<project>.schema` e as structs `*Row` no `model.rs` do módulo. Qualquer dos lados pode
mudar, e o `seiva schema sync` leva a mudança ao outro e escreve a migração. O
`seiva service add` dá a um serviço tudo o que precisa para correr e ser publicado sozinho.**

1. **Dois donos, um ficheiro para cada um.** O engenheiro de base de dados muda o esquema:
   colunas, tipos, valores por omissão, unicidade, índices. O engenheiro de software muda as
   regras, e um campo de uma linha quando uma regra precisa dele. O `model.rs` tem as linhas e
   as instruções que nomeiam todas as colunas, e mais nada.
2. **Um lock diz quem mudou.** O `schema/<project>.lock` é a estrutura em que os dois lados e
   as migrações concordaram pela última vez, e vai para o git. Um lado igual ao lock recebe a
   mudança do outro. Mudanças em colunas diferentes juntam-se. A mesma coluna mudada de duas
   maneiras é recusada, e nada é escrito.
3. **O contrato não segue a tabela.** Uma coluna nova muda a linha, não o DTO nem o `Record` do
   domínio. A compilação falha então em `row_from`, onde os dois se encontram, e uma pessoa
   decide. Uma coluna marcada com `@ignore` fica só na base de dados, e pode ser criada antes
   de algum código a conhecer. Um módulo em `seiva::orm` (ADR 0063) tem um só lado: o seu
   `models.rs` é escrito a partir do esquema, e uma edição à mão é recusada.
4. **Escreve SQL e nunca o corre.** Um sync escreve uma migração normal, de ida e de volta. O
   `seiva db migrate` aplica-a, depois de alguém a ler.
5. **Não adivinha sobre dados.** Apagar uma coluna pede `--allow-drop`, e mudar-lhe o nome pede
   `--rename`. Uma coluna nova e obrigatória pede um valor por omissão. Uma mudança de tipo que
   possa perder valores também pede `--allow-drop`.
6. **O `seiva schema check` é o portão.** Falha quando um sync escreveria alguma coisa, e o
   `seiva check` corre-o.
7. **Um serviço é um todo.** A pasta `apps/<module>-service` tem o seu `compose.yaml`, o seu
   `k8s/` e um `Makefile` sobre ambos. Leva as migrações do seu módulo e de mais nenhum, dentro
   do binário. O `<module>-service migrate` aplica-as, e o compose e o Kubernetes correm-no
   antes de o serviço arrancar.

## Alternativas consideradas

- **O esquema como única fonte, com o código gerado a partir dele.** Mais simples, sem lock e
  sem junção. Faz de cada campo de que um engenheiro de software precisa um pedido ao ficheiro
  de outra pessoa, e o que se pediu foram os dois sentidos.
- **O código como única fonte, como no Django.** A estrutura passa a ser de quem escreve Rust,
  e um engenheiro de base de dados lê-a através de uma macro.
- **Reescrever também os DTOs e o domínio.** Um só comando faria tudo. Publicaria uma coluna na
  API porque alguém a acrescentou a uma tabela.
- **Comparar com uma base de dados viva.** Encontra o que mudou fora das migrações. Também pede
  uma base de dados em cada verificação, e uma ferramenta que este CLI não tem. O lock pede um
  ficheiro.
- **Aplicar as migrações em cada arranque.** A ADR 0060 recusou-o, e esta mantém a recusa: um
  serviço só migra quando é arrancado com `migrate`.
- **Um chart de Helm.** Serve um serviço publicado para outros instalarem. Para o de uma equipa,
  os manifestos simples lêem-se e mudam-se melhor, e o `kustomize` vem com o `kubectl`.

## Consequências

**Mais fácil.** Os dois engenheiros trabalham em paralelo, e um pull request mostra a mudança
três vezes: no esquema, em Rust e em SQL. Um serviço vai para um cluster com `make push deploy`.

**Mais difícil.**

- **Há mais um ficheiro para o git.** Dois ramos que mudam o mesmo módulo podem dar conflito no
  lock. Resolve o esquema e o `model.rs`, fica com o lock do ramo de destino e corre o sync
  outra vez.
- **O esquema diz menos do que o SQL.** Não há índices parciais, vistas nem triggers.
  Escrevem-se numa migração à mão (`seiva db dev`), e o sync não lhes toca.
- **Alguns tipos ficam fora das linhas.** `DateTime`, `Decimal`, `Json` e os enums precisam de
  crates que o módulo não tem. A linha deixa-os de fora e di-lo, e uma consulta tua lê-os.
- **As migrações de um serviço são cópias** das que estão em `migrations/`. O sync escreve as
  duas e recusa quando diferem.
- **O init container migra com as credenciais do próprio serviço.** Para dar ao serviço um papel
  que não possa mudar tabelas, passa esse passo para um Job com um Secret próprio.

## Estado da implementação (2026-12-26)

**Construído em parte.**

### Construído

- O `seiva schema sync` e o `check`, para módulos em sqlx (`crates/seiva-cli/src/schema_sync.rs`,
  `crates/seiva-cli/src/schema/`), com testes das regras e do binário
  (`crates/seiva-cli/tests/schema_sync.rs`), e em PostgreSQL
  (`crates/seiva-cli/tests/from_schema.rs`).
- **Um só comando e um só registo (2026-12-26).** A ADR 0063 tinha construído ao mesmo tempo o
  `seiva db dev --from-schema`, com uma cópia em JSON. São agora este comando e este lock, com o
  leitor e o SQL daquela ADR: com eles vieram as chaves estrangeiras, os `CHECK` e os enums, e cada
  módulo recebe uma migração só sua.
- Os ficheiros de publicação de um serviço (`crates/seiva-cli/src/scaffold/deploy.rs`).
- Medido à mão com Docker e PostgreSQL 17: o `make up` num serviço gerado, com uma migração que
  juntou uma mudança de cada lado; o serviço pronto, só com as suas tabelas; o `migrate` uma
  segunda vez, com a raiz só de leitura; e uma mudança de nome aplicada e revertida sobre dados.
  Nenhum job de CI repete essa execução.

### Por construir

- **Nenhum manifesto foi aplicado a um cluster.** Foram gerados com `kubectl kustomize`.
- Uma base de dados mudada fora das migrações não é vista: o `seiva db pull` continua sem sqlx.
- O SeaORM é recusado, e um projecto no DORM publicado também. Um em `seiva::orm` não é, desde a
  fatia 3 do ADR 0063.
- O monólito, e os projectos `worker`, `gateway` e `event`, têm ficheiro compose e imagem, e
  não têm `k8s/` nem `Makefile`.
- Um módulo persistido antes desta ADR não tem `model.rs`. O
  `seiva schema sync --baseline` regista o esquema tal como está. A partir daí um sync escreve as
  migrações e deixa-te as consultas.
- Um serviço criado antes desta ADR não recebe nada de novo. O `seiva service remove` e o `add`
  outra vez põem-no em dia.
