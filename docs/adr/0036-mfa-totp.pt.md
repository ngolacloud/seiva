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
recuperação, o step-up e o orçamento de tentativas estão construídos; os
endpoints e um adaptador durável não.** O crate `crates/seiva-auth-mfa` é membro
do workspace com noventa e dois testes. A entrada de 2026-12-15 dizia que nada
estava construído, e estava certa na altura; a primeira entrada de 2026-12-16
dizia que faltava o limite de tentativas, e esteve certa até à fatia abaixo.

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
- **Quatro respostas públicas.** Ao cliente nunca se diz se um sujeito está
  enrolado, se um código estava malformado ou só errado, nem se um código de
  recuperação era desconhecido ou já gasto. O `too_many_attempts` responde-se
  sem rodeios, porque o orçamento gasta-se antes de o segredo ser lido: um
  sujeito não enrolado chega lá exactamente na mesma tentativa e não aprende
  nada com a resposta.
- **O orçamento de tentativas, à frente dos quatro pontos que aceitam código.**
  Vive neste crate, por cima do porto do ADR 0015, e não como middleware do
  `seiva-http`: a Decisão diz que a verificação fica atrás do limitador *com
  chave no sujeito*, e um middleware tem chave no cliente. Um atacante espalhado
  por mil endereços passaria intocado por um middleware por cliente, e qualquer
  chamador que não seja um pedido HTTP escaparia por completo.
  O `Mfa::with_throttle` põe o `RateLimitStore` do ADR 0015 antes do
  `confirm_enrolment`, do `verify`, do `verify_step_up` e do
  `redeem_backup_code`, com **um orçamento separado por propósito**: esgotar o
  contador da entrada deixa os códigos de recuperação utilizáveis, que é o
  trancamento que um contador único cria — martela-se o endpoint do TOTP até o
  orçamento partilhado acabar e o código de recuperação legítimo do dono é
  recusado ao lado das tentativas do atacante. A chave é
  `mfa:{namespace}:{purpose}:{subject}`, com o namespace vindo da raiz de
  composição porque o `Mfa` não carrega escopo; o sujeito fica em último para
  que um sujeito com dois pontos não possa colidir. A verificação corre **antes**
  da leitura do segredo, por isso um sujeito enrolado e um não enrolado são
  recusados ao fim do mesmo trabalho e com as mesmas palavras. Um limitador
  inalcançável **falha fechado** — a documentação do próprio porto nomeia a
  autenticação e o OTP como o caso para isso, e uma verificação que ninguém pôde
  estrangular não acontece. Conta tentativas e não falhas, porque o porto não
  oferece espreitar nem devolver; os valores por omissão (dez por cinco minutos
  para códigos, cinco por hora para recuperação) estão portanto dimensionados
  para um humano que se engana a escrever, e ainda assim põem uma varredura
  completa de seis dígitos a cerca de um ano de distância.
- **A composição diz a sua própria escolha (2026-12-17).** O `Mfa::throttled` e o
  `Mfa::unthrottled` são as duas maneiras de montar o factor, e o `Mfa::new` fica
  depreciado por uma versão menor a favor deles. O estrangulamento continua a não
  ser *obrigatório* — isso é quebra e é decisão do dono, abaixo — mas a composição
  passível de força bruta deixou de ser a **omissão**, e é essa distinção que um
  revisor consegue usar: a documentação do próprio `with_throttle` tinha de pedir
  ao leitor que o «tratasse como obrigatório», e um pedido é invisível num diff
  enquanto uma palavra no construtor não é. Está provado que o `throttled` arma
  exactamente o que o builder arma, namespace incluído, para que a segunda
  maneira de atar um limitador não derive da primeira; que o `unthrottled` não
  conta nada; e a grafia depreciada é exercitada de propósito, porque uma
  promessa que nada exercita parte em silêncio — e porque armar lá um
  estrangulamento em silêncio mudaria o comportamento sob uma mensagem que só
  fala de mudar o nome.

