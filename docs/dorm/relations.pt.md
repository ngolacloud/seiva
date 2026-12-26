# Relações

Um campo cujo tipo é outro modelo é uma chave estrangeira. A lista do outro lado dá nome ao caminho de
volta, e não faz coluna nenhuma:

```
model Author {
  id    Int    @id @default(autoincrement())
  name  String @unique
  posts Post[]
}

model Post {
  id     Int    @id @default(autoincrement())
  author Author @relation(onDelete: Cascade)
  slug   String
}
```

Uma relação fica dentro do `namespace` do seu módulo.

## Escrever

O `as_fk()` dá a chave de uma linha que tens. A partir só de um id, usa `ForeignKey::from_id`:

```rust
Post::objects()
    .create(NewPost { author: ada.as_fk(), slug: "on-engines".into() })
    .await?;

let author = ForeignKey::from_id(Value::I64(7));
```

## Filtrar através dela

```rust
Post::objects().filter(post::author.name().eq("Ada")).all().await?;
```

A junção é escrita por ti. Num texto, é `filter_str("author__name", "Ada")`.

## Ler o pai com a linha

```rust
for post in Post::objects().select_related("author").all().await? {
    if let Some(author) = post.author.get() {
        println!("{} by {}", post.slug, author.name);
    }
}
```

É uma consulta com uma junção. Sem `select_related`, o `get()` é `None` e só lá está o id.

## Ler os filhos de muitas linhas

```rust
let authors = Author::objects().order_by([author::name.asc()]).all().await?;
let posts = prefetch::<Author, Post>(&authors, "posts").await?;
for author in &authors {
    println!("{}: {}", author.name, posts.of(author).len());
}
```

É mais uma consulta para a lista toda, e não uma por autor. Para só os contar, usa
[`annotate`](queries.md#agregados).

## Muitos para muitos

A tabela do meio é um modelo com uma chave estrangeira para cada lado. Torna o par único:

```
model PostTag {
  id   Int  @id @default(autoincrement())
  post Post @relation(onDelete: Cascade)
  tag  Tag  @relation(onDelete: Cascade)

  @@unique([post, tag])
}
```

```rust
let tags = ManyToMany::on::<PostTag>("post", "tag")?.bind(post.pk());
tags.add(rust.pk()).await?;
tags.remove(draft.pk()).await?;
let ids: Vec<i64> = tags.keys().await?;
```

Dois chamadores que façam `add` do mesmo par ao mesmo tempo deixam uma só linha.

## Relacionado

- [Esquema e modelos](schema-and-models.md) · [Fazer consultas](queries.md) · [Migrações](migrations.md)

---

*Parte da [documentação do Seiva](../index.md).*
