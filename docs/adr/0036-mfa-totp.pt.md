# ADR 0036 — `seiva-auth-mfa`: segundo factor TOTP com backup codes e step-up

- Estado: Aceite (2026-12-16; construído em parte — ver «Estado da implementação»)
- Data: 2026-11-23
- Decisores: NgolaCloud
- Segue: ADR 0006 (identidade e autenticação), ADR 0015 (rate limit distribuído), ADR 0017 (hashing de palavra-passe plugável)

## Contexto

O Seiva autentica um chamador com **um** factor: um JWT verificado (ADR 0006) ou
uma palavra-passe através do fluxo de referência `authenticate_password` (ADR
0017). Um único factor significa que uma palavra-passe vazada ou obtida por
phishing é uma tomada de conta completa — o controlo que todo o comprador
empresarial, e todo o regime de conformidade, pede primeiro é um **segundo factor**.
O *driver*, o delonix-meet, constrói à mão a inscrição e a verificação TOTP; é
mecanismo horizontal puro (o RFC 6238 é o mesmo para qualquer produto) e pertence
ao framework.

O TOTP (uma one-time password baseada no tempo, o que uma app autenticadora mostra)
é o primeiro segundo-factor certo: sem custo de SMS nem exposição a SIM-swap, sem
dependência de hardware, funciona offline, e interopera com todas as apps
autenticadoras via um único provisioning URI `otpauth://`. Mas carrega arestas
afiadas que um framework tem de acertar uma vez, não deixar cada equipa
redescobrir.

As forças:

- **O segredo partilhado é uma credencial.** O segredo TOTP é tão sensível como uma
  palavra-passe — quem o detiver pode cunhar códigos válidos para sempre. Tem de
  estar **cifrado em repouso**, nunca registado, e nunca devolvido depois da
  inscrição.
- **O desvio de relógio é real, o replay é a ameaça.** Um verificador tem de aceitar
  uma pequena janela de time-steps adjacentes (os telefones derivam), mas um código
  é só one-time: o **mesmo** código não pode ser aceite duas vezes (de outro modo um
  atacante que espreite um código tem ~30 s). O último contador aceite tem de ser
  lembrado.
- **Os códigos são adivinháveis em escala.** Seis dígitos são uma adivinha em um
  milhão; sem um throttle um atacante simplesmente tenta. A verificação de MFA tem
  de ficar atrás do mesmo rate limit do login (ADR 0015).
- **Perder o telefone não pode trancar a conta.** A inscrição tem de cunhar
  **backup / recovery codes** — one-time, hasheados em repouso como as palavras-passe
  (ADR 0017) — para que um dispositivo perdido seja uma recuperação, não um ticket
  de suporte a caminho da eliminação da conta.
- **Algumas acções merecem um desafio fresco.** Manter uma sessão não é
  consentimento para apagar a org. O **step-up** redesafia o segundo factor para uma
  acção sensível mesmo dentro de uma sessão viva.

## Decisão

Adicionar um novo membro do workspace **`seiva-auth-mfa`** — sem camada de dados,
sem transporte, compondo com o `seiva-identity` e o `seiva-auth`.

- **Inscrição** — `begin_enrolment(subject)` sorteia um segredo TOTP aleatório
  (≥ 160 bits, `OsRng`) e devolve o **provisioning URI** de uma só vez
  (`otpauth://totp/{issuer}:{account}?secret=...&issuer=...`) para a app mostrar
  como QR. `confirm_enrolment(code)` exige um código válido antes de o factor ser
  armado (provando que o segredo foi guardado correctamente), e só então persiste o
  segredo **cifrado**.
- **Verificação** — `verify(subject, code, now)` computa o HMAC do RFC 6238 sobre o
  time-step actual e uma allowlist de ±N steps adjacentes (`skew_window`, default
  ±1), e **rejeita qualquer step igual ou abaixo do último contador aceite**
  (anti-replay). Um acerto avança o contador guardado.
- **`MfaSecretStore`** / **`BackupCodeStore`** (ports) — guardam o segredo cifrado,
  o último contador aceite, e os backup codes hasheados. O `seiva-testing` duplica-os;
  um adapter sobre DORM vive atrás da feature `dorm`.
