# ADR 0058 — O formato lite de módulo: um só crate cujas cinco camadas são módulos Rust, com a regra de camadas verificada pelo `seiva lint` a partir do código-fonte

- Estado: Aceite (2026-12-22; construído — ver «Estado da implementação»)
- Data: 2026-12-22
- Decisores: NgolaCloud
- Segue: ADR 0003 (as camadas do módulo e onde a fachada é implementada)

## Contexto

Um módulo Seiva tem cinco camadas — `facade`, `domain`, `application`,
`infrastructure`, `interface` — e, desde a ADR 0003, cinco crates, um por camada.
O grafo de crates é a garantia: o `domain` não pode nomear o `infrastructure`
porque o seu `Cargo.toml` não o lista, e o compilador recusa o import. É a
garantia mais forte que o Rust oferece para uma regra de arquitectura, e é por
isso que a regra se manteve em todos os módulos de referência.

Tem um preço, e esse preço é pago à cabeça, pelos módulos mais pequenos:

- `seiva module new notes` escreve **cinco `Cargo.toml` e cinco `lib.rs`** antes
  de o programador ter escrito uma linha sua. Um módulo com uma entidade e três
  casos de uso são uma dúzia de ficheiros de andaime.
- Cada módulo acrescenta cinco membros ao workspace, cinco entradas no `cargo
  metadata` e cinco unidades de compilação. Num projecto de dez módulos pequenos
  são cinquenta crates.
- A revisão de 2026-12-22 apontou isto como o excesso de engenharia mais visível
  da framework: a regra está certa, mas **obrigar** a que se exprima em cinco
  crates põe o custo de um módulo grande num módulo pequeno.

As camadas em si não são o problema. São elas que tornam um módulo transportável
entre o monólito e um microsserviço (`seiva service add`) e que mantêm os casos
de uso livres de transporte e de armazenamento. O que é negociável é **como a
regra é imposta**: o grafo de crates é uma maneira, uma verificação sobre o
código-fonte é outra.

## Decisão

**Um módulo pode ser gerado num segundo formato, `lite` — um só crate cujas
cinco camadas são módulos Rust (`src/facade.rs` … `src/interface.rs`) — e, para
ele, a regra de camadas é imposta pelo `seiva lint` lendo o código-fonte de cada
camada, não pelo grafo de crates. O formato de cinco crates, agora chamado
`layered`, continua a ser o padrão.**

1. **O formato escolhe-se à nascença e fica registado.** `seiva module new <m>
   --shape lite` (também `seiva generate module`) escreve `modules/<m>/` com um
   `Cargo.toml` (pacote `<m>`), um `src/lib.rs` que declara os cinco módulos de
   camada, um ficheiro por camada e um `module.toml` com `shape = "lite"`. Um
   `module.toml` sem a chave `shape` é `layered`, por isso todo o módulo
   existente mantém o seu significado.
2. **As mesmas camadas, o mesmo código.** O gerador lite *é* o gerador layered:
   pega no código das cinco camadas que o formato layered escreve e reescreve
   cada caminho para outro crate de camada (`notes_facade::`) num caminho para o
   módulo irmão (`crate::facade::`). Uma correcção a um modelo de camada chega
   aos dois formatos; não podem divergir em dois andaimes.
3. **A mesma regra, lida do código-fonte.** Num módulo lite, o lint lê os
   ficheiros de cada camada e regista os nomes que o seu código usa, *escritos
   como um manifesto layered os declararia*: `crate::domain` → `<m>-domain`,
   `seiva_http::` → `seiva-http` (só crates que o manifesto declara),
   `orders::domain::` → `orders-domain`. Esses nomes entram na regra **inalterada**
   (`check_layers`, a neutralidade da camada de dados, a política de âmbito do
   tenant). Há uma regra, não uma cópia lite dela. A leitura ignora comentários,
   literais de string e de carácter e lifetimes, para que `"http://…"` ou
   `// crate::interface` não sejam lidos como caminhos.
