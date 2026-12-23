# Perguntas frequentes

### O Seiva é uma web framework ou um ORM?

O Seiva é a **framework** — a camada de serviço, distribuição e domínio à volta de
uma fonte de dados. A fonte de dados por omissão do scaffold é o **sqlx**; o **DORM**
(o ORM da Delonix) é um produto experimental e independente, ligado apenas através da feature opcional `dorm`. O núcleo da
framework nunca depende do DORM.

### O que me dá o Seiva para além de routing e validação?

Uma camada de serviço fina pára em routing + validação + auto-OpenAPI (sem ORM, sem
migrações, sem sistema de auth, sem scaffolding, sem admin). O Seiva mantém a
experiência de programador de auto-OpenAPI + validação e acrescenta as baterias —
uma camada de dados, auth com JWT verificado e sessões, eventos e jobs duráveis,
mail, notificações, armazenamento de objectos, tempo real, scaffolding de
projecto/módulo, segurança por omissão — como um **binário único, compilado e sem
GC**. Vê [Seiva num relance](../getting-started/seiva-at-a-glance.md) e o
[panorama competitivo](../competitive-landscape.md).

### Um módulo tem de ser cinco crates?

Não. Cinco crates é o formato por omissão, porque assim é o compilador que impõe as
camadas. O `seiva module new <name> --shape lite` mantém as mesmas cinco camadas num
só crate e o `seiva lint` verifica a regra. O `seiva module reshape` converte nos dois
sentidos.

### Tenho de usar o DORM?

Não. A camada de application de cada módulo codifica contra *portas* só-de-traits.
Um módulo novo começa com adaptadores em memória e a camada de dados por omissão é o
sqlx ([persistir um módulo](../howto/persist-a-module.md)); podes assentar um
repositório sobre qualquer fonte de dados externa. O DORM é uma opção experimental de baterias
incluídas, não um aprisionamento.

### Porquê Rust, quando o Prisma acabou de sair *do* Rust?

O Prisma moveu o seu *cliente* para fora do Rust porque a **fronteira FFI
Rust↔JavaScript** era o estrangulamento — não o Rust em si. Um consumidor
Rust-nativo (DORM, Seiva) não tem tal fronteira: sem GC, sem FFI, segurança em tempo
de compilação até ao binário, implantação de binário único. Vê
[a camada de dados](../topics/data-layer/index.md).

### Existe uma consola de admin embutida?

Sim, como extensão por adesão: o `seiva ext add seiva-console-admin` monta-a em
`/admin`, e o `seiva module new <name> --admin` inscreve um módulo nela. A base não
serve `/admin`. Vê [o tutorial](../getting-started/shop/part-10-admin-console.md).

### O que funciona hoje vs o que está planeado?

O Seiva é pré-1.0: o que estas páginas descrevem está construído e testado, e a API
ainda pode mudar numa versão minor ([estabilidade](../stability.md)). Este site
acompanha o `main`, por isso parte dele espera pela próxima versão; o
[cheatsheet](../reference/cheatsheet.md) lista o que é mais recente do que a 0.4.0.
O que está decidido mas por construir está nos [ADRs](../internals/adrs.md) e no
[roadmap](../roadmap.md).

### Onde reporto problemas / contribuo?

Vê [Contribuir](../internals/contributing.md). Uma mudança de arquitectura aterra
primeiro num [ADR](../internals/adrs.md).

---

*Parte da [documentação do Seiva](../index.md).*
