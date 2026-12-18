# ADR 0037 — `seiva-auth-webauthn`: passkeys / FIDO2 via `webauthn-rs`

- Estado: Aceite (2026-12-11; o que está construído e o que vem depois: ver «Estado da implementação»)
- Data: 2026-11-23
- Decisores: NgolaCloud
- Segue: ADR 0006 (identidade e autenticação), ADR 0036 (MFA / TOTP)

## Contexto

O TOTP (ADR 0036) eleva a fasquia, mas continua a ser um **segredo partilhado
digitado por um humano**: uma página de phishing convincente pede os seis dígitos e
o atacante repete-os em tempo real. O único factor que fecha o phishing em tempo
real é a autenticação de **chave pública, vinculada à origem** — WebAuthn / FIDO2,
apresentada aos utilizadores como **passkeys**. A chave privada nunca sai do
autenticador (TPM da plataforma, Face/Touch ID, ou uma chave de segurança), a
asserção é assinada sobre um **challenge** emitido pelo servidor, e o browser
vincula-a à origem do site real — um site de phishing simplesmente não consegue
produzir uma asserção válida. É para aqui que a história de identidade empresarial
caminha, e o *driver*, o delonix-meet, vai precisar dela; a mecânica das cerimónias
é 100 % horizontal.

As forças:

- **Não fazer CBOR/COSE/attestation à mão.** O WebAuthn é um protocolo binário denso
  (objectos de attestation em CBOR, chaves públicas COSE, CTAP). Interpretá-lo à mão
  é exactamente o campo minado criptográfico que o ADR 0006 recusou para os JWTs —
  delegamos no auditado e maduro **`webauthn-rs`**.
- **O challenge é one-time e de curta duração.** Toda a cerimónia gira sobre um
  challenge aleatório fresco cunhado pelo servidor; a asserção assinada só é válida
  para *aquele* challenge, uma vez, antes de um TTL curto expirar. Repetir uma
  asserção capturada tem de falhar porque o challenge já está gasto.
- **O binding de Origin / RP-ID é a propriedade anti-phishing.** A asserção carrega a
  origem com que o browser de facto falou; o verificador tem de fixar o `RP-ID` e a
  origem esperados, para que uma credencial registada para o site real não possa ser
  usada a partir de um sósia. Esta é a propriedade que falta ao TOTP.
- **Um autenticador clonado tem de ser detectável.** Cada credencial carrega um
  **contador de assinatura** monotonicamente crescente; se uma asserção apresentar um
  contador igual ou abaixo do valor guardado, o autenticador pode ter sido clonado e
  a tentativa tem de ser recusada.
- **Tem de coexistir com os outros factores.** Uma passkey nem sempre está disponível
  (um dispositivo emprestado, uma chave perdida). O WebAuthn tem de compor-se com o
  TOTP (ADR 0036) como fallback, atrás do mesmo `Principal` e costura de step-up —
  nunca um beco sem saída.

## Decisão

Adicionar um novo membro do workspace **`seiva-auth-webauthn`** — sem camada de
dados, sem transporte, envolvendo o **`webauthn-rs`** e compondo com o
`seiva-identity`.

- **Cerimónia de registo** — `begin_registration(subject)` pede ao `webauthn-rs` uma
  `CreationChallengeResponse`, guarda o estado de registo correspondente no **challenge
  store** sob um TTL curto, e devolve o challenge ao browser. `finish_registration(subject,
  credential)` verifica a attestation e persiste uma `StoredCredential { credential_id,
  public_key, sign_count, aaguid, created_at }`.
- **Cerimónia de autenticação** — `begin_authentication(subject)` cunha uma
  `RequestChallengeResponse` (de novo guardada com TTL); `finish_authentication(assertion)`
  verifica a assinatura contra a chave pública guardada, verifica origin/RP-ID, e —
  criticamente — verifica que o **sign-count avançou**; um contador não-crescente é um
  possível clone e é **recusado**. Um sucesso actualiza o contador guardado e rende um
  `Principal` (ou uma prova de step-up, ADR 0036).
- **`ChallengeStore`** (port) — guarda o estado de cerimónia em curso indexado por um
  nonce, cada um com um TTL; um challenge é **consumido uma vez** (removido no finish)
  para não poder ser repetido. O `seiva-testing` duplica-o; um adapter Redis serve o
  multi-pod (o browser pode terminar num pod diferente daquele onde começou).