4. **Nenhum código fora de uma camada.** Qualquer `.rs` em `src/` que não seja o
   `lib.rs` nem uma das cinco camadas (`src/<layer>.rs`, `src/<layer>/**`) é uma
   violação (`lite-unlayered-source`). De outro modo, um `src/util.rs` seria
   código que nenhuma regra de camada lê.
5. **A raiz de composição e o `service add` seguem o formato.** Um módulo lite é
   um membro do workspace (`modules/<m>`), uma dependência por caminho da
   aplicação, e é alcançado como `<m>::interface::…` / `<m>::infrastructure::…`.
   `seiva service add <m>` lê o formato no `module.toml` e gera um serviço que
   liga o único crate. Um módulo lite passa a microsserviço exactamente como um
   layered.
6. **O `generate operation` e o `--data dorm` seguem o formato.** `seiva
   generate operation <m> <op>` lê o formato e faz, no `src/facade.rs`,
   `src/application.rs` e `src/interface.rs` de um módulo lite, a mesma edição
   que faz nos três crates de camada. Só mudam os caminhos dos ficheiros e o
   import da fachada (`use crate::facade::{..}` em vez de `use <m>_facade::{..}`).
   `--shape lite --data dorm` pavimenta o mesmo adaptador DORM tipado que o
   crate `infrastructure` de um módulo layered recebe. Fica acrescentado ao
   `src/infrastructure.rs`, atrás de uma feature `dorm` do crate lite, com
   `dorm-core` / `dorm-derive` opcionais. Com a feature desligada, por omissão,
   a árvore de dependências do crate não tem nenhum crate DORM. A fronteira DORM
   é a do formato layered, guardada pela mesma feature.
7. **A referência.** `examples/bookmarks` é a saída do scaffold, versionada no
   workspace. É compilado, passado pelo clippy e testado pelo gate de CI por
   omissão, e o gate `examples_layering` do `cargo-seiva` afirma que o lint o
   *leu* camada a camada. Não se fica por afirmar que o lint não encontrou nada.
8. **Um módulo pode mudar de formato: `seiva module reshape <m> --to
   lite|layered`.** A conversão é calculada por inteiro, em memória, antes de se
   escrever o que quer que seja, e reescreve tudo o que o formato toca. É recusada
   antes de qualquer escrita se os ficheiros que toca tiverem alterações git por
   fazer commit, para que um reshape se possa sempre desfazer com o git
   (`--allow-dirty` passa por cima; `--dry-run` não escreve nada). Reescreve:
   - **os caminhos**, no código e nos comentários mas nunca dentro de literais de
     string ou de carácter. `crate::domain` ↔ `<m>_domain`; dentro de uma camada,
     o seu próprio `crate::` ↔ `crate::<layer>::`; o `$crate`; e a cadeia de
     `super::` que sobe até à raiz do crate, conforme a profundidade do ficheiro;
   - **os caminhos de include:** o ficheiro de topo de uma camada desce ou sobe
     um directório, por isso os caminhos do seu `include_str!`/`include_bytes!`/
     `include!` ganham ou perdem um `../`;
   - **os manifestos:**
     - layered → lite é a união dos cinco; uma dependência ou feature que duas
       camadas declarem de forma diferente é recusada;
     - lite → layered dá a cada camada os crates que o seu código nomeia (a
       leitura da decisão 3) e as camadas irmãs por caminho;
     - um crate que nenhuma camada nomeia vai para o `interface`, a casca de
       transporte, e o comando di-lo. É o crate que só a expansão de uma macro
       alcança, como o `seiva-http` por trás do `#[seiva::controller]`;
     - uma feature vai para a única camada que tem as suas dependências e a
       nomeia em `cfg(feature = ..)`;
   - **os consumidores:** a aplicação, um serviço separado, outro módulo. As suas
     linhas de dependência, as suas referências `"<m>/<feature>"` e os seus
     caminhos `<m>::<layer>::` ↔ `<m>_<layer>::` acompanham, e o mesmo vale para
     os membros do workspace e o `module.toml`.

   Recusa, nomeando o ficheiro, o que não consegue transportar fielmente:
   - um grupo `crate::{..}` que atravesse camadas;
   - `#[path]` e `#[macro_export]`;
   - um atributo interno ao nível do crate que não seja um nível de lint;
   - um caminho de include que aponte para dentro de `src/`;
   - `tests/`, `benches/`, `examples/` ou um build script;
   - uma feature que atravesse duas camadas;
   - uma dependência do módulo que leve mais do que um `path`;
   - um membro do workspace em glob.