- **O lado do operador (2026-12-17).** Um segundo factor cria uma maneira nova de
  perder a conta, e quem pode tirar o factor é o caminho mais curto de um
  atacante: o ataque é executado pelo balcão de apoio, a pedido. Por isso o
  `crates/seiva-auth-mfa/src/admin.rs` existe para tornar esse caminho **estreito
  e registado** em vez de cómodo.
  - **O `Mfa::factor_status`** responde à pergunta com que o apoio liga de facto —
    há factor, desde quando, quantos códigos de recuperação restam e quantos foram
    emitidos — e não leva segredo selado, nem contador de reutilização, nem hash
    de código. Um ecrã que os pode mostrar é um ecrã que os pode vazar, e nenhum
    dos três responde à pergunta. Um sujeito sem factor recebe uma *resposta* e
    não uma recusa: uma recusa lê-se como ferramenta de administração avariada e
    manda o operador caçar um defeito em vez de ler «não está enrolado».
  - **O `Mfa::disarm_as` exige um `StepUpProof`, não um operador autenticado.** A
    prova tem de nomear a acção `mfa.disarm`, estar dentro da janela e ter o
    **actor** como sujeito. O caso que importa: um operador com a prova da
    *vítima* não a pode desarmar com ela — senão a prova é um portador para quem a
    tiver. O `actor == subject` passa, porque o dono a dar step-up para tirar o seu
    próprio factor é a mesma pessoa a provar a mesma coisa, e recusá-lo empurrava
    cada telemóvel novo para o balcão de apoio. Não há maneira de cunhar uma prova
    sem apresentar um código vivo, pelo que um operador sem segundo factor próprio
    não desarma ninguém — é deliberado, e é a razão pela qual um deployment tem de
    enrolar primeiro o seu apoio.
  - **Todo o desarmar devolve um `DisarmRecord`, mesmo o que não mudou nada.**
    Desarmar um sujeito que nunca esteve enrolado diz `was_enrolled: false`: um
    operador a quem se diz «feito» sobre uma conta que não tem o factor deixa de
    procurar a conta que o tem. O registo é *devolvido* e não escrito, porque este
    crate não tem sumidouro de auditoria e inventar um punha um segundo rasto ao
    lado do do ADR 0019. Uma razão vazia ou só com espaços é recusada — uma
    entrada que diz quem e quando mas não porquê é uma entrada sobre a qual
    ninguém age — e o registo conta os códigos de recuperação por gastar que
    limpou, porque um desarmar que os deixasse para trás deixava uma segunda porta
    aberta numa conta a cujo dono se disse que o factor estava desligado.
  - **O directório é porto próprio e não tem página sem tecto.** O
    `EnrolmentDirectory` é separado do `MfaSecretStore` pela mesma razão que a
    fila de mortos do ADR 0034 é separada da fila de trabalhos: um backend que
    guarda segredos não é obrigado a saber enumerá-los. Pagina por **cursor** (o
    último sujeito da página anterior) e não por deslocamento, porque um
    deslocamento mostra a mesma pessoa duas vezes assim que alguém se enrola acima
    dela; o `count` tem tecto de 200 e pedir nenhum dá 50, não tudo.

  Catorze sondas, as catorze a matar pelo menos dois testes. Duas exigiram
  reforçar primeiro os fixtures: verificar a prova contra o sujeito em vez do
  actor não matava nada enquanto nenhum teste cunhasse a prova de um *terceiro*, e
  o tecto da página não matava nada enquanto o fixture tivesse cinco sujeitos —
  cinco são cinco, haja ou não tecto, pelo que o directório desse teste passa a
  ter mais do que o tecto.

