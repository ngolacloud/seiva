# Caching

Faz caching deliberadamente, na camada que detém a invalidação.

## Caching de consultas (camada de aplicação)

O mediador CQRS ([CQRS](cqrs.md)) traz o `CacheQueries`, um **middleware tipado de
cache de consultas**: envolve um handler de consulta e guarda cada resultado sob o valor
da consulta. Dois limites decidem onde serve:

- **Nunca descarta.** Não há expiração, nem limite de tamanho, nem invalidação, por isso
  usa-o para leituras que não mudam enquanto o processo corre e têm poucas chaves
  distintas.
- **A chave é a consulta.** Põe o tenant nela. Uma consulta que o omita serve o
  resultado de um tenant a outro.

Para tudo o que muda, escreve o teu próprio middleware com a mesma forma, em que o módulo
que escreve a alteração também descarta a entrada.

## Caching HTTP (transporte)

Para `GET`s públicos e cacheáveis podes definir cabeçalhos de caching HTTP
(`Cache-Control`, `ETag`) na resposta, para que clientes e proxies os ponham em
cache. Usa isto apenas para respostas genuinamente seguras de pôr em cache; as
predefinições do framework não fazem cache.

## O que não fazer

Não faças cache por trás da camada de dados às cegas (uma cache global de leitura
directa) — é aí que vivem os bugs de dados obsoletos, porque a cache não sabe quando
uma escrita invalidou uma entrada. Faz cache onde a escrita acontece (a camada de
aplicação), ou na borda para respostas imutáveis/públicas.

> Âmbito: o Seiva não traz um backend de cache partilhado. O `/openapi.json` leva um
> `ETag`, e o `serve_object` do [armazenamento de objectos](object-storage.md) responde a
> intervalos de bytes; os cabeçalhos de cache das tuas rotas defines tu.

## Relacionado

- [Despacho CQRS](cqrs.md) · [Desempenho e cloud-native](performance.md)

---

*Parte da [documentação do Seiva](../index.md).*
