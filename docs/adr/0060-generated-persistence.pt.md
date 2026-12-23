# ADR 0060 — Persistência gerada: o `--persist` escreve o adaptador sqlx que um projecto escreveria à mão, como código que lhe pertence

- Estado: Aceite (2026-12-23; construído — ver «Estado da implementação»)
- Data: 2026-12-23
- Decisores: NgolaCloud
- Segue: ADR 0003 (o port do repositório), ADR 0030 (sqlx é a camada padrão), ADR 0055 (o esquema do projecto)

## Contexto

Um módulo gerado guarda os registos em memória. Isso deixa um projecto novo correr sem base
de dados, e deixa ao programador o mesmo trabalho de cada vez: uma migração, um repositório
sobre `seiva_data_sqlx::with_current_tx`, um gerador de ids que não recomece em 1, um pool,
uma unidade de trabalho, um outbox e o seu relay. Nada disto é uma decisão sobre o domínio
dele, e cada peça falha em silêncio quando é esquecida. Um contador que recomeça escreve por
cima dos primeiros registos; um outbox sem relay não entrega nada.

O Loco gera um modelo, a sua migração e as suas consultas com um só comando. O Seiva dava ao
programador as camadas e parava antes da base de dados.

As forças em jogo:

- A primeira execução de um projecto tem de continuar a funcionar sem base de dados.
- A fachada, o domínio e a aplicação não podem saber que existe uma base de dados.
- O Seiva não é um ORM. O que escreve tem de ser sqlx simples, que a equipa leia e mude.

## Decisão

**O `seiva module new <name> --persist` gera o módulo como sempre e acrescenta-lhe o adaptador
sqlx: migrações SQL, um repositório, um gerador de ids UUIDv7 e a ligação na raiz de
composição. Sem a opção, nada muda.**

1. **É código gerado, não uma biblioteca.** O repositório é sqlx comum na camada
   `infrastructure` do módulo. O Seiva não o volta a ler, excepto para saber que o módulo
   persiste.
2. **As migrações são do projecto,** em `migrations/`, aplicadas pelo `seiva db migrate`. O
   serviço nunca cria uma tabela. O primeiro módulo que persiste traz também as tabelas de
   outbox e de idempotência da framework.
3. **Um pool e um relay por raiz de composição,** abertos pelo primeiro módulo que persiste.
   O relay começa sem subscritores; é na raiz que se regista um.
4. **Uma base de dados que não está pronta pára o arranque,** com uma mensagem que diz qual é
   a variável ou a migração em falta. Um serviço não recua para a memória.
5. **Um serviço próprio usa a sua própria base de dados.** O `seiva service add` gera a mesma
   ligação sobre `<MODULE>_DATABASE_URL`.
6. **Só sqlx.** O `--persist` noutra camada de dados é recusado.

## Alternativas consideradas

- **Persistir por omissão.** O melhor estado final para a maioria dos serviços, e poria uma
  base de dados entre um programador novo e a sua primeira resposta. Pode vir a ser o padrão;
  a mudança inversa partiria o que as pessoas têm.
- **Um repositório genérico no `seiva-data-sqlx`,** guiado por um derive. Menos código no
  projecto, e o começo de um ORM: filtros, junções e regras de tenant pediriam cada um a sua
  opção. O ADR 0056 dá esse papel ao `seiva-orm`.
- **Gerar a partir de `schema/<project>.schema`.** Uma só fonte para a tabela e para o código,
  mas a camada padrão não tem motor de migrações que o compare. O `--field` escreve os dois.
- **Aplicar as migrações no arranque.** Cómodo com uma réplica. Com várias, competem entre si,
  e o serviço precisa do direito de alterar as suas próprias tabelas.

## Consequências

- O `--field` e o `--persist` dão um serviço que guarda os seus próprios campos em PostgreSQL
  sem código escrito à mão.
- O PostgreSQL não tem inteiros sem sinal. `u32` e `u64` são guardados como `bigint`, e um
  `u64` acima do intervalo é recusado pela validação. Um texto com um carácter NUL também.
- As consultas geradas não filtram por tenant, tal como o módulo em memória não filtra. Um
  serviço com vários tenants acrescenta o filtro, ou segurança ao nível da linha.
- O sqlx gerado não tem TLS. Uma base de dados que o exija precisa de uma das features `tls-*`
  do sqlx no manifesto do módulo.
- Mudar um campo mais tarde é uma migração nova e uma edição do repositório, à mão.
- O `version` do esquema do projecto não tem coluna: o domínio gerado não tem actualização
  concorrente a proteger.

## Estado da implementação (2026-12-23)

**Construído.** Em `crates/seiva/src/scaffold/persist.rs`. O `crates/seiva-cli/tests/persist.rs`
compila um módulo persistido nos dois formatos, com o seu próprio serviço, e compara as
tabelas geradas da framework com as do `seiva-data-sqlx`. Medido à mão contra o PostgreSQL 16
com o `sqlx-cli` 0.9.1: migrar, criar, listar, eventos entregues pelo relay, os mesmos dados
depois de reiniciar, um serviço na sua própria base de dados, e reverter. Nenhum job de CI
repete essa execução contra uma base de dados.