- **O enrolamento obrigatório, finalmente lido (2026-12-17).** O
  `MfaPolicy::mandatory` era legível e não lido, que é o pior estado para uma
  bandeira de política: um operador que a punha acreditava que a organização
  ficava protegida, e a única coisa que mudava era um booleano numa struct. O
  `Mfa::admit(subject, action)` lê-o.
  - **A armadilha à volta da qual foi construído:** uma política obrigatória que
    fecha também o enrolamento é uma política que ninguém consegue cumprir. O
    portão ingénuo — «é obrigatório, este sujeito não tem factor, logo recusa» —
    tranca todos os utilizadores existentes fora do único fluxo que os deixaria
    cumprir, no dia em que a bandeira é ligada. Por isso o portão é informado do
    *que* está a ser tentado, e as `ENROLMENT_ACTIONS` ficam abertas a quem não
    tem factor. **Sair está nessa lista**: quem não pode cumprir nem sair tem uma
    sessão que é uma ratoeira.
  - **A lista casa exactamente, nunca por prefixo.** Uma regra de prefixo
    transforma a lista branca num wildcard que cresce por acidente — o
    `mfa.enrol.begin.export_secret` passava por lá — por isso os quase-acertos
    estão testados, e o próprio comprimento da lista é assertado: alargar o que um
    chamador não enrolado pode fazer pertence a este ADR e não a um patch.
  - **A decisão segue o armazém e não uma cache.** Um factor que um operador tira
    às dez deixa de admitir o dono no pedido seguinte, e o dono pode voltar a
    enrolar-se em vez de ficar encalhado. O `Admission` é `#[must_use]`, porque
    uma decisão que o chamador deita fora é um portão que não é portão.
  - **O `mfa_enrolment_required` é resposta própria**, e não `invalid_code`: um
    cliente que leia «enrola-te primeiro» como falha de login mostra ao
    utilizador um erro que login nenhum resolve, e ele reescreve a palavra-passe
    para sempre.

  Dez sondas, as dez a matar entre dois e cinco testes.

- **A costura que o factor de passkey atravessa (2026-12-17).** O factor do ADR
  0037 e este não se encontravam, e não por esquecimento: o `seiva-auth-webauthn`
  está **fora do workspace** (o `webauthn-rs` pede Rust 1.89, acima do MSRV do
  workspace, e é MPL-2.0), por isso este crate não pode depender dele. A
  dependência só pode correr no outro sentido — passkeys → aqui —, o que obriga o
  vocabulário a viver aqui, no `factor.rs`, e o outro lado a implementá-lo.
  - **O `StepUpProof` passa a dizer que factor o emitiu.** `FactorKind::{Totp,
    Passkey}`, lido pelo `StepUpProof::factor`. Seis dígitos lidos de um ecrã e
    uma chave presa a uma origem não dão a mesma garantia, e uma prova que não os
    distingue deixa a linha de auditoria de um código phishado igual à de uma
    chave de hardware. O `is_phishing_resistant` nomeia a diferença, para uma rota
    poder pôr um tecto mais baixo ao código do que à passkey.
  - **O `StepUpChallenge::satisfied_by(verified, now)`** transforma uma cerimónia
    terminada na mesma prova que um código daria. Verifica três coisas e não a
    cerimónia, que é assunto do outro lado: o desafio não expirou; o factor nomeia
    **este** sujeito do desafio; e o utilizador foi *verificado*, não apenas
    estava presente. A prova do sujeito é o ponto todo — uma asserção
    correctamente assinada de outra pessoa satisfaria, sem ela, o desafio deste
    sujeito. A expiração lê-se **primeiro**, como o `verify_step_up` a lê, para um
    desafio velho não virar uma forma de perguntar se a chave de um dado sujeito
    teria servido.
  - **Não existe `VerifiedElsewhere::totp`.** Um step-up por TOTP passa pelo
    `verify_step_up`, que gasta o orçamento de step-up e confere um código; um
    construtor de `Totp` no caminho externo seria uma forma de emitir essa mesma
    prova sem nenhum dos dois. O tipo oferece um construtor, o `passkey`.
  - **O `Mfa::admit_across`** responde à pergunta da política obrigatória
    atravessando factores. Sem ele, no dia em que uma organização liga a bandeira,
    todo o utilizador de passkey é mandado enrolar um factor mais fraco de que não
    precisa, porque o `admit` lê o armazém deste crate e não encontra nada. O
    factor deste crate lê-se primeiro — o armazém já está aberto — e a travessia
    pára no primeiro factor armado.
  - **Um directório em baixo não é um directório que disse que não.** O erro é
    devolvido. Dobrá-lo em `EnrolmentRequired` faria com que a hora em que um
    armazém de passkeys fica inalcançável fosse a hora em que toda a organização é
    mandada enrolar um factor TOTP: uma avaria a transformar-se numa degradação de
    frota inteira, que é o contrário do que a política serve. Um directório em
    baixo também não consegue partir as acções de enrolamento, respondidas antes
    de se perguntar seja o que for.

  Treze sondas, as treze a matar entre um e cinco testes.

