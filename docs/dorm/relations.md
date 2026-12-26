# Relations

A field whose type is another model is a foreign key. The list on the other side names the way back,
and makes no column:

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

A relation stays inside its module's `namespace`.

## Write

`as_fk()` gives the key of a row you have. From an id alone, use `ForeignKey::from_id`:

```rust
Post::objects()
    .create(NewPost { author: ada.as_fk(), slug: "on-engines".into() })
    .await?;

let author = ForeignKey::from_id(Value::I64(7));
```

## Filter through it

```rust
Post::objects().filter(post::author.name().eq("Ada")).all().await?;
```

The join is written for you. In a string it is `filter_str("author__name", "Ada")`.

## Read the parent with the row

```rust
for post in Post::objects().select_related("author").all().await? {
    if let Some(author) = post.author.get() {
        println!("{} by {}", post.slug, author.name);
    }
}
```

It is one query with a join. Without `select_related`, `get()` is `None` and only the id is there.

## Read the children of many rows

```rust
let authors = Author::objects().order_by([author::name.asc()]).all().await?;
let posts = prefetch::<Author, Post>(&authors, "posts").await?;
for author in &authors {
    println!("{}: {}", author.name, posts.of(author).len());
}
```

That is one more query for the whole list, and not one for each author. To only count them, use
[`annotate`](queries.md#aggregates).

## Many to many

The table in the middle is a model with a foreign key to each side. Make the pair unique:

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

Two callers that `add` the same pair at once leave one row.

## Related

- [Schema and models](schema-and-models.md) · [Making queries](queries.md) · [Migrations](migrations.md)

---

*Part of the [Seiva documentation](../index.md).*
