# ADR 0029 — Uma fitness function de BOLA no `seiva lint`: um `Scope::Global` literal na camada de aplicação de um módulo é erro de compilação, a menos que traga um opt-out auditável de acesso entre inquilinos

- Estado: Aceite
- Data: 2026-11-15
- Decisores: NgolaCloud
- Segue: ADR 0005 (autorização ao nível do objecto / BOLA), ADR 0019 (autorização fail-closed), ADR 0003 (camadas de módulo e as fitness functions do `seiva lint`), SG1 (`Scope` / `#[model(tenant_scoped)]`)

## Contexto

O SG1 deu ao Seiva um primitivo forte de isolamento entre inquilinos. Uma sessão da
camada de dados abre-se para um [`Scope`](https://github.com/ngolacloud/seiva/blob/main/crates/seiva-ports/src/lib.rs)
**explícito**: ou `Scope::Tenant(TenantId)` — que faz o `scope.rs` do `dorm_core`
injectar um predicado `tenant = <corrente>` em cada leitura e impor a coluna
`tenant` em cada inserção, de modo que um filtro esquecido não consegue atravessar
inquilinos — ou o deliberado e **auditado** `Scope::Global`, que a gateway mapeia na
saída de âmbito de sistema do DORM (emite um evento de `tracing`). O `Ctx::scope()`
deriva esse âmbito **no servidor**, a partir do principal autenticado, nunca do corpo
do pedido (OWASP API1), pelo que o caminho comum é seguro por construção.

Mas o caminho seguro é **opt-in caso de uso a caso de uso**. A camada de aplicação de
um módulo passa um `Scope` ao `UnitOfWork::transaction`, e nada a impede de passar um
**`Scope::Global` literal** — contornando o isolamento entre inquilinos em todas as
instruções dessa transacção — por hábito, por copy-paste, ou porque foi a primeira
coisa que compilou. O `examples/notes` fazia exactamente isto, e os módulos de
demonstração de inquilino único também. Um módulo novo que escreve e lê sob um
`Scope::Global` escrito à mão serve o objecto de um inquilino a outro com um `200`,
passando ao lado de todas as guardas ao nível da função (o `#[requires("perm")]`
verifica o *verbo*, não o *objecto*) — exactamente a forma do risco número um das APIs
(BOLA, OWASP API1). A framework entrega o primitivo de isolamento mas **não força o
seu uso nem detecta o seu contorno**.

As forças:

- O Seiva já trata regras de arquitectura como **fitness functions executáveis**: o
  `seiva lint` aplica a regra de dependência entre camadas (ADR 0003) e a regra de
  neutralidade da camada de dados (ADR 0030) aos crates dos módulos. «Não contornar o
  âmbito de inquilino» devia ser um portão da mesma espécie — uma regra que a CI
  verifica, não uma convenção de que o revisor se tem de lembrar.
- A regra tem de ser **barata, local e de sinal alto**. Uma análise completa de fluxo
  de dados («chega um valor de inquilino a uma resposta sem âmbito?») é cara demais e
  frágil demais em Rust real, e um lint com falsos positivos ensina as pessoas a
  ignorá-lo. A única coisa inequívoca, pesquisável por grep e que é exactamente o
  contorno que nos interessa é um **`Scope::Global` literal** escrito no código de
  aplicação de um módulo.
- Tem de ficar **fail-closed** (ADR 0019): por omissão, um `Scope::Global` literal na
  camada `application`/`domain` de um módulo é **erro**. O opt-out tem de ser
  **explícito e auditável**, nunca silencioso.
- Não pode partir os módulos que já dão âmbito correctamente: o `accounts` deriva o
  âmbito do `&Ctx` e não nomeia nenhum `Scope::Global`, pelo que tem de passar
  intocado.

## Decisão

Acrescentar ao `seiva lint` uma fitness function **`scope-policy`** (a mesma
ferramenta que aplica o ADR 0003 / ADR 0030), a correr na CI como portão duro sobre
`examples/**` e sobre os `modules/**` de um projecto.

**O que inspecciona.** Para cada módulo, o lint lê o código dos crates das camadas
`application` e `domain` (as camadas que *escolhem* o âmbito; a camada `domain` nunca
deve nomear âmbito nenhum) e acusa qualquer uso **em código** do literal
`Scope::Global`:

1. **Um `Scope::Global` literal em código de aplicação/domínio é erro por omissão.**
   É esta a saída auditada entre inquilinos; escrevê-la no caso de uso de um módulo
   que detém inquilinos é o contorno de que o BOLA trata. Fail-closed: o caso não
   marcado não passa.
2. **O opt-out é um marcador auditável, não um tipo.** Uma leitura legitimamente
   entre inquilinos (administração, relatórios, manutenção, sementeira) mantém o
   `Scope::Global` pondo um comentário marcador `seiva:allow-global` na mesma linha ou
   na linha imediatamente acima, com uma razão — por exemplo
   `// seiva:allow-global — leitura de relatório entre inquilinos, só administração`.
   O conjunto dos sítios marcados **é** a lista de excepções a manter: é pesquisável
   por grep (`grep -rn 'seiva:allow-global'`), pelo que uma revisão de segurança
   consegue enumerar todos os acessos deliberados entre inquilinos do código só a
   partir dos marcadores.
3. **Comentários e doc-strings não contam.** A varredura ignora ocorrências em
   comentários `//` e em doc-strings (uma referência `///` a [`Scope::Global`] é
   documentação, não um contorno) — olha apenas para o código antes de qualquer `//`
   final. É uma heurística deliberada, não uma prova (ver Consequências).

**Relatório.** O erro nomeia o módulo, a camada, o ficheiro e a linha, e enuncia as
duas formas de o resolver — derivar o `Scope` de inquilino do `&Ctx` (o padrão do
`accounts`) ou acrescentar um marcador `seiva:allow-global` com uma razão — com a
mesma fasquia de ergonomia do lint de camadas (o estilo de diagnóstico do ADR 0003).

**Porquê uma varredura de literal e não o sistema de tipos.** O `Scope::Global` não
pode ser removido nem tornado `unsafe`: é a saída legítima que a gateway audita, e o
próprio `Ctx::scope()` devolve-o para um chamador sem inquilino ou anónimo. O caminho
residual «anónimo → `Scope::Global`» do `Ctx::scope()` **não** é fechado por este lint
(vive no `seiva-http`, não numa camada de módulo); é fechado na outra ponta — uma
leitura `#[model(tenant_scoped)]` aberta sob `Scope::Global` por um chamador sem
inquilino é recusada pelo DORM (`TenantScopeMissing`), pelo que **falha fechada na
gateway** em vez de vazar. O lint fecha o contorno do *autor do módulo*: um caso de uso
que detém inquilinos e escreve deliberadamente `Scope::Global` em vez de dar âmbito
pelo chamador.

## Consequências

- A maior lacuna estrutural de segurança — o contorno do âmbito de inquilino entregue
  à disciplina — passa a ser um portão de CI. Um módulo que passe um `Scope::Global`
  literal no seu caso de uso **reprova a compilação** a menos que o justifique com um
  marcador auditável, pelo que o sistema de honra é substituído por uma fitness
  function, coerente com a forma como o ADR 0003 aplica as camadas.
- O `examples/notes` é migrado para o padrão com âmbito de inquilino (derivar o `Scope`
  do `&Ctx` no servidor, como o `accounts` faz) e não nomeia nenhum `Scope::Global`; o
  `accounts` passa sem alterações. As demonstrações de inquilino único (`polls`,
  `shop/*`) mantêm o `Scope::Global` atrás de um marcador `seiva:allow-global` que as
  regista como código deliberado e só de demonstração, de inquilino único — uma
  excepção visível e seguida, em vez de uma omissão invisível, e o item de backlog para
  lhes dar âmbito de inquilino fica pesquisável por grep.
- A revisão de segurança ganha um inventário: cada `seiva:allow-global` é uma excepção
  justificada e revisível. Remover o marcador (ou omiti-lo num módulo novo) põe a
  compilação a vermelho.
- É uma **heurística, não uma prova**. Um módulo ainda podia contornar o isolamento sem
  nunca escrever `Scope::Global` (por exemplo, encaminhando um valor `Scope` que
  calculou globalmente). O lint apanha a forma literal, que é esmagadoramente a mais
  comum; é segurança estritamente aditiva sobre as zero verificações de hoje, e empurra
  os autores para derivar o âmbito do `&Ctx`, onde o caminho comum é seguro por
  construção.

## Alternativas consideradas

- **Análise estática completa de fluxo de dados** (seguir um valor de inquilino da
  carga até à resposta, ou um `Scope` da construção até à `transaction`). Recusada:
  cara demais e frágil demais em Rust real; os falsos positivos levariam a desligar o
  lint. A varredura do literal é barata, local e corre sobre informação que já está na
  linha.
- **Uma verificação de BOLA pelo `WireSchema`/descritor de facade** (classificar um DTO
  de resposta como portador de inquilino pelo nome dos campos e exigir que seja
  devolvido `Scoped<T>`). Explorada e recusada por agora como *primeiro* portão:
  precisa do descritor da facade e do `WireSchema` de cada DTO, a classificação por
  nome de campo é ela própria uma heurística, e não apanha o contorno que se vê na
  prática — um caso de uso a correr sob `Scope::Global`. A varredura do literal ataca
  esse contorno directamente e é muito mais barata; a verificação pelo descritor fica
  candidata a segundo portão, assente por cima.
- **Remover o `Scope::Global` / torná-lo `unsafe`.** Recusada: é a saída legítima e
  auditada entre inquilinos e o retorno obrigatório de um `Ctx::scope()` sem inquilino.
  O problema não é existir, é o seu uso *não marcado* num módulo que detém inquilinos —
  o que um lint com marcador resolve sem remover a saída.
- **Uma asserção em tempo de execução** (panic/`403` se uma transacção abrir
  `Scope::Global`). Recusada: não é fail-closed em tempo de compilação, dispara só no
  caminho executado (um caminho sem teste continua a contornar) e passa uma garantia de
  compilação para produção.
- **Deixar à revisão de código (o statu quo).** Recusada por ser a própria razão do
  ADR: a revisão é exactamente o sistema de honra, e o BOLA é o risco número um das
  APIs — merece um portão, não a memória de um revisor.
