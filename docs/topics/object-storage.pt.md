# Armazenamento de objectos

Os ficheiros pertencem a um armazenamento de objectos, não à base de dados nem ao disco do
contentor. O `seiva::storage` (feature `storage`) põe-lhe uma porta à frente, o `ObjectStore`: ficheiros locais
enquanto desenvolves, S3 em produção, e o mesmo código para ambos.

## Guardar um ficheiro

```rust
let store = LocalFsObjectStore::new("./data/objects").await?;
let body = byte_reader(tokio::fs::File::open("clip.mp4").await?);
store
    .put(Some(&scope), "videos/42.mp4", body, ObjectMeta::new("video/mp4", size))
    .await?;
```

O corpo é um stream, por isso um ficheiro grande não enche a memória. Cada operação recebe
o [âmbito](data-layer/transactions.md#o-ambito): os objectos de cada inquilino estão
separados, e um âmbito em falta é um erro.

## Usar o S3

```rust
let store = S3ObjectStore::connect(S3Config::new("my-bucket").with_region("eu-west-1")).await;
```

Está atrás da feature `storage-s3`, e funciona com a AWS e com serviços que falam a sua API (MinIO,
Ceph), por `with_endpoint`. As credenciais vêm dos sítios habituais da AWS: variáveis de
ambiente, perfil, ou o papel da máquina.

## Servi-lo

Um leitor de vídeo pede partes de um ficheiro. O `serve_object` (feature `storage-http`) responde
com o intervalo pedido:

```rust
async fn video(
    State(store): State<Arc<dyn ObjectStore>>,
    RequestCtx(ctx): RequestCtx,
    Path(id): Path<String>,
    method: Method,
    headers: HeaderMap,
) -> Response {
    let Some(scope) = ctx.scope() else {
        return StatusCode::FORBIDDEN.into_response();
    };
    match serve_object(&*store, Some(&scope), &format!("videos/{id}.mp4"), &method, &headers).await {
        Ok(response) => response.into_response(),
        Err(StorageError::NotFound { .. }) => StatusCode::NOT_FOUND.into_response(),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}
```

O handler não verifica permissões por ti: decide primeiro se quem chama pode ver este
objecto.

## Ou deixa o cliente falar com o armazenamento

Um URL assinado deixa um browser descarregar, ou carregar, sem que os bytes passem pelo teu
serviço:

```rust
let url = store
    .presign(Some(&scope), "videos/42.mp4", PresignVerb::Get, Duration::from_secs(300))
    .await?;
```

Quem tiver o URL pode usá-lo até expirar, por isso mantém-no curto. O S3 permite 7 dias no
máximo.

## Carregamentos

- **Ficheiros grandes:** `create_multipart`, `upload_part`, e depois `complete_multipart`,
  ou `abort_multipart` para desistir. No S3 define também uma regra de ciclo de vida que
  remova carregamentos por acabar.
- **Escolhe tu a chave**, a partir de um id. Nunca uses o nome de ficheiro que o utilizador
  enviou.
- **Limita o tamanho** com `with_limits`, e verifica o tipo de conteúdo.

## Quando o armazenamento está lento ou em baixo

O `ResilientStore` envolve um armazenamento com um tempo limite, novas tentativas e um
circuit breaker, para que um armazenamento em baixo não prenda os teus pedidos.

## Relacionado

- [Trabalhos duráveis](durable-jobs.md) · [Autorização](authorization.md)
- [ADR 0032 — armazenamento de objectos](../adr/0032-object-storage.md)

---

*Parte da [documentação do Seiva](../index.md).*