- **`CredentialStore`** (port) — as credenciais registadas por subject (`credential_id`,
  `public_key`, `sign_count`, `aaguid`). O `seiva-testing` duplica-o; um adapter sobre
  DORM vive atrás da feature `dorm`.
- **`WebAuthnPolicy`** — por org: que utilizadores podem/devem inscrever uma passkey, a
  exigência de **user verification** (presença vs. verificado), se as **resident keys**
  (passkeys descobríveis, login sem username) são permitidas, e o transporte de
  **attestation** (nenhum por default; directo só onde a proveniência do dispositivo é
  exigida).

A verificação de assinatura é cripto assimétrica barata; nenhum runtime é ligado à
biblioteca; o adapter Redis do challenge store é uma feature opcional.

## Alternativas consideradas

- **Fazer o WebAuthn à mão (interpretar CBOR/COSE directamente).** Rejeitado pela mesma
  razão que o ADR 0006 recusou a verificação de JWT à mão: a superfície de
  attestation/COSE é um campo minado de footguns. O `webauthn-rs` é auditado e segue a
  especificação.
- **Só TOTP, sem passkeys.** Rejeitado: o TOTP é passível de phishing em tempo real (o
  utilizador lê o código para uma página falsa). Só a auth de chave pública vinculada à
  origem fecha isso, e é a direcção para onde a identidade empresarial se move.
  Entregamos **ambos** e deixamos o produto escolher por política.
- **Ignorar o contador de assinatura.** Rejeitado: o contador é o detector de clones
  embutido do WebAuthn; largá-lo deita fora um sinal de integridade grátis. Um contador
  que regride bloqueia a tentativa.
- **Guardar o challenge num cookie assinado em vez de um store do servidor.** Rejeitado:
  um store do lado do servidor com um TTL dá consumo verdadeiramente one-time e funciona
  entre pods; um cookie é repetível até expirar e complica o finish multi-pod.
- **Dobrar o WebAuthn no `seiva-auth-mfa`.** Rejeitado: o WebAuthn arrasta uma
  dependência pesada e distinta (`webauthn-rs`) e um modelo de cerimónia/credencial
  diferente. Um crate irmão mantém as dependências e a superfície de cada factor
  isoladas, ambos atrás do único `Principal`.

## Consequências

- **Performance.** Cada cerimónia é uma **verificação de assinatura assimétrica** mais
  dois toques pequenos no store (cunhar challenge, consumir + actualizar contador) —
  cripto barata, I/O limitado. O crate não liga runtime e é zero-cost quando um serviço
  não inscreve passkeys.
- **Segurança.** O challenge é **one-time com um TTL** (uma asserção capturada está
  gasta), o verificador **fixa o Origin / RP-ID** (resistente a phishing por construção —
  a propriedade que falta ao TOTP), um **sign-count que regride bloqueia** a tentativa
  (detecção de clonagem), a attestation está disponível onde a proveniência do
  dispositivo importa, e a chave privada nunca sai do autenticador. Fail-closed em toda
  a parte, consistente com o ADR 0019.
- **Resiliência.** O **challenge store é um port com um TTL**, por isso uma cerimónia
  abandonada autoexpira e uma implantação multi-pod pode terminar onde não começou
  (adapter Redis); e o WebAuthn **recai sobre outro factor** — o TOTP (ADR 0036) —
  quando uma passkey não está disponível, por isso um dispositivo perdido nunca é uma
  exclusão. Ambos os stores são ports, partilhados entre processo único e multi-pod com
  adapters diferentes.
- O delonix-meet apaga a sua canalização de cerimónias WebAuthn e guarda só a sua
  política — que utilizadores inscrevem, a sua postura de attestation, a sua exigência
  de user-verification — como configuração.
- Juntos, os ADRs 0035–0037 fazem do Seiva um fornecedor de identidade de primeira
  parte completo (emitir + rodar sessões, TOTP, passkeys) atrás do único `Principal` do
  ADR 0006, não apenas um *verificador* de tokens.

## Estado da implementação (2026-12-18, a substituir as entradas anteriores de 2026-12-18 e 2026-12-11)

Construído e testado (`crates/seiva-auth-webauthn`):

