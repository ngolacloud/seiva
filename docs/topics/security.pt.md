# Segurança

A postura do Seiva é **segura por omissão** — mapeada sobre o OWASP **API Security
Top 10 (2023)**, a checklist certa para um framework API-first. A segurança é imposta
por construção (o sistema de tipos e a pilha de camadas), não deixada a cada equipa.

## Segura por omissão

Todo o serviço construído sobre `router_with_modules` ganha, sem configuração:

- **Autenticação por negação por omissão** à frente de todas as rotas (ver
  [Autenticação](authentication.md)) — o controlo mais importante, não feito à mão.
- **Autorização ao nível da função** — o `#[requires("…")]` de cada método de fachada
  é imposto pelo `permission_guard` a partir do descritor (OWASP API5).
- **Autorização ao nível do objecto** — o `Scoped<T>` torna o acesso entre
  tenants/entre donos uma preocupação de **tempo de compilação**, fail-closed por
  tipo (OWASP API1 / BOLA; ver [Autorização](authorization.md) e
  [ADR 0005](../adr/0005-object-level-authorization-bola.md)).
- **Cabeçalhos de resposta seguros** em *todas* as respostas — incluindo as
  curto-circuitadas (um `429`, um `401`, um preflight CORS), porque a camada de
  cabeçalhos é a mais externa.
- **Um limitador de taxa** (300 pedidos por minuto por cliente) e CORS opcional (mesma
  origem a menos que adiciones origens).
- **Um limite às credenciais recusadas** — cada uma é um `WARN` no log e conta para o seu
  endereço. Depois de tantas quantas o limite de taxa permite, esse endereço recebe um `429`
  e as suas credenciais não são verificadas até a janela acabar.
- **Limites de tempo e tamanho** — 30 s até a resposta começar (`408`), 75 s para o
  cabeçalho do pedido, 1 MiB de corpo (`413`).
- **Um `request-id` de correlação** em cada pedido/resposta.
- **Entrada validada** → RFC 9457 `422` (ver [Validação](validation.md)), incluindo
  campos que o DTO não declara.
- **Só se lê como JSON o que é JSON** — uma escrita com corpo cujo `Content-Type` não seja JSON, ou
  falte, recebe um `415`. Um navegador pode enviá-las a partir de outro site sem preflight CORS.
  Não é uma defesa completa contra CSRF, e uma escrita sem corpo não é verificada: se guardas uma
  credencial num cookie, põe-lhe também `SameSite`.
- **Protecção contra inventário impróprio (API9)** — o `/openapi.json` lista *todas*
  as fachadas montadas via descoberta em tempo de ligação, pelo que a superfície
  documentada corresponde à real.

## A ordem das camadas importa

Mais externa primeiro: `request_id` → `security_headers` → `authn` → limite de taxa →
CORS → limite de tempo → limite de tamanho de corpo → rota. Os cabeçalhos e o request-id ficam **fora**
do authn para que um `401` ainda os carregue; o authn fica **fora** das rotas para
que corra antes da guarda de cada rota. O limitador precisa do tenant que o authn
encontra, por isso é o próprio authn que conta as credenciais que recusa. E os módulos são fundidos **antes** da
camada (`router_with_modules`) — caso contrário as rotas de módulo escapariam a tudo
o acima. Ver [Middleware e camadas](transport/middleware-layers.md).

## OWASP API Security Top 10 (2023) — postura

| | Controlo no Seiva |
| --- | --- |
| API1 Broken Object Level Auth | `Scoped<T>`, fail-closed por tipo |
| API2 Broken Authentication | `seiva::identity`, JWT/OIDC verificado, negação por omissão, um limite às credenciais recusadas; para palavras-passe, a `PasswordPolicy` e um login que não diz que contas existem |
| API3 Broken Object Property Level Auth | DTOs são tipos de fio explícitos; um campo não declarado é recusado com `422` |
| API4 Unrestricted Resource Consumption | limite de taxa, limites de tempo e de corpo, todos ligados por omissão |
| API5 Broken Function Level Auth | `#[requires]` + `permission_guard` |
| API7 SSRF | o `seiva::egress` verifica cada chamada de saída que faças passar por ele |
| API8 Security Misconfiguration | cabeçalhos seguros sempre ligados; guarda de produção AppEnv, em vigor quando o `APP_ENV` não está definido; o contrato não é público em produção |
| API9 Improper Inventory | `/openapi.json` a partir da descoberta de fachadas em tempo de ligação |

## Ajustá-la pelo ambiente

O `config.security` traz a postura, lida do ambiente: as origens permitidas, o limite de
taxa, o proxy de confiança, os docs públicos e o limite de tempo dos pedidos. Atrás de um
proxy inverso, define `SEIVA_TRUST_FORWARDED_FOR=true`, ou todos os clientes partilham o
limite de taxa do proxy. Os nomes e os valores por omissão estão na
[referência de definições](../reference/settings.md).

O limitador conta por processo. Para partilhar um só limite entre réplicas, constrói
o router com `router_with_modules_distributed` sobre o armazém do
`seiva::ratelimit` (feature `ratelimit-redis`). As credenciais recusadas passam a contar-se
também lá. O bloqueio do login tem a mesma escolha:
[Palavras-passe](authentication.md#palavras-passe).

## Para além do pedido

- **Chamadas de saída** — um URL escrito por um utilizador pode apontar para a tua própria
  rede. Chama-o pelo cliente guardado: [HTTP de saída e webhooks](outbound-http.md).
- **Segredos guardados** — o `seiva::kms` cifra-os com chaves detidas pelo Vault, por um KMS
  de cloud ou por um ficheiro local (ADR 0049).
- **Serviço a serviço** — TLS mútuo, feature `mtls` do `seiva::server` (ADR 0047).
- **Auditoria** — o `SqlxAuditSink` acrescenta quem mudou o quê; o `SqlxChainedAuditSink` faz também
  com que uma adulteração se note (ADR 0043).

Corre a checklist antes de qualquer PR que toque em `seiva::http`, `seiva::auth`,
`seiva::webhooks` ou o portão de segurança da CI — ver a skill `seiva-security-review`.

## Relacionado

- [Autenticação](authentication.md) · [Autorização](authorization.md)
- [ADR 0005 — BOLA](../adr/0005-object-level-authorization-bola.md) ·
  [ADR 0006 — Identidade](../adr/0006-identity-and-authentication.md)

---

*Parte da [documentação do Seiva](../index.md).*
