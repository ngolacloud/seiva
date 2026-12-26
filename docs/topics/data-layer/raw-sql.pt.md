# SQL cru

Em sqlx, a camada por omissão, é em SQL que se escreve cada consulta. Em DORM é a
válvula de escape para o que a camada tipada não exprime. Uma regra cobre ambos: um
valor é sempre um parâmetro.

## Sempre parametrizado

```rust
// right: the value travels as a parameter
sqlx::query("SELECT id, title FROM records WHERE title = $1").bind(title);

// wrong: the value becomes part of the SQL, and the caller can write SQL in it
sqlx::query(sqlx::AssertSqlSafe(format!("SELECT id FROM records WHERE title = '{title}'")));
```

O sqlx 0.9 ajuda: o `query` recebe uma string literal, e uma string construída em tempo
de execução não compila a menos que a envolvas em `AssertSqlSafe`. Trata cada
`AssertSqlSafe` como uma linha a rever.

## Os nomes não podem ser parâmetros

O nome de uma coluna ou tabela não cabe em `$1`. Quando é quem chama que o escolhe, por
exemplo uma coluna de ordenação, compara-o com uma lista fixa e escreve tu o literal:

```rust
let sql = match sort {
    "title" => "SELECT id, title FROM records ORDER BY title",
    _ => "SELECT id, title FROM records ORDER BY id",
};
```

## Dentro ou fora de uma transacção

Uma escrita passa por `with_current_tx`, para fazer commit com o resto do caso de uso
([transacções](transactions.md)). Uma leitura pode usar a pool.

## Em DORM

Usa `db::sql` para ler e `db::execute` para escrever, ambos com valores vinculados. Correm na
transacção aberta, como o `with_current_tx`. Ver [a página de SQL cru do DORM](../../dorm/raw-sql.md).

## Relacionado

- [Fazer consultas](queries.md) · [Transacções](transactions.md) · [Múltiplas bases de dados](multiple-databases.md)

---

*Parte da [documentação do Seiva](../../index.md).*
