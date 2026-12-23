# Como adicionar um módulo

```console
$ seiva module new billing
```

É esta a receita toda. Ela:

1. gera `modules/billing/` como os cinco crates de camada (facade, domain,
   application, infrastructure, interface);
2. regista-os no `Cargo.toml` do workspace, no `seiva.toml` e no esquema do
   projecto (um bloco `namespace billing` com um modelo inicial);
3. **liga automaticamente** o módulo à raiz de composição — adiciona as
   dependências de interface/infraestrutura ao `apps/<name>-api/Cargo.toml` e
   funde o seu router no `main.rs` (nas âncoras geridas).

Assim as rotas do módulo aparecem de imediato — confirma com `seiva routes`.

Para um módulo pequeno, mantém as mesmas cinco camadas num só crate:

```console
$ seiva module new billing --shape lite
$ seiva module reshape billing --to layered --dry-run   # later, when it outgrows one crate
```

Os seus ficheiros são `modules/billing/src/facade.rs`, `domain.rs` e assim por diante, e o
`seiva lint` verifica a regra de camadas que o compilador verifica entre crates.

## Depois

- Edita `modules/billing/facade/src/lib.rs` para dar forma ao contrato (métodos,
  DTOs, `#[requires(...)]`). Ver [Fachadas](../topics/transport/facades.md).
- Acrescenta uma operação através de todas as camadas de uma vez:

  ```console
  $ seiva generate operation billing archive
  ```

- O repositório começa em memória. Para guardar os dados, escreve uma migração com
  `seiva db dev <name>`, aplica-a com `seiva db migrate`, e escreve o adaptador:
  [persistir um módulo em Postgres](persist-a-module.md).

## Relacionado

- [Migrações](../topics/data-layer/migrations.md) · [Tutorial parte 1](../getting-started/shop/part-1-the-modular-monolith.md)

---

*Parte da [documentação do Seiva](../index.md).*