- `Passkeys`: `begin_registration` / `finish_registration`, `begin_authentication` /
  `finish_authentication`, `list` e `remove`, sobre dois portos, `ChallengeStore` e
  `CredentialStore`. O estado da cerimónia fica do lado do servidor, sob um id
  aleatório com TTL (5 minutos por omissão), e é **retirado** no fim, por isso uma
  resposta capturada não pode ser repetida, e um fim falhado também gasta a cerimónia.
  Um registo só termina para o sujeito para quem começou, e uma autenticação só
  termina contra as credenciais desse sujeito, por isso uma passkey removida entre o
  início e o fim é recusada.
- O contador: o `webauthn-rs` recusa uma asserção cujo contador não avance, o que sai
  como `PasskeyError::PossibleClone`, e a recusa deixa o contador guardado onde estava.
  Uma excepção, do próprio `webauthn-rs`: um autenticador que reporta 0 em todos os
  usos (as passkeys sincronizadas fazem isso) não tem contador para comparar e passa;
  um contador que já passou do 0 não pode voltar a ele.
- A verificação do utilizador é **obrigatória** nas duas cerimónias (as cerimónias de
  passkey do `webauthn-rs`); a presença sozinha é recusada.
- Dobros em memória dos dois portos, atrás da feature `testing` do crate.
- **O `ChallengeStore` em Redis, para uma cerimónia começada numa réplica
  terminar noutra** (2026-12-18), atrás da feature `redis`, desligada por omissão.
  O `take` é um único **`GETDEL`**: dois términos a chegar ao mesmo tempo — um
  botão clicado duas vezes, uma resposta repetida — resolvem-se no servidor, por
  isso exactamente um recebe o estado. Um `GET` seguido de um `DEL` passa todas as
  outras provas do crate e falha só a da corrida, e isso está medido: com a versão
  em dois passos as outras treze provas vivas ficam verdes. O `put` é `SET … PX`,
  por isso a chave leva o seu prazo e ninguém tem de varrer; um TTL que arredonda
  a zero milissegundos **não guarda nada**, em vez de uma chave sem prazo, e um que
  não caiba num prazo do Redis é recusado em vez de limitado — estado de
  autenticação em curso guardado para sempre é o modo de falha por que vale a pena
  recusar. O `connect` pergunta ao servidor vivo pelo `GETDEL` (Redis 6.2) e recusa
  ali, e não no primeiro término de passkey; um segundo serviço no CI, um
  `redis:6.0` de propósito velho, é o que prova essa recusa. Vive neste crate e não
  num seu porque o porto vive aqui: um crate à parte teria de depender deste e
  arrastava o `webauthn-rs` — MPL-2.0 e Rust 1.89 — só para ver um trait de dois
  métodos sobre `Vec<u8>`.
- **Os dois portos atrás de um `Arc` são esses portos.** Uma raiz de composição
  tem uma ligação para o processo inteiro; sem as implementações em bloco cada
  sítio de chamada tem de desreferenciar, e o teste dos dois pods não podia
  partilhar entre eles um único directório de credenciais.
- Doze testes conduzem as duas cerimónias contra um **autenticador simulado** (uma
  chave P-256 que responde como um browser, `fmt: none`), que o `webauthn-rs` verifica
  como verificaria um real: registar e entrar com o contador a avançar, um contador
  parado ou mais baixo, uma resposta repetida, uma cerimónia expirada, outro sujeito,
  a cerimónia do tipo errado, uma origem parecida, a assinatura de outra chave,
  presença sem verificação, remoção, e a exclusão dos autenticadores já registados.

Emendas à decisão:

- **Fora do workspace, não membro.** O `webauthn-rs` 0.6 pede Rust 1.89, acima da MSRV
  do workspace (1.88), e é MPL-2.0. O crate fica excluído como o `seiva-llm-reqwest`,
  com lockfile e job de CI próprios (`auth-webauthn`), e o `deny.toml` permite a
  MPL-2.0 só aos cinco crates do WebAuthn (`webauthn-rs`, `-core`, `-proto`,
  `webauthn-attestation-ca`, `crypto-glue`). A MPL-2.0 é copyleft ao nível do
  ficheiro e esses crates ficam dependências não modificadas, por isso nada da Seiva
  passa a MPL.
- **O `StoredCredential` guarda o `Passkey` do `webauthn-rs` inteiro** (chave pública,
  contador, algoritmo) ao lado do id da credencial (base64url) e do sujeito, em vez de
  copiar os seus campos, para a actualização do contador ser a da biblioteca.
- **Os dobros vivem no crate** (feature `testing`), não no `seiva-testing`, que de
  outro modo dependeria do `webauthn-rs`.