## Alternativas consideradas

- **Manter só os cinco crates.** O estado actual e a garantia mais forte. Não
  escolhida: torna o custo da regra igual para um módulo de 200 linhas e para um
  de 20 000, e esse custo é a primeira coisa com que um utilizador novo se
  depara.
- **Três crates (`contract`, `core`, `adapters`).** Reduz a contagem para metade e
  mantém a garantia do compilador nas fronteiras que mais importam. Não escolhida
  (ainda): introduz um *terceiro* formato com o seu próprio mapeamento da regra,
  funde camadas cuja separação a ADR 0003 defende, e continua a custar três
  manifestos a um módulo pequeno. Se os módulos lite crescerem com frequência
  além de um crate antes de justificarem cinco, esta é a próxima ADR.
- **Tornar as camadas opcionais — deixar um módulo lite sem `domain` ou sem
  `facade`.** Não escolhida: a fachada é o contrato que gera as rotas, o
  OpenAPI, o gRPC e o `service add`; sem ela o módulo não pode ser separado nem
  publicado. As camadas são a arquitectura; só o seu *empacotamento* é opcional.
- **Impor com visibilidade `pub(crate)` em vez de um lint.** A privacidade do Rust
  é sobre itens, não sobre direcções: `crate::infrastructure` é visível a todos
  os irmãos da raiz do crate, por isso nenhuma visibilidade proíbe
  `domain → infrastructure` e permite `application → domain`. Não consegue
  exprimir a regra.
- **Impor com uma análise baseada em `syn` ou num driver do `rustc`.** Mais
  precisa (veria através das macros), muito mais pesada (um parser completo, ou
  um driver nightly), e faria do `cargo-seiva` a única ferramenta que não compila
  em stable. Uma leitura por tokens apanha o erro honesto; o resto fica
  registado abaixo.

## Consequências

- **Mais fácil:** um módulo começa como um crate — um manifesto, seis ficheiros
  de código — e entra no workspace como um membro. Os módulos pequenos deixam de
  pagar a estrutura dos grandes, e as camadas continuam lá para crescer.
- **Mais fraco, e é esta a troca:** num módulo lite o compilador aceita uma
  dependência proibida; só o `seiva lint` a recusa. Medido no `examples/bookmarks`
  (2026-12-22): acrescentar `use crate::interface::bookmarks_router;` ao
  `src/domain.rs` **compila**, e o gate falha nomeando
  `bookmarks::domain → bookmarks-interface`. Um projecto lite tem de correr o
  `seiva lint` no CI. O `lib.rs` gerado di-lo.
- **O que a leitura do código-fonte não vê** (conhecido, aceite, datado de
  2026-12-22):
  - nomes alcançados só através da **expansão de uma macro**. A interface gerada
    nunca escreve `seiva_http`, porque é o `#[seiva::controller]` que o nomeia,
    por isso o lint vê `seiva`, não o transporte. Um manifesto layered *declara*
    o `seiva-http`, por isso, para esse crate, o formato layered é mais estrito;
  - um crate importado com um **alias** num ficheiro e usado noutro;
  - um **import glob** reexportado com outro nome.
  
  Cada um destes é uma maneira de contornar o lint de propósito. Nenhum é um
  erro honesto, e um módulo lite é pequeno o bastante para a revisão o ver.
- **Sair do lite é um comando, não uma reescrita.** Um módulo que cresça além de
  um crate corre `seiva module reshape <m> --to layered` e recupera a garantia do
  compilador. Os seus manifestos ficam mais estritos do que os do scaffold: cada
  camada declara só o que o seu código nomeia. Medido: o `infrastructure`
  convertido deixa cair a dependência de `application` que o scaffold layered
  declara e nunca usa. Voltar é o mesmo comando. O que um reshape recusa é
  recusado por inteiro, nunca convertido a meio.
