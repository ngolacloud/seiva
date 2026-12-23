# ADR 0059 — Um token de desenvolvimento: o `seiva start` confia numa chave deste checkout, e o servidor nunca fica a saber que existe um modo de desenvolvimento

- Estado: Aceite (2026-12-23; construído — ver «Estado da implementação»)
- Data: 2026-12-23
- Decisores: NgolaCloud
- Segue: ADR 0006 (identidade e autenticação), ADR 0019 (autorização que falha fechada)

## Contexto

Cada rota que uma fachada guarda nega por omissão, e um módulo gerado guarda todas as suas
rotas. Está certo em produção e é um muro no primeiro dia: um projecto novo compila,
arranca, e responde `401` a tudo o que o seu autor lhe pede. Para ver um `200` era preciso
correr um fornecedor de identidade, ou retirar a guarda acabada de receber.

Outras frameworks resolvem isto gerando registo e login. O Seiva não é dono de
utilizadores: a identidade vem de um fornecedor OIDC (ADR 0006), por isso não há login a
gerar.

As forças:

- Um programador tem de conseguir chamar uma rota guardada nos primeiros minutos, como um
  chamador com algumas permissões ou com nenhuma.
- Nada do que facilita isto pode ser alcançável em produção. Um interruptor de
  desenvolvimento num servidor está a uma variável de ambiente errada de um serviço aberto.
- O caminho exercitado em desenvolvimento deve ser o verdadeiro: assinatura, emissor,
  audiência, validade, claim das permissões.

## Decisão

**O `seiva start` configura o servidor, pelas variáveis `SEIVA_OIDC_*` de sempre, para
confiar numa chave ES256 gerada para este checkout, e o `seiva token` imprime um token
assinado com ela. O servidor não tem código para isto.**

1. **A chave pertence ao checkout.** É aleatória, criada no primeiro uso, guardada em
   `target/seiva/dev-key.pem` e legível só pelo dono. O `target/` já fica fora do git e fora
   da imagem de todos os projectos, por isso nenhum ficheiro de um projecto existente muda.
2. **O `seiva start` entrega a metade pública,** como ficheiro de chaves, com um emissor e
   uma audiência próprios.
3. **Um fornecedor configurado ganha, por inteiro.** Se houver alguma variável
   `SEIVA_OIDC_*` definida, o `seiva start` não acrescenta nada e o `seiva token` recusa.
   Meia configuração de um fornecedor continua a fazer o arranque falhar, como deve.
4. **O `seiva token` imprime só o token na saída padrão,** por isso cabe em `$(...)`. Dura 8
   horas. Por omissão tem todas as permissões que as rotas do projecto exigem, lidas do
   contrato; o `--permission`, o `--tenant` e o `--subject` restringem o chamador.

## Alternativas consideradas

- **Um modo de desenvolvimento no servidor** (`APP_ENV=development` admite todos, ou um
  token fixo admite). O mais simples de construir, e o que acaba em incidente: o `APP_ENV`
  vale desenvolvimento por omissão, por isso uma instalação que o esquecesse ficaria aberta.
- **Uma chave ou um token fixos no andaime.** Todos os projectos Seiva do mundo confiariam
  no mesmo segredo, e ele estaria no git.
- **Gerar utilizadores, registo e login.** Responde a outra pergunta, «como entram os meus
  utilizadores», e faria do Seiva dono de credenciais, contra a ADR 0006.
- **Documentar um fornecedor de identidade local num contentor.** Correcto e pesado: um
  serviço, um realm e um cliente para configurar antes do primeiro `200`. Continua
  disponível, porque um fornecedor configurado ganha.

## Consequências

- A primeira chamada funciona com
  `curl -H "Authorization: Bearer $(seiva token)" http://127.0.0.1:8080/v1/orders`, e um
  `403` pode ser visto de propósito com `--permission`.
- Um serviço instalado não aceita estes tokens: só o `seiva start` nomeia a chave, e uma
  imagem não contém nem a chave nem o CLI.
- Quem conseguir ler o `target/` do programador consegue assinar para o servidor local
  dele. É a confiança que a árvore de código já tem.
- O `cargo clean` apaga a chave. O `seiva start` seguinte cria outra, e um servidor que já
  estivesse a correr recusa os tokens novos até reiniciar.
- O CLI passa a ligar o `seiva-identity`, e com ele o AWS-LC, uma biblioteca em C que
  acrescenta cerca de um minuto ao `cargo install seiva-cli`. Todos os projectos gerados já
  a compilam, por isso não exige nenhuma ferramenta que falte ao programador.
- Um composition root que não construa a sua autenticação com o `auth_from_config` ignora as
  variáveis, e aí o `seiva token` não ajuda.

## Estado da implementação (2026-12-23)

**Construído.** Em `crates/seiva-cli/src/dev_token.rs`. Os seus testes verificam um token com o
próprio verificador do servidor, que outro projecto o recusa, e as permissões do ficheiro da
chave; o `crates/seiva-cli/tests/runtime.rs` verifica a entrega através do binário real, com
e sem fornecedor configurado. Medido num projecto gerado: `201` e `200` com o token, `403`
sem a permissão, `401` quando adulterado, e `401` do mesmo binário corrido sem o `seiva
start`.