- **Backup codes** — `issue_backup_codes(n)` devolve `n` códigos de alta entropia
  **uma vez** e guarda só os seus hashes (via os `PasswordHashers` do `seiva-auth`,
  reusando o ADR 0017). `redeem_backup_code(code)` é one-time: um código resgatado é
  marcado como gasto.
- **Step-up** — um `StepUpChallenge { subject, action, expires_at }` que o produto
  cunha antes de um método de facade sensível; `verify_step_up` consome-o com um TOTP
  fresco ou um backup code, devolvendo uma prova de curta duração que a rota verifica.
- **`MfaPolicy`** — por org: que rotas/acções exigem MFA, se é obrigatório em toda a
  org, a janela de skew, e o TTL do step-up. *Que* acções são sensíveis é política do
  produto; o mecanismo é do framework.

A verificação é HMAC barato; o throttle é o rate limiter do `seiva-http` indexado
pelo subject (ADR 0015). O crate não liga runtime e é zero-cost quando não usado.

## Alternativas consideradas

- **Códigos one-time por SMS / email.** Rejeitado como primeiro factor: o SMS
  carrega risco de SIM-swap e intercepção e um custo por mensagem; o email é tão
  fraco como a conta de email. O TOTP é offline, grátis, e resistente a replay em
  massa por phishing. (Um canal posterior pode implementar o mesmo port.)
- **Sem anti-replay, aceitar qualquer código na janela.** Rejeitado: um código
  espreitado por cima do ombro fica válido durante todo o step. Lembrar o último
  contador aceite é o que faz de uma one-time password de facto one-time.
- **Guardar o segredo TOTP em plaintext.** Rejeitado: uma fuga da base de dados
  deixaria um atacante cunhar códigos válidos indefinidamente — o segredo é uma
  credencial e está cifrado em repouso, como os hashes de palavra-passe ao seu lado.
- **Sem backup codes (reinscrever ao perder o dispositivo).** Rejeitado: um telefone
  perdido significaria um fluxo de suporte com prova de identidade ou a perda da
  conta. Recovery codes hasheados e one-time são a saída de emergência padrão, de
  autosserviço.
- **Pôr o TOTP dentro do `seiva-identity`.** Rejeitado: o MFA é uma capacidade
  distinta e opcional com os seus próprios stores e dependências (HMAC, QR). Um crate
  separado mantém o `seiva-identity` enxuto e deixa o MFA evoluir de forma
  independente, espelhando como o real-time (ADR 0031) se separou do `seiva-http`.

## Consequências

- **Performance.** A verificação é um punhado de computações **HMAC** sobre uma
  janela de steps minúscula — microssegundos, sem I/O além de uma leitura do store. O
  crate não liga runtime e é zero-cost para um serviço que não inscreve MFA.
- **Segurança.** O segredo TOTP está **cifrado em repouso** e nunca é devolvido
  depois da inscrição; o **anti-replay** (janela de skew + último contador aceite)
  faz de cada código verdadeiramente one-time; a verificação fica atrás do **rate
  limit** (ADR 0015) para que os códigos não sejam atacados por força bruta; os
  backup codes são **hasheados, one-time** (ADR 0017); e o **step-up** reprova o
  factor para acções sensíveis dentro de uma sessão viva — defesa em profundidade,
  fail-closed.
- **Resiliência.** Os **recovery codes** fazem de um dispositivo perdido um
  autosserviço, não um incidente de perda de conta; os stores de segredo/contador/backup
  são **ports**, por isso um só processo e uma implantação multi-pod partilham uma
  lógica com adapters diferentes; uma inscrição confirmar-antes-de-armar evita
  trancar um utilizador fora com um segredo mal guardado.
- O delonix-meet apaga o seu código TOTP feito à mão e guarda só a sua política —
  que acções exigem MFA, se as suas orgs o impõem — como configuração.
- O crate é o primeiro de uma família de factores de identidade: o factor
  passkey/WebAuthn (ADR 0037) compõe-se com ele (o TOTP é o fallback quando uma
  passkey não está disponível), atrás do mesmo `Principal` e da mesma costura de
  step-up.

## Estado da implementação (medido a 2026-12-16, a substituir a entrada de 2026-12-15)

