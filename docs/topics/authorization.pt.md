# Autorização ao nível do objecto

A autenticação diz *quem* é quem chama (um `Principal` verificado); a autorização diz
*o que ele pode fazer*. O Seiva tem duas camadas, e empurra a difícil para tempo de
compilação.

## Ao nível da função: `#[requires]`

Cada método de fachada declara a permissão que quem chama tem de deter:

```rust
#[requires("notes.create")]
async fn create(&self, cmd: CreateRecord) -> Result<RecordDto, RecordError>;
```

O `seiva::http::permission_guard` lê isso do descritor em tempo de execução e
impõe-no antes de o handler correr: quem se autenticou mas não
tem `notes.create` recebe `403`, e quem não apresentou credencial recebe `401`. Isto
é OWASP API5 (autorização quebrada ao nível da função), fechada por construção — a
permissão viaja com o contrato, não uma lista de middleware escrita à mão.

### Quando a permissão depende da organização

Uma pessoa pode ter um papel diferente em cada organização. Para uma fachada sob um pai, como
`path = "orgs/{org}/channels"`, diz quem ela é ali:

```rust
#[async_trait]
impl ScopedAuthorizer for Memberships {
    async fn principal_in(&self, who: &Principal, parents: &Parents) -> PortResult<Option<Principal>> {
        let Some(org) = parents.get("org") else { return Ok(None) };
        let role = self.permissions_of(&who.subject, org).await?;
        Ok(role.map(|permissions| Principal::in_tenant(&who.subject, org, permissions)))
    }
}
// in the composition root, after the modules are merged
let modules = ScopedAccess::new(Arc::new(Memberships { pool })).protect(modules);
```

`None` responde `404`, e um membro sem a permissão recebe `403`. O serviço recebe um `Ctx` dessa
organização. Cobre só o HTTP, e não as [ferramentas de agentes](agent-tools.md) (ADR 0066).

## Ao nível do objecto: `Scoped<T>` (BOLA)

A permissão ao nível da função não chega: quem tem autorização para ler *uma* nota
continua a não dever ler a nota *de outra pessoa*. Isso é OWASP API1 (Broken Object
Level Authorization), a falha de API mais comum. O `Scoped<T>` do Seiva torna-a uma
preocupação **fail-closed em tempo de compilação** (ADR 0005): um valor que cruza a
fronteira é envolvido de modo a que lê-lo *exija* provar que o âmbito de quem chama
(tenant/dono) corresponde. O código que esquece a verificação não compila, em vez de
servir silenciosamente os dados de outro tenant.

```rust
// The row carries its own tenant; the only way to the value is to prove ownership.
// Another tenant's row is a 403 Problem, never a silent leak.
let note: Note = Scoped::new(row.tenant_id, row.note).owned_by(ctx.principal())?;
```

## Isolamento de tenant, de ponta a ponta

- **O tenant vem de quem chama, não do corpo.** Um método de fachada que receba
  `ctx: &Ctx` lê-o com `ctx.scope()`, que é `None` quando o token não nomeia um tenant.
  A macro fornece o `Ctx` a partir do pedido; não faz parte do contrato de fio.
- **Cada transacção nomeia o seu âmbito:** `uow.transaction(scope, || async { … })`. O
  `seiva lint` recusa um `Scope::Global` literal sem um comentário revisto
  `// seiva:allow-global`.
- **As tuas consultas filtram por tenant.** A camada sqlx não acrescenta filtro nenhum
  por ti. Escreve o `WHERE tenant_id = $1`, e usa a segurança ao nível da linha do
  Postgres como segunda linha: o `seiva::persistence::sqlx::rls` liga o âmbito à transacção, por
  isso uma consulta que esqueça o filtro devolve zero linhas (ADR 0044).

O `Scoped<T>` protege um valor depois de carregado; o filtro e a segurança ao nível da
linha protegem as listas.

## Relacionado

- [Autenticação](authentication.md) · [Segurança](security.md)
- [ADR 0005 — BOLA](../adr/0005-object-level-authorization-bola.md) · [ADR 0006 — Identidade](../adr/0006-identity-and-authentication.md)
- [ADR 0029 — a regra do lint](../adr/0029-bola-lint-fitness-function.md) · [ADR 0044 — Segurança ao nível da linha](../adr/0044-native-rls.md)

---

*Parte da [documentação do Seiva](../index.md).*