- **O crate não cria o `Principal`.** O `finish_authentication` devolve
  `Authenticated { subject, credential_id, user_verified }`; o serviço transforma-o
  numa sessão ou numa prova de step-up (ADR 0036), como faz com o TOTP.

- **A costura do ADR 0036, pelas duas pontas (2026-12-17).** O `src/step_up.rs`,
  sobre uma dependência do `seiva-auth-mfa` que só pode correr neste sentido:
  aquele crate está no MSRV do workspace e este pede 1.89, por isso não pode
  depender deste. Nada do `webauthn-rs` atravessa — só o `FactorKind`, o
  `VerifiedElsewhere` e o porto `EnrolledFactor` viajam.
  - O `verified(&Authenticated)` transforma uma asserção terminada no que o
    `StepUpChallenge::satisfied_by` lê, por isso uma passkey emite a mesma prova
    de step-up que um código daria — uma que se lembra de ter sido passkey. O
    `user_verified` é **transportado, não fixado em `true`**: este crate exige
    verificação do utilizador nas duas cerimónias, por isso um `false` não pode
    chegar hoje, e no dia em que isso for relaxado lá em cima o step-up recusa em
    vez de aceitar um toque.
  - O `Passkeys` implementa `EnrolledFactor`, por isso o `Mfa::admit_across` conta
    a passkey pelo segundo factor que ela é, e um sujeito cujo único factor é uma
    passkey não é mandado enrolar um mais fraco.
  - **Uma forma de texto só, imposta dos dois lados.** Uma passkey indexa-se por
    `Uuid`, um desafio de step-up por `&str` comparado exactamente. O
    `step_up_subject` é a única grafia — minúsculas, com hífenes — e o
    `is_enrolled` **recusa todas as outras**, incluindo as formas simples, entre
    chavetas e URN que o `Uuid::parse_str` aceita: um directório que encontrasse
    uma credencial sob `A1B2…` para um desafio emitido como `a1b2…` estaria a
    concordar com um step-up que está prestes a recusar. Os dois crates discordam
    aqui, em voz alta, em vez de discordarem num step-up daqui a meses.
  - **Nem um sujeito malformado nem um armazém em baixo se lêem como «não está
    enrolado».** Os dois falham fechado, e o sujeito é julgado *antes* de se
    perguntar ao armazém, o que é medido por um duplo que conta. Sob uma política
    obrigatória, «não está enrolado» quer dizer «vai enrolar algo mais fraco», por
    isso uma avaria não pode poder dizê-lo.
  - Dez testes em `tests/mfa_seam.rs` conduzem a junta contra asserções feitas à
    mão; mais dois em `tests/ceremonies.rs` conduzem-na a partir de uma cerimónia
    **a sério**, para que o que o `finish_authentication` devolve mesmo seja o que
    satisfaz um step-up e o que o directório conta. Oito sondas, as oito a matar
    entre um e dois testes.

**O directório durável, acrescentado a 2026-12-18 — a instalação fica acabada.**
O `PgCredentialStore` (feature `postgres`, desligada por omissão) guarda as
passkeys registadas numa tabela de Postgres, por isso duas réplicas, cada uma com
a sua ligação, passam a partilhar as *credenciais* além das *cerimónias*. Antes
dele as passkeys viviam no mapa de um processo: uma entrada que chegasse à
réplica que não registou a passkey era recusada por «não há tal credencial», e um
reinício perdia todas as passkeys que alguém tivesse inscrito — numa conta sem
outro factor, isso é ficar trancado de fora. O teste dos dois pods de 2026-12-11
só passava porque entregava aos dois um `Arc` do mesmo directório em memória, que
é equipamento de teste e não uma instalação; os testes novos dão a cada pod a sua
própria ligação.

`sqlx` e não a feature `dorm` que a entrada anterior deste ADR nomeava, pela
razão que o `seiva-jobs-sqlx` dá para o ADR 0034: a árvore do DORM carrega a
dívida de avisos registada no `deny.excluded.toml`, o ADR 0030 tornou a camada de
dados substituível justamente para que um port da framework não fique preso a um
ORM, e o `seiva-rag-pgvector` e o `seiva-jobs-sqlx` são o precedente de adaptador
vivo deste repositório. Vive neste crate e não num seu, porque o
`StoredCredential` carrega o `Passkey` do `webauthn-rs`: um crate à parte teria de
ligar o `webauthn-rs` (MPL-2.0, Rust 1.89) de qualquer maneira, e só acrescentaria
um segundo crate excluído e um segundo trabalho de CI.