**O núcleo do TOTP, o anti-reutilização, o segredo selado, os códigos de
recuperação, o step-up e o estrangulamento da verificação estão construídos; os
endpoints e um adaptador durável não.** O crate `crates/seiva-auth-mfa` é membro do workspace
com cinquenta testes. A entrada de 2026-12-15 dizia que nada estava
construído, e estava certa na altura.

Medido outra vez antes de escrever, pelos dois lados: `MfaPolicy`,
`MfaSecretStore`, `BackupCodeStore`, `verify_step_up` e `skew_window` deram
**zero**. Os sete ficheiros com `totp` são todos cadeias de exemplo do
`seiva-kms` — o `identity.totp` como *propósito* de um `Aad` — escritas a prever
este ADR e sem implementar nada dele. Esse propósito é agora o que o
`KeyRingSealer` usa.

### Construído

- **RFC 6238, verificado contra os vectores publicados.** O Apêndice B para
  SHA-1, SHA-256 e a variante de oito dígitos. Nenhuma primitiva criptográfica é
  escrita aqui: `hmac`, `sha1`/`sha2`, `data-encoding`, `subtle`, `getrandom`.
- **Anti-reutilização em dois sítios independentes** — o verificador salta
  qualquer contador igual ou abaixo do último aceite, e o `advance_counter` é uma
  actualização condicional que recusa andar para trás ou de lado. Cada um tem um
  teste dirigido só a ele, porque tirar qualquer um deles **deixava todos os
  testes ponta-a-ponta a passar**; é o que a defesa em profundidade faz a uma
  suite de testes, e é por isso que os dois testes existem.
- **Uma janela de desvio que alarga o que é aceite, não o que pode ser
  reutilizado.** Uma janela de ±2 passos não reabre dois códigos já ultrapassados,
  e a janela tem tecto de dez passos.
- **O segredo selado, com o selador a sério atrás da feature `kms`** — o chaveiro
  do `seiva-kms` ligado a `(organização, "identity.totp", sujeito)`, para um blob
  não poder ser movido entre linhas nem entre tenants. Sem a feature o único
  selador é o `NotSealed`, e nada no crate finge o contrário.
- **Confirmar antes de armar.** O `begin_enrolment` não guarda nada; o código que
  confirma o enrolamento gasta o seu próprio contador, por isso não pode depois
  ser reutilizado como login. Enrolar de novo é recusado em vez de substituir em
  silêncio um factor que funciona.
- **Códigos de recuperação de uso único** de um alfabeto ao estilo Crockford sem
  `i`, `l`, `o`, `u`, `0` nem `1`, guardados em digest pela costura `CodeHasher`,
  aceites seja como for que o utilizador os escreva (hífenes e maiúsculas
  normalizados), e mantidos depois de gastos — uma segunda tentativa num código
  gasto é o sinal de que uma lista vazou.
- **Step-up ligado à sua acção.** Uma prova cunhada para `avatar.change` não
  autoriza `organisation.delete`, e deixa de autorizar o que quer que seja quando
  caduca.
- **Três respostas públicas.** Ao cliente nunca se diz se um sujeito está
  enrolado, se um código estava malformado ou só errado, nem se um código de
  recuperação era desconhecido ou já gasto.