### Por construir

- **Sem endpoints.** Nada serve o enrolamento, a verificação ou o step-up por
  HTTP, e nenhum extractor do `seiva-http` verifica um `StepUpProof` numa rota.
- **O estrangulamento é opcional, não obrigatório.** O `Mfa::unthrottled` ainda
  monta um factor sem limitador nenhum, e há um teste fixado nesse facto para que
  ninguém o componha por acidente. Não pode passar a argumento de um único
  construtor sem quebra, estando o crate publicado na `0.4.0`; o que 2026-12-17
  mudou é que a escolha passou a ter **nome** em vez de ser a omissão.
  **Torná-lo obrigatório é decisão do dono** — implica tirar o `unthrottled`, a
  etiqueta `semver-breaking` e um salto maior.
- **Sem adaptador durável.** Os únicos armazéns são os duplos em memória atrás da
  feature `testing`.
- **Sem superfície de administração por HTTP, e sem recurso de consola.** O
  mecanismo está construído (ver acima); nada o serve. Um `AdminResource` nomeia
  rotas e uma fachada, que este crate deliberadamente não tem, pelo que o registo
  pertence à fatia dos endpoints. Vão com ele duas lacunas mais estreitas: o
  `Mfa::disarm` continua a existir como caminho **não registado**, para um fluxo
  com registo próprio como encerrar uma conta — tirá-lo é quebra e é **decisão do
  dono**; e nada aqui **autoriza**, pelo que a rota que expuser o estado ou o
  desarmar ainda tem de decidir que o chamador pode agir sobre este sujeito, e
  neste tenant, coisa que o `Mfa` não pode saber porque não carrega escopo.
- **O lado de passkey da costura não está escrito.** O vocabulário está aqui (ver
  acima) e nada no `seiva-auth-webauthn` o implementa ainda: aquele crate não
  depende deste, por isso nenhum `EnrolledFactor` fala por um directório de
  passkeys e nada transforma um `Authenticated` num `VerifiedElsewhere`. Até lá, um
  produto que componha os dois factores escreve essas poucas linhas por si. Duas
  coisas vão com essa fatia e nada aqui as mede: os **tipos do sujeito diferem** —
  o `Passkeys` indexa por `Uuid`, este crate por `&str` —, por isso a
  implementação tem de analisar o texto, e um sujeito que não seja um UUID tem de
  dar erro em vez de um silencioso «não está enrolado»; e acrescentar a dependência
  altera o **lockfile próprio** daquele crate, que o seu trabalho de CI
  `auth-webauthn` constrói com `--locked`.
- **Sem imposição de MFA obrigatório por HTTP.** A decisão está construída (ver
  acima); nenhuma rota a pede, porque não há rotas. Duas lacunas mais estreitas:
  não há **janela de adopção** — uma política ligada fica ligada para toda a gente
  de uma vez, quando um deployment real costuma querer um prazo, e se o
  `MfaPolicy` ganha uma é **decisão do dono**; e o portão recebe a acção de quem o
  chama, pelo que uma rota que se esqueça de perguntar simplesmente não é
  guardada. Tornar isso impossível exige o extractor, que é a fatia dos
  endpoints.

O estado é **Aceite (2026-12-16; construído em parte — ver «Estado da
implementação»)**.