Escrevê-lo achou um buraco no próprio port, que a metade do Redis não tinha como
mostrar:

- **O contador de assinatura guardado podia andar para trás.** A detecção de
  clone é uma comparação: o `webauthn-rs` recusa uma asserção cujo contador não
  passe o que a sua cerimónia viu ao começar, e essa comparação vale exactamente
  o que vale o contador guardado. Duas cerimónias para a mesma passkey começam
  juntas no contador 5, o autenticador assina 6 para uma e 7 para a outra, as
  duas verificam, e as escritas correm uma contra a outra: um `UPDATE` em que
  ganha o último pode deixar lá 6. Uma repetição posterior da asserção de
  contador 7 encontra então uma cerimónia começada em 6, passa-a, e é aceite. O
  port passa a dizer que um store **não pode** baixar o contador guardado, e que
  tem de aceitar-e-ignorar em vez de recusar a escrita mais baixa — quem a
  oferece é o perdedor dessa corrida, uma entrada legítima que já verificou, e
  falhá-la seria transformar uma corrida numa avaria.
- **A vedação tem de ler a linha, e não um valor trazido ao lado dela.** Está
  escrita `UPDATE … WHERE … AND COALESCE((passkey->'cred'->>'counter')::BIGINT,
  -1) <= $4`. Uma vedação lida primeiro numa CTE — `WITH kept AS (SELECT counter
  …)` — lê-se bem e não segura nada: a subconsulta é avaliada uma vez, antes do
  bloqueio da linha, e quando a transacção bloqueada acorda o Postgres volta a
  verificar o `WHERE` do próprio `UPDATE` contra a **nova** versão da linha, e não
  contra a CTE. As duas formas foram medidas contra um Postgres a sério: a forma
  com CTE perde a corrida, e a sonda que a escreve mata a prova de concorrência.
- **Uma passkey sincronizada nunca mexe o contador.** Uma passkey do iCloud ou da
  Google não tem contador de dispositivo, por isso o `update_credential` só
  reporta mudança quando um sinalizador de cópia se mexe. A vedação é portanto
  `<=` e não `<`: escrita `<`, deitaria fora em silêncio todas as actualizações
  das passkeys que a maioria das pessoas de facto carrega.
- **O duplo em memória segura a mesma vedação**, e as asserções ao nível do store
  estão escritas **uma vez** e correm sobre os dois, para que um produto que se
  desenvolveu contra o duplo encontre as mesmas respostas em produção. A
  conformidade do duplo não precisa de base de dados, por isso é provada em todas
  as passagens.

Nove testes, sete deles contra um Postgres a sério: a entrada em dois pods, uma
repetição recusada como `PossibleClone` no pod que nunca viu a primeira asserção
(com um directório por pod o segundo pod lê um contador zero e deixa passar — a
detecção de clone seria por pod, que é o mesmo que não existir), a revogação
vista dos dois pods, o directório a sobreviver ao processo que o escreveu,
dezasseis voltas de duas actualizações em corrida, a migração a ser idempotente, e
a suite do port sobre os dois stores. Catorze sondas, treze a matar entre um e
dois testes.

Para depois, ainda neste ADR:

- **O índice do sujeito é um plano, não uma resposta.** O `migrate` cria um sobre
  `subject`, que é por onde cada `begin_authentication` lê; apagá-lo deixa todos
  os testes verdes, porque uma suite de correcção não distingue uma varredura de
  uma procura. Fica porque a forma da leitura diz que deve ficar, e a frase
  honesta é que nada aqui o mede;
- **Nada aqui falha fechado se um `webauthn-rs` futuro tirar o contador de
  `cred.counter`.** O crate só expõe o contador atrás da
  `danger-credential-internals`, por isso o store lê-o da serialização que esse
  crate documenta como a coisa a guardar numa base de dados, e uma forma sem
  contador legível é um erro e não um zero. Esse erro não se consegue provocar num
  teste, porque esta construção não consegue *construir* uma passkey sem contador
  — o alarme é a suite deixar de compilar ou de passar na actualização, não uma
  asserção;
- a `WebAuthnPolicy` por organização (quem pode ou deve inscrever, chaves residentes,
  attestation); até lá, essa política fica no produto;
- a migração do delonix-meet.
