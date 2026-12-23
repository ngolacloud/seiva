# Ondjango

A framework do Seiva escrita em [Ayize](https://github.com/angolardevops/ayize). Tem nome
próprio para não se confundir com o **Delonix Seiva**, que é o projecto em Rust: são dois
produtos com o mesmo desenho. *Ondjango*, em umbundu, é a casa redonda onde a comunidade se
reúne para conversar e decidir.

Serve duas coisas: ter este desenho em Ayize, e **medir se a Ayize está ao nível do Rust, do
Go e do Python** num serviço backend real, não em exemplos.

O contrato HTTP é o mesmo do Seiva. Por isso os tipos de erro continuam `urn:seiva:*` e a
extensão OpenAPI `x-seiva-requires`: um cliente do Seiva funciona sem mudar nada.

O juiz é o Seiva em Rust: os dois serviços recebem os mesmos pedidos e têm de responder o
mesmo.

## Veredicto (2026-12-23, Ayize 0.53.0 e `main` em `6b9197ca`)

| Pergunta | Resposta |
|---|---|
| Consegue exprimir a arquitectura do Seiva? | **Sim.** Cinco camadas, contrato único, outbox, coreografia por eventos |
| Dá as mesmas respostas que o Rust? | **Quase.** 43 de 52 verificações idênticas, incluindo o `openapi.json` (só muda o nome do serviço); 9 diferenças, todas declaradas |
| É correcta sob concorrência? | **Sim, no que se mediu.** 50 clientes, 300 unidades: exactamente 300 reservas e uma encomenda por chave, também com 8 núcleos no `main` |
| Tem o desempenho do Rust e do Go? | **Não.** Nas rotas com lógica, 8 a 23 vezes menos pedidos/s na 0.53.0, e 2 a 6 vezes no `main` |
| Tem o desempenho do Python? | **Na 0.53.0 não. No `main`, 0,6 a 1,4 vezes o Python**, conforme a rota e a ronda |
| Está pronta para produção? | **Ainda não.** Bloqueiam os erros numa tarefa dona de estado (lacuna 2) e o `ayize build` (lacuna 3); a fuga de memória (lacuna 1) está corrigida no `main` da Ayize, por lançar |

## O que está portado

| Pacote | Equivalente em Rust |
|---|---|
| `pkgs/ondjango_contract` | `seiva-contract`, `#[seiva::facade]`, `WireSchema` |
| `pkgs/ondjango_http` | `seiva-http` e `#[seiva::controller]`: autenticação, permissões, validação, RFC 9457, cabeçalhos de segurança |
| `pkgs/ondjango_openapi` | `seiva-openapi` |
| `pkgs/ondjango_store` | `seiva-ports` e `seiva-events`: unidade de trabalho, outbox, inbox, relay, dead letters |
| `shop/inventory_*`, `shop/orders_*` | `examples/shop/{inventory,orders}`, um pacote por camada |
| `apps/shop_api` | `apps/shop-api`, com o relay ligado |
| `lint.az` | a regra de camadas do `seiva lint`, escrita em Ayize |

**Não portado:** limitador de taxa, `/docs` e consola de administração, bases de dados
(o store é em memória), gRPC, métricas e traces, CLI, os módulos `catalog`, `payments` e
`notifications`, e os restantes crates.

## Correr

```sh
cd ayize/apps/shop_api && ayize run      # http://127.0.0.1:8090, token: shop-token
```

Todos os portões, a partir da raiz do repositório:

```sh
cargo build --release -p shop-api
RUST=target/release/shop-api ayize/check.sh
```

Sem `RUST`, o `check.sh` corre tudo menos a paridade, e di-lo. As diferenças aceites
estão em `parity/known.json`, cada uma com a razão. Uma diferença nova falha, e uma que
deixe de existir também, para a lista não envelhecer.

## Desenho: onde difere do Rust, e porquê

- **O estado vive numa só tarefa.** O `http.serve` dá a cada ligação uma tarefa com
  ambiente próprio, e pelos canais só passam dados. O store é dono do estado e não corre
  código dos módulos: um erro ali derrubaria o serviço. Um erro num caso de uso dá 500
  só a esse pedido.
- **A transacção é optimista.** Junta escritas e eventos e envia-os numa só mensagem, com
  a revisão de cada linha lida. O dono aplica tudo ou nada; em conflito, repete-se. Não há
  trinco que fique preso se a tarefa morrer.
- **Idempotência e inbox na mesma transacção que os dados.** Uma repetição não tem um
  segundo efeito.
- **O contrato é um valor.** Sem macros, o descritor escreve-se à mão. O serviço recusa
  arrancar se faltar ou sobrar um handler. Em Rust, isto é erro de compilação.

## Desempenho

Medido antes da correcção da lacuna 1.

Apple M5 Pro, 32 ligações keep-alive, 2 s por medição, um servidor de cada vez, com o
gerador de carga na mesma máquina. Pedidos por segundo, primeira e segunda ronda:

| Servidor | `health` | `available` (leitura) | `reserve` (escrita) | Memória no fim |
|---|---|---|---|---|
| Rust (Seiva) | 45 mil · 55 mil | 42 mil · 50 mil | 40 mil · 50 mil | 8 · 7 MB |
| Go (`net/http`) | 65 mil · 62 mil | 49 mil · 53 mil | 44 mil · 58 mil | 25 · 25 MB |
| Python (stdlib, threads) | 26 mil · 16 mil | 24 mil · 13 mil | 21 mil · 13 mil | 30 · 30 MB |
| Ayize 0.53.0 | 8 mil · 11 mil | 5,2 mil · 3,3 mil | 4,1 mil · 2,5 mil | 173 · 106 MB |
| Ayize `main`, `AYIZE_PROCS=8` | 26 mil · 40 mil | 17 mil · 18 mil | 12 mil · 10 mil | 609 · 234 MB |

Como ler:

- **São ordens de grandeza.** A máquina tinha outra carga (média de 6 a 9) e as rondas
  variam até 2 vezes. Entre elas mudou também o port, que passou a montar só o módulo
  pedido.
- **O gerador pode ser o tecto do Rust e do Go.** A distância real pode ser maior.
- **O Python é a stdlib com threads**, não FastAPI com uvicorn.
- **O servidor da Ayize não é o problema.** Um `http.serve` com resposta fixa deu 44 mil
  pedidos/s na 0.53.0. O custo está em interpretar o código do framework.
- **O AOT não foi medido.** O binário instalado não traz o backend nativo.

Repetir: `RUST=<shop-api sem limitador de taxa> bench/run.sh`.

## Lacunas da Ayize, por prioridade

Todas confirmadas a correr código. As marcadas com ● foram repetidas no `main`.

### Bloqueiam produção

1. ● **Closures num handler faziam a memória crescer sem parar.** *Corrigido no `main` da Ayize
   (`7f57bf16`, angolardevops/ayize#559); a 0.53.0 ainda tem a fuga.* Cada ligação é uma
   tarefa que acaba ao fim de 1000 pedidos, e os ciclos por recolher perdiam-se com ela. Em
   30 s, com 16 ligações e 8 threads, a memória subia de 99 para 707 MB; agora estabiliza
   entre 120 e 172 MB. Reprodução em `gaps/closure_cycle_leak.az`.
2. ● **Um erro não se contém sem perder a tarefa.** *Corrigido em 2026-12-23: a primeira versão
   dizia que não havia forma nenhuma de recuperar, e estava errada.* `let t = spawn f(x)` e
   `t.wait()` devolvem `Err` se `f` falhar, já na 0.53.0. Falta o mesmo dentro de uma tarefa:
   a que é dona do estado perde-o ao falhar, e uma biblioteca não consegue isolar uma closure
   do utilizador. O relay pode ser vigiado já com `t.wait()`. Há uma proposta, a AEP-0042
   (`task.guard`).
3. ● **`ayize build` esquece ficheiros.** Uma biblioteca com mais de um ficheiro corre com
   `ayize run`, mas o binário falha ao arrancar com `E0426`.

### Obrigam a contornar no desenho de bibliotecas

4. ● **`spawn` e `http.serve` só vêem funções do programa principal** (`E0575`, `E0531`).
   Um framework não pode ser dono do ciclo do servidor: cada aplicação repete três
   funções em `main.az`.
5. ● **Os tipos não atravessam módulos.** `x: mod.Tipo` e `mod.Tipo { … }` não são aceites
   (`impl mod.Contrato for T` e `mod.Variante(…)` vistos só na 0.53.0). Perdem-se as
   anotações onde mais interessam, nas fronteiras.
6. ● **`ayize check` só analisa um ficheiro.** Um nome inexistente num módulo importado, ou
   uma função que a stdlib não tem (`fs.nope`), só aparece a correr.
7. **`ayize test` não resolve dependências transitivas** a partir do `Ayize.toml`, ao
   contrário do `ayize run`. O `check.sh` contorna-o com `ayize update` em cada pacote.
8. **Sem macros, e `reflect` não dá os tipos dos campos.** Não se consegue derivar o
   esquema de um DTO; escreve-se à mão.

### Correcção e segurança

9. ● **`reflect("integer").name` devolve `"integer"`**: para uma string, dá o valor e não o
   tipo. Um descodificador que confie nisto aceita texto como número. Aqui usa-se
   `v == str(v)`, com teste.
10. ● **`json.parse` aceita chaves repetidas** e fica com a última. O Rust recusa.
11. **Sem inteiros acima de 64 bits com sinal.** Os ids de 128 bits andam em texto, e uma
    quantidade acima de `i64::MAX` é recusada.
12. **O 500 do `http.serve` é texto fixo**, sem gancho para RFC 9457, e um corpo vazio leva
    sempre `Content-Type`.

### Ergonomia e documentação

13. ● **O traceback culpa o ficheiro errado:** um erro num módulo importado aparece com o
    nome e o texto do programa principal.
14. **`list` é palavra reservada** e não pode dar nome a um método; o erro não o diz.
15. **`<` não funciona entre strings**, embora `sort()` as ordene.
16. ● **Uma função num campo não se chama directamente:** `(s.f)(x)` dá `E0542`.
17. **A documentação diverge do código:** `uuid.v7` e `json.to_string` dizem devolver
    `Result` e devolvem string.

## O que a Ayize já faz bem

- `http.serve` rápido, com isolamento de erros por pedido e paragem limpa por sinal.
- Canais baratos: cerca de 5 µs por ida e volta entre tarefas.
- Contratos estruturais, `Result` com `?`, e erros com código e causa.
- Um binário único de 13 MB, que arranca em cerca de 50 ms.
- `check`, `fmt`, `lint` e `test` incluídos, sem instalar mais nada.

## A seguir

1. Lançar a correcção da lacuna 1, resolver a 2 e a 3 na Ayize, e repetir o `check.sh` e o `bench/run.sh`.
2. Adaptador PostgreSQL do store, com o commit numa única transacção da base de dados.
3. Limitador de taxa, que o Rust liga por omissão.
4. Medir com o AOT.
