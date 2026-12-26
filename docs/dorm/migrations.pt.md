# Migrações

O DORM não tem um migrador seu. O esquema escreve migrações normais do sqlx, e o `seiva db migrate`
aplica-as, numa só história com as que escreves à mão.

## Muda o esquema, depois a base de dados

Acrescenta uma coluna ao modelo em `schema/<project>.schema`, e depois:

```console
$ seiva schema sync --name add_views     # writes migrations/<timestamp>_<module>_add_views.{up,down}.sql
$ seiva db migrate                       # applies it, after you have read it
```

Num projecto cuja camada é `dorm`, o `seiva db dev add_views` faz o mesmo.

O comando escreve três coisas: o par de ficheiros SQL, o `models.rs` dos módulos que usam o ORM, e o
`schema/<project>.lock`, que guarda o esquema para a próxima vez. Faz commit de tudo junto.
Não compila nada nem chega a nenhuma base de dados.

Uma coluna nova que não está no construtor do domínio és tu que a acrescentas lá, e no repositório.

## Nomes e perdas

Uma mudança que parece uma troca de nome, ou que perde dados, é recusada até dizeres o que é. As
trocas de nome, as perdas, as bases de dados que já têm as tabelas e as tabelas grandes estão em
[Migrações: a partir do esquema](../topics/data-layer/migrations.md#a-partir-do-esquema).

## Uma migração tua

O `seiva db dev backfill`, num projecto cuja camada é `sqlx`, escreve um par vazio para preencheres.
Usa-o para mover dados. Quando ele mudar uma tabela, muda também o esquema e regista-o com
`seiva schema sync --baseline`, para que a próxima não o repita.

## Relacionado

- [Esquema e modelos](schema-and-models.md) · [Migrações](../topics/data-layer/migrations.md)

---

*Parte da [documentação do Seiva](../index.md).*
