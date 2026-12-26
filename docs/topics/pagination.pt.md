# Paginação

Para endpoints de listagem, prefere paginação por **keyset** (cursor) à paginação
por offset.

## Porquê keyset

A paginação por offset (`LIMIT n OFFSET m`) é instável sob escritas concorrentes (as
linhas deslocam-se entre páginas) e degrada-se em páginas profundas (a base de dados
continua a percorrer as linhas saltadas). A paginação por keyset carrega um
**cursor** sobre uma ordenação estável e lê a página seguinte com um
`WHERE (key) > (cursor)` — estável e O(página), não O(offset).

## No Seiva

A convenção de rota `list` (um `GET /{version}/{resource}` cujo único DTO de
consulta carrega o cursor e o limite — ver
[controladores e encaminhamento](transport/controllers-and-routing.md)) é onde a
paginação vive no fio. O repositório transforma-a numa leitura delimitada e ordenada.
Com o sqlx escreve-la tu:

```sql
SELECT id, title FROM catalog_records
WHERE tenant_id = $1 AND id > $2   -- the cursor: the last id of the previous page
ORDER BY id
LIMIT $3
```

Pede mais uma linha do que o tamanho da página: se ela vier, há página seguinte. Limita
o valor que um cliente pode pedir. Um cursor é entrada como qualquer outra, por isso
mantém o filtro de tenant na consulta mesmo quando o cursor saiu de ti.

Com o DORM, os cursores keyset já vêm incluídos e são assinados: vê
[as suas páginas](../dorm/queries.md#paginas).

## Formato

Devolve a página mais um cursor `next` opaco; o cliente devolve-o para a página
seguinte. Mantém a chave de ordenação estável (um id monótono ou um tuplo
`(created_at, id)`) para que o cursor fique bem definido.

## Relacionado

- [Fazer consultas](data-layer/queries.md) · [Controladores e encaminhamento](transport/controllers-and-routing.md)

---

*Parte da [documentação do Seiva](../index.md).*