- **Imposto por:**
  - os testes unitários do leitor no `cargo-seiva` (`src/lite.rs`);
  - o gate `examples_layering`, que lê o `examples/bookmarks` camada a camada e
    falha numa dependência proibida (sonda registada acima);
  - o `tests/lite_shape.rs` do `seiva-cli`, pelo binário real: gerar, ligar, o
    lint a recusar uma dependência proibida e um ficheiro fora das camadas, o
    `service add` e as recusas;
  - os testes unitários do scaffold, que recusam qualquer caminho de crate
    `<m>_<layer>` que sobreviva num ficheiro lite;
  - o `generated_lite_project_compiles_standalone`, que compila um projecto gerado
    com um módulo lite, mais uma operação `archive` gerada, e os seus testes
    unitários, contra este checkout — a mesma prova que o formato layered tem (que
    agora também compila a operação) (sonda: deixar o caminho do seed um nível ao
    lado fá-lo falhar com `couldn't read …/seed/record.csv`).

## Estado da implementação (2026-12-22)

**Construído.** As decisões 1–8 estão construídas e testadas.

### Construído

- `ModuleShape`, `module_shape`, `lite_module_files` e a ligação por formato
  (`add_module_to_workspace`, `add_shaped_module_to_app_manifest`,
  `wire_shaped_module_in_main`, `service_files_for_shape`) em
  `crates/seiva/src/scaffold.rs`; o `--shape` no `seiva module new` e no `seiva
  generate module`.
- A leitura do código-fonte e a regra `lite-unlayered-source` em
  `crates/cargo-seiva/src/lite.rs`, ligadas ao `lint_project`, ao
  `scan_module_layers` e à leitura do âmbito do tenant.
- O `seiva generate operation` num módulo lite: `operation_paths_for_shape` e
  `add_operation_for_shape` em `crates/seiva/src/scaffold/operation.rs`.
- O `--shape lite --data dorm`: `lite_module_files_with_dorm_adapter`, cuja
  união dos manifestos leva o `[features]`. Medido num projecto gerado
  (2026-12-22): `cargo build -p tags` e `cargo build -p tags --features dorm`
  compilam ambos. O `cargo clippy --features tags/dorm -D warnings` passa limpo.
  O `cargo tree -e normal` não tem nenhum crate DORM sem a feature e tem o
  `dorm-core` com ela. O `cargo test` por omissão não compila com a feature,
  porque isso traria o DORM para o job `check`, que não depende do DORM. Os
  testes afirmam o texto gerado e, pelo binário, a indicação e o lint.
- O `examples/bookmarks`, membro do workspace por omissão.
- O `seiva module reshape` (decisão 8), em `crates/seiva-cli/src/reshape.rs`. Os
  seus testes unitários cobrem a reescrita que respeita os literais, a ida e
  volta exacta de um ficheiro de camada, a profundidade do `super::`, as recusas
  e a leitura das features. O `crates/seiva-cli/tests/reshape.rs` exercita-o pelo
  binário:
  - um módulo lite com uma operação e um serviço separado passa a cinco crates
    e volta com os seus cinco ficheiros de camada idênticos byte a byte;
  - a aplicação e o serviço acompanham;
  - o projecto **compila com os seus testes** nos dois formatos e passa o
    `seiva lint`;
  - um grupo `crate::{..}` é recusado antes de qualquer escrita;
  - alterações git por fazer commit param-no.

  Cada um foi sondado: a compilação falha quando se salta o ajuste dos includes
  (`couldn't read …/src/../seed/record.csv`), e os outros dois testes falham
  quando se retira a sua verificação. Medido à mão num módulo layered com
  `--data dorm` (2026-12-22): layered → lite → layered deixa os cinco `lib.rs`
  idênticos, e a feature `dorm` volta ao `infrastructure`. O clippy
  `-D warnings` com `--features dorm` passa limpo nos dois formatos.