- **O estrangulamento da verificação (2026-12-17)**, que este ADR nomeou como a
  fatia seguinte e cuja razão disse sem rodeios: «um deployment que compusesse
  isto como está seria passível de força bruta». O
  `crates/seiva-auth-mfa/src/throttle.rs` gasta um orçamento por sujeito através
  do `RateLimitStore` do ADR 0015, para que um cluster guarde um orçamento e não
  um por réplica, e dezasseis testes em
  `crates/seiva-auth-mfa/tests/verification_throttle.rs` seguram-no.

  Cinco propriedades, cada uma a resposta a uma maneira de isto falhar em
  silêncio:
  - **Um código correcto é recusado assim que o orçamento acaba.** O teste
    asserta sobre o código *certo*, e não sobre um errado: um limitador que só
    recusa códigos errados não trava nada, porque uma corrida de adivinhação é
    feita de códigos errados até ao último.
  - **O orçamento gasta-se antes de o armazém do segredo ser lido**, o que só se
    observa do lado do armazém — por isso o armazém conta as suas leituras e o
    teste asserta que a tentativa recusada nunca lá chegou. Um estrangulamento
    posto depois da leitura deixa um atacante martelar a base de dados à borla e,
    pior, faz a *ordem* das recusas dizer se um sujeito está enrolado.
  - **Um sujeito não enrolado também é estrangulado**, pela mesma razão: senão a
    «mallory» responde para sempre enquanto a «ana» começa a recusar, e a
    diferença é a resposta a «esta conta existe aqui?».
  - **O TOTP e os códigos de recuperação têm orçamentos separados e chaves
    distintas** (`mfa:v1:totp:<sujeito>`, `mfa:v1:recovery:<sujeito>`). Um código
    de recuperação não caduca, por isso merece mais paciência e leva uma janela
    mais longa; e quem fica trancado fora do autenticador tem de poder recorrer a
    um código de recuperação, coisa que um balde partilhado lhe negaria.
  - **Um limitador inalcançável falha fechado por omissão**, invertendo a omissão
    documentada do próprio `RateLimitStore` — que falha *aberto* porque limitar
    taxa é amortecer abuso, e que nomeia auth/OTP como a excepção. Falhar aberto
    existe e tem de ser escrito: `OnStoreError::FailOpen`.

  Duas coisas que a medição decidiu, ambas visíveis na API e não num comentário:
  - **A composição diz se está estrangulada.** O `Mfa::new` fica depreciado por
    uma versão menor a favor de `Mfa::throttled` e `Mfa::unthrottled`, porque a
    composição passível de força bruta era a *omissão* — e uma omissão é
    invisível numa revisão. O factor sem estrangulamento continua legítimo (atrás
    de um gateway que já conta) e agora diz-se na linha que o constrói.
  - **O limitador é um parâmetro de tipo e não um `Arc<dyn …>`.** Todos os outros
    colaboradores do `Mfa` já o são, a chamada não é virtual, e um factor
    construído de peças concretas mantém os traits automáticos que as peças têm:
    embrulhá-lo custava ao `Mfa` o `UnwindSafe` para toda a gente, o que o
    `cargo semver-checks` acusa como quebra maior. O `seiva-ports` ganhou
    `impl RateLimitStore for Arc<T>` para que uma raiz de composição que *queira*
    um objecto de trait continue a passar um.

  Correram catorze sondas contra a fatia e treze matam pelo menos dois testes. A
  décima quarta não consegue: o `RateLimitDecision` é um enum alheio e
  `#[non_exhaustive]` com duas variantes, por isso o braço `_` obrigatório é
  inalcançável e nenhum teste a jusante pode construir uma terceira decisão para
  lá chegar. Pende para recusar, e fica isso registado aqui em vez de coberto por
  um teste que só pareceria um.

### Por construir

- **Sem endpoints.** Nada serve o enrolamento, a verificação ou o step-up por
  HTTP, e nenhum extractor do `seiva-http` verifica um `StepUpProof` numa rota.
- **O limite de tentativas não está ligado.** *(Fechado a 2026-12-17; ver
  «Construído» acima.)* O que falta é mais estreito e tem nome: não há **backend**
  — o único limitador na árvore é o duplo em memória, por isso a garantia
  *distribuída* continua a ser o adaptador Redis do ADR 0015 e não deste crate;
  uma verificação **bem sucedida** gasta uma tentativa como uma falhada, porque o
  porto é incrementar-e-expirar sem verbo de devolução e dar-lhe um é mudança de
  porto; e nada **tranca uma conta** nem diz a um operador que estão a adivinhar
  um sujeito — o orçamento recusa, não avisa.
- **Sem adaptador durável.** Os únicos armazéns são os duplos em memória atrás da
  feature `testing`.
- **Sem superfície de administração.** Nada lista quem está enrolado, quantos
  códigos lhe restam, nem deixa um operador desarmar o factor de alguém trancado
  fora.
- **Sem articulação com o WebAuthn.** O factor de passkey do ADR 0037 devia
  compor-se com este como alternativa; o `seiva-auth-webauthn` existe mas os dois
  não se encontram.
- **Sem imposição de MFA obrigatório.** O `MfaPolicy::is_mandatory` é legível e
  nada o lê: nenhuma rota recusa um chamador que não se enrolou.

O estado é **Aceite (2026-12-16; construído em parte — ver «Estado da
implementação»)**.
