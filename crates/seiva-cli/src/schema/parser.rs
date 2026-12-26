//! From the text of a schema to its models, checked.

use super::{
    plural, snake, Enum, Field, Filled, Kind, Model, OnDelete, Scalar, Schema, SchemaError,
};

type Result<T> = std::result::Result<T, SchemaError>;

fn fail<T>(line: usize, message: impl Into<String>) -> Result<T> {
    Err(SchemaError {
        line,
        message: message.into(),
    })
}

/// Reads a schema and checks that it means something.
///
/// # Errors
///
/// The first thing that is wrong, with its line.
pub fn parse(source: &str) -> Result<Schema> {
    let mut parser = Parser {
        tokens: lex(source)?,
        at: 0,
        schema: Schema::default(),
    };
    parser.file()?;
    let mut schema = parser.schema;
    resolve_enums(&mut schema)?;
    check(&schema)?;
    Ok(schema)
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Token {
    /// A name; `db.VarChar` is one.
    Word(String),
    Text(String),
    Number(String),
    Mark(char),
}

impl std::fmt::Display for Token {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Token::Word(s) | Token::Number(s) => write!(f, "`{s}`"),
            Token::Text(s) => write!(f, "`\"{s}\"`"),
            Token::Mark(c) => write!(f, "`{c}`"),
        }
    }
}

fn lex(source: &str) -> Result<Vec<(Token, usize)>> {
    let mut out = Vec::new();
    for (index, text) in source.lines().enumerate() {
        let line = index + 1;
        let mut rest = text;
        while let Some(c) = rest.chars().next() {
            let word = |keep: fn(char) -> bool| rest.find(|c| !keep(c)).unwrap_or(rest.len());
            let (token, length) = match c {
                _ if c.is_whitespace() => {
                    rest = &rest[c.len_utf8()..];
                    continue;
                }
                '/' if rest.starts_with("//") => break,
                '"' => match rest[1..].find('"') {
                    Some(end) => (Token::Text(rest[1..=end].to_owned()), end + 2),
                    None => return fail(line, "a string that does not end on its line"),
                },
                _ if c.is_ascii_digit() || c == '-' => {
                    let end = rest[1..]
                        .find(|c: char| !c.is_ascii_digit() && c != '.')
                        .map_or(rest.len(), |end| end + 1);
                    (Token::Number(rest[..end].to_owned()), end)
                }
                _ if c.is_ascii_alphabetic() || c == '_' => {
                    let end = word(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.');
                    (Token::Word(rest[..end].to_owned()), end)
                }
                '{' | '}' | '(' | ')' | '[' | ']' | '=' | ':' | ',' | '?' | '@' => {
                    (Token::Mark(c), 1)
                }
                _ => return fail(line, format!("unexpected `{c}`")),
            };
            out.push((token, line));
            rest = &rest[length..];
        }
    }
    Ok(out)
}

struct Parser {
    tokens: Vec<(Token, usize)>,
    at: usize,
    schema: Schema,
}

impl Parser {
    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.at).map(|(token, _)| token)
    }

    /// The line of the next token, or of the last one at the end of the file.
    fn line(&self) -> usize {
        self.tokens
            .get(self.at)
            .or(self.tokens.last())
            .map_or(1, |(_, line)| *line)
    }

    fn expected<T>(&self, what: &str) -> Result<T> {
        match self.peek() {
            Some(token) => fail(self.line(), format!("expected {what}, found {token}")),
            None => fail(self.line(), format!("expected {what}, found the end")),
        }
    }

    fn eat(&mut self, mark: char) -> bool {
        let found = self.peek() == Some(&Token::Mark(mark));
        self.at += usize::from(found);
        found
    }

    fn mark(&mut self, mark: char) -> Result<()> {
        if self.eat(mark) {
            return Ok(());
        }
        self.expected(&format!("`{mark}`"))
    }

    fn word(&mut self, what: &str) -> Result<String> {
        let Some(Token::Word(word)) = self.peek().cloned() else {
            return self.expected(what);
        };
        self.at += 1;
        Ok(word)
    }

    /// A name that becomes a Rust or an SQL one, so with no dot in it.
    fn name(&mut self, what: &str) -> Result<String> {
        let line = self.line();
        let name = self.word(what)?;
        if name.contains('.') {
            return fail(line, format!("`{name}` is not a name"));
        }
        Ok(name)
    }

    fn text(&mut self) -> Result<String> {
        let Some(Token::Text(text)) = self.peek().cloned() else {
            return self.expected("a string");
        };
        self.at += 1;
        Ok(text)
    }

    fn file(&mut self) -> Result<()> {
        while self.peek().is_some() {
            let line = self.line();
            match self.word("`namespace` or `datasource`")?.as_str() {
                // Where the database is, which is not the models' business (ADR 0055).
                "datasource" => {
                    self.name("a name")?;
                    self.mark('{')?;
                    while !self.eat('}') {
                        if self.peek().is_none() {
                            return self.expected("`}`");
                        }
                        self.at += 1;
                    }
                }
                "namespace" => self.namespace()?,
                word @ ("model" | "enum") => {
                    return fail(
                        line,
                        format!(
                            "a `{word}` outside a `namespace`: every table belongs to a module, \
                             so put it in `namespace <module> {{ }}`"
                        ),
                    )
                }
                word => {
                    return fail(
                        line,
                        format!("expected `namespace` or `datasource`, found `{word}`"),
                    )
                }
            }
        }
        Ok(())
    }

    fn namespace(&mut self) -> Result<()> {
        let namespace = self.name("the name of a module")?;
        self.mark('{')?;
        while !self.eat('}') {
            let line = self.line();
            match self.word("`model`, `enum` or `}`")?.as_str() {
                "model" => {
                    let model = self.model(&namespace, line)?;
                    self.schema.models.push(model);
                }
                "enum" => {
                    let name = self.name("the name of the enum")?;
                    self.mark('{')?;
                    let mut labels = Vec::new();
                    while !self.eat('}') {
                        labels.push(self.name("a label or `}`")?);
                    }
                    self.schema.enums.push(Enum {
                        name,
                        namespace: namespace.clone(),
                        labels,
                        line,
                    });
                }
                word => return fail(line, format!("expected `model` or `enum`, found `{word}`")),
            }
        }
        Ok(())
    }

    fn model(&mut self, namespace: &str, line: usize) -> Result<Model> {
        let name = self.name("the name of the model")?;
        let mut model = Model {
            table: plural(&snake(&name)),
            name,
            namespace: namespace.to_owned(),
            fields: Vec::new(),
            composite_key: Vec::new(),
            uniques: Vec::new(),
            indexes: Vec::new(),
            checks: Vec::new(),
            tenant_scoped: false,
            soft_delete: false,
            line,
        };
        self.mark('{')?;
        while !self.eat('}') {
            if self.eat('@') {
                self.mark('@')?;
                self.model_attribute(&mut model)?;
            } else {
                let field = self.field()?;
                model.fields.push(field);
            }
        }
        Ok(model)
    }

    fn model_attribute(&mut self, model: &mut Model) -> Result<()> {
        let line = self.line();
        match self.word("an attribute")?.as_str() {
            "map" => model.table = self.sql_name()?,
            "id" => model.composite_key = self.names()?,
            "unique" => model.uniques.push(self.names()?),
            "index" => model.indexes.push(self.names()?),
            "check" => {
                self.mark('(')?;
                model.checks.push(self.text()?);
                self.mark(')')?;
            }
            "tenantScoped" => model.tenant_scoped = true,
            "softDelete" => model.soft_delete = true,
            other => {
                return fail(
                    line,
                    format!(
                        "unknown attribute `@@{other}`; there are `@@map`, `@@id`, `@@unique`, \
                         `@@index`, `@@check`, `@@tenantScoped` and `@@softDelete`"
                    ),
                )
            }
        }
        Ok(())
    }

    /// `([a, b])`
    fn names(&mut self) -> Result<Vec<String>> {
        self.mark('(')?;
        self.mark('[')?;
        let mut names = vec![self.name("a field")?];
        while self.eat(',') {
            names.push(self.name("a field")?);
        }
        self.mark(']')?;
        self.mark(')')?;
        Ok(names)
    }

    /// `("name")`, for a table or a column.
    fn sql_name(&mut self) -> Result<String> {
        self.mark('(')?;
        let line = self.line();
        let name = self.text()?;
        let plain = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_';
        if name.is_empty()
            || !name.chars().all(plain)
            || name.starts_with(|c: char| c.is_ascii_digit())
        {
            return fail(
                line,
                format!("`{name}` is not a lower-case PostgreSQL name (a-z, 0-9 and `_`)"),
            );
        }
        self.mark(')')?;
        Ok(name)
    }

    fn field(&mut self) -> Result<Field> {
        let line = self.line();
        let name = self.name("a field, `@@` or `}`")?;
        let ty = self.name("a type")?;
        let nullable = self.eat('?');
        let many = !nullable && self.eat('[');
        if many {
            self.mark(']')?;
        }
        let kind = match scalar(&ty) {
            Some(_) if many => {
                return fail(
                    line,
                    format!("`{name}`: a list of `{ty}` is not supported yet"),
                )
            }
            Some(scalar) => Kind::Scalar(scalar),
            None if many => Kind::Many { target: ty },
            // An enum may be declared further down: `resolve_enums` tells them apart.
            None => Kind::One {
                target: ty,
                on_delete: OnDelete::Restrict,
            },
        };
        let mut field = Field {
            column: snake(&name),
            name,
            kind,
            nullable,
            id: false,
            unique: false,
            index: false,
            max_length: None,
            version: false,
            ignore: false,
            default: None,
            line,
        };
        while self.peek() == Some(&Token::Mark('@'))
            && self.tokens.get(self.at + 1).map(|(token, _)| token) != Some(&Token::Mark('@'))
        {
            self.at += 1;
            self.field_attribute(&mut field)?;
        }
        Ok(field)
    }

    fn field_attribute(&mut self, field: &mut Field) -> Result<()> {
        let line = self.line();
        let attribute = self.word("an attribute")?;
        let default = match attribute.as_str() {
            "id" => {
                field.id = true;
                None
            }
            "unique" => {
                field.unique = true;
                None
            }
            "index" => {
                field.index = true;
                None
            }
            "ignore" => {
                field.ignore = true;
                None
            }
            "version" => {
                field.version = true;
                Some(Filled::Literal("1".to_owned()))
            }
            "updatedAt" => Some(Filled::UpdatedNow),
            "default" => Some(self.default_value()?),
            "map" => {
                field.column = self.sql_name()?;
                None
            }
            "db.Text" => None,
            "db.VarChar" => {
                self.mark('(')?;
                let length = match self.peek() {
                    Some(Token::Number(n)) => n.parse().ok().filter(|n| *n > 0),
                    _ => None,
                };
                let Some(length) = length else {
                    return self.expected("a length");
                };
                self.at += 1;
                self.mark(')')?;
                field.max_length = Some(length);
                None
            }
            "relation" => {
                let action = self.relation()?;
                match &mut field.kind {
                    Kind::One { on_delete, .. } => *on_delete = action,
                    _ => return fail(line, "`@relation` goes on the field that holds the key"),
                }
                None
            }
            other => {
                return fail(
                    line,
                    format!(
                        "unknown attribute `@{other}`; there are `@id`, `@unique`, `@index`, \
                         `@default`, `@updatedAt`, `@version`, `@ignore`, `@map`, `@relation`, \
                         `@db.Text` and `@db.VarChar`"
                    ),
                )
            }
        };
        if default.is_some() {
            if field.default.is_some() {
                return fail(line, format!("`{}` has two defaults", field.name));
            }
            field.default = default;
        }
        Ok(())
    }

    fn default_value(&mut self) -> Result<Filled> {
        self.mark('(')?;
        let Some(token) = self.peek().cloned() else {
            return self.expected("a value");
        };
        self.at += 1;
        let value = match token {
            Token::Word(word) if word == "autoincrement" || word == "now" => {
                self.mark('(')?;
                self.mark(')')?;
                if word == "now" {
                    Filled::CreatedNow
                } else {
                    Filled::Identity
                }
            }
            Token::Word(word) if word == "true" || word == "false" => Filled::Literal(word),
            // The label of an enum; `check` sees that it is one.
            Token::Word(word) => Filled::Literal(format!("'{word}'")),
            Token::Text(text) => Filled::Literal(format!("'{}'", text.replace('\'', "''"))),
            Token::Number(number) => Filled::Literal(number),
            Token::Mark(_) => {
                self.at -= 1;
                return self.expected("a value");
            }
        };
        self.mark(')')?;
        Ok(value)
    }

    /// `(onDelete: Cascade)`
    fn relation(&mut self) -> Result<OnDelete> {
        self.mark('(')?;
        let line = self.line();
        let key = self.word("`onDelete`")?;
        if key != "onDelete" {
            return fail(
                line,
                format!("`{key}` is not an option of `@relation`; the key column is the field itself, and there is only `onDelete`"),
            );
        }
        self.mark(':')?;
        let line = self.line();
        let action = match self.word("what to do")?.as_str() {
            "Cascade" => OnDelete::Cascade,
            "Restrict" => OnDelete::Restrict,
            "SetNull" => OnDelete::SetNull,
            "NoAction" => OnDelete::NoAction,
            other => {
                return fail(
                    line,
                    format!("`{other}` is not `Cascade`, `Restrict`, `SetNull` or `NoAction`"),
                )
            }
        };
        self.mark(')')?;
        Ok(action)
    }
}

fn scalar(name: &str) -> Option<Scalar> {
    Some(match name {
        "Int" => Scalar::Int,
        "BigInt" => Scalar::BigInt,
        "Float" => Scalar::Float,
        "String" => Scalar::String,
        "Boolean" => Scalar::Boolean,
        "DateTime" => Scalar::DateTime,
        "Decimal" => Scalar::Decimal,
        "Json" => Scalar::Json,
        "Uuid" => Scalar::Uuid,
        "Bytes" => Scalar::Bytes,
        "Inet" => Scalar::Inet,
        "Cidr" => Scalar::Cidr,
        "MacAddr" => Scalar::MacAddr,
        _ => return None,
    })
}

/// A field whose type is a declared enum is not a relation.
fn resolve_enums(schema: &mut Schema) -> Result<()> {
    for model in &mut schema.models {
        for field in &mut model.fields {
            let Kind::One { target, .. } = &field.kind else {
                continue;
            };
            let Some(found) = schema.enums.iter().find(|e| e.name == *target) else {
                continue;
            };
            if found.namespace != model.namespace {
                return crosses(field.line, target, &found.namespace);
            }
            field.kind = Kind::Enum(target.clone());
        }
    }
    Ok(())
}

fn crosses<T>(line: usize, target: &str, owner: &str) -> Result<T> {
    fail(
        line,
        format!(
            "`{target}` belongs to the module `{owner}`: modules share only identifiers, so keep \
             its key in a plain field"
        ),
    )
}

fn check(schema: &Schema) -> Result<()> {
    let mut names = Vec::new();
    let mut tables = Vec::new();
    for item in &schema.enums {
        unique(&mut names, item.line, &item.name, "is declared twice")?;
        unique(
            &mut tables,
            item.line,
            &item.sql_name(),
            "is already the name of a table or a type",
        )?;
        if item.labels.is_empty() {
            return fail(item.line, format!("enum `{}` has no labels", item.name));
        }
        let mut labels = Vec::new();
        for label in &item.labels {
            unique(&mut labels, item.line, label, "is in the enum twice")?;
        }
    }
    for model in &schema.models {
        // By name, across modules too: in a monolith they share one registry of models.
        unique(
            &mut names,
            model.line,
            &model.name,
            "is declared twice; names are unique across modules",
        )?;
        unique(
            &mut tables,
            model.line,
            &model.table,
            "is already the name of a table or a type; choose another with `@@map`",
        )?;
        check_model(schema, model)?;
    }
    Ok(())
}

fn unique(seen: &mut Vec<String>, line: usize, name: &str, problem: &str) -> Result<()> {
    if name.len() > 63 {
        return fail(
            line,
            format!("`{name}` is longer than the 63 characters of a PostgreSQL name"),
        );
    }
    if seen.iter().any(|s| s == name) {
        return fail(line, format!("`{name}` {problem}"));
    }
    seen.push(name.to_owned());
    Ok(())
}

fn check_model(schema: &Schema, model: &Model) -> Result<()> {
    let mut columns = Vec::new();
    for field in &model.fields {
        if model.fields.iter().filter(|f| f.name == field.name).count() > 1 {
            return fail(
                field.line,
                format!("`{}` is in the model twice", field.name),
            );
        }
        if field.is_column() {
            unique(
                &mut columns,
                field.line,
                &field.column,
                "is the column of two fields",
            )?;
        }
        check_field(schema, model, field)?;
    }
    for group in model
        .uniques
        .iter()
        .chain(&model.indexes)
        .chain([&model.composite_key])
    {
        for name in group {
            if !model.field(name).is_some_and(Field::is_column) {
                return fail(
                    model.line,
                    format!(
                        "`{}` has no column `{name}` for its `@@` attribute",
                        model.name
                    ),
                );
            }
        }
    }
    let inline = model.fields.iter().filter(|f| f.id).count();
    match (inline, model.composite_key.len()) {
        (0, 0) => {
            return fail(
                model.line,
                format!("`{}` has no key: mark a field `@id`", model.name),
            )
        }
        (1, 0) | (0, _) => {}
        _ => {
            return fail(
                model.line,
                format!(
                    "`{}` has more than one key: use one `@@id([a, b])`",
                    model.name
                ),
            )
        }
    }
    if model.tenant_scoped && !model.fields.iter().any(is_tenant) {
        return fail(
            model.line,
            format!(
                "`{}` is `@@tenantScoped` and has no field `tenant`",
                model.name
            ),
        );
    }
    let marks_deletion = |f: &Field| {
        f.column == "deleted_at" && f.nullable && f.kind == Kind::Scalar(Scalar::DateTime)
    };
    if model.soft_delete && !model.fields.iter().any(marks_deletion) {
        return fail(
            model.line,
            format!(
                "`{}` is `@@softDelete` and has no `deletedAt DateTime?`",
                model.name
            ),
        );
    }
    Ok(())
}

/// What `seiva::orm` takes for the tenant of a row.
fn is_tenant(field: &Field) -> bool {
    field.name == "tenant" || matches!(&field.kind, Kind::One { target, .. } if target == "Tenant")
}

fn check_field(schema: &Schema, model: &Model, field: &Field) -> Result<()> {
    let name = &field.name;
    let refuse = |message: String| fail(field.line, message);
    if model.is_key(field) && field.nullable {
        return refuse(format!("`{name}` is a key, so it cannot be `?`"));
    }
    if field.ignore && (model.is_key(field) || matches!(field.kind, Kind::Many { .. })) {
        return refuse(format!(
            "`{name}`: `@ignore` is for a column that is not the key"
        ));
    }
    if field.ignore && !field.nullable && field.default.is_none() {
        return refuse(format!(
            "`{name}` is `@ignore` and required, so every INSERT would fail: make it optional, \
             or give it a `@default`"
        ));
    }
    if field.max_length.is_some() && field.kind != Kind::Scalar(Scalar::String) {
        return refuse(format!("`{name}`: only a `String` has a `@db.VarChar`"));
    }
    if field.version && !matches!(field.kind, Kind::Scalar(Scalar::Int | Scalar::BigInt)) {
        return refuse(format!("`{name}`: a `@version` is an `Int` or a `BigInt`"));
    }
    match &field.kind {
        Kind::Scalar(scalar) => check_default(field, *scalar)?,
        Kind::Enum(target) => match &field.default {
            None => {}
            Some(Filled::Literal(value)) => {
                let labels = schema
                    .enums
                    .iter()
                    .find(|e| e.name == *target)
                    .map(|e| &e.labels);
                if !labels.is_some_and(|l| l.iter().any(|l| format!("'{l}'") == *value)) {
                    return refuse(format!("`{name}`: {value} is not a label of `{target}`"));
                }
            }
            Some(_) => return refuse(format!("`{name}`: the default is a label of `{target}`")),
        },
        Kind::One { target, on_delete } => {
            let Some(other) = schema.model(target) else {
                return refuse(format!("`{target}` is neither a type, an enum nor a model"));
            };
            if other.namespace != model.namespace {
                return crosses(field.line, target, &other.namespace);
            }
            if other.composite_key.len() > 1 {
                return refuse(format!(
                    "`{target}` has a key of several columns, and a relation holds one"
                ));
            }
            if *on_delete == OnDelete::SetNull && !field.nullable {
                return refuse(format!(
                    "`{name}`: `SetNull` needs a field that can be null, `{target}?`"
                ));
            }
            if field.default.is_some() {
                return refuse(format!("`{name}`: a relation has no default"));
            }
        }
        Kind::Many { target } => {
            let Some(other) = schema.model(target) else {
                return refuse(format!("`{target}` is not a model"));
            };
            let back = other
                .fields
                .iter()
                .filter(|f| matches!(&f.kind, Kind::One { target, .. } if *target == model.name));
            match back.count() {
                1 => {}
                0 => return refuse(format!("no field of `{target}` points at `{}`", model.name)),
                _ => {
                    return refuse(format!(
                        "several fields of `{target}` point at `{}`, so `{name}` could be any",
                        model.name
                    ))
                }
            }
            if field.id || field.unique || field.index || field.default.is_some() {
                return refuse(format!(
                    "`{name}` is not a column, so it takes no attribute"
                ));
            }
        }
    }
    // The ORM leaves an integer key to the database.
    let integer = matches!(field.kind, Kind::Scalar(Scalar::Int | Scalar::BigInt));
    if integer && model.is_key(field) {
        if !model.composite_key.is_empty() {
            return refuse(format!(
                "`{name}`: a composite key is made of relations, texts or `Uuid`s, not integers"
            ));
        }
        if field.default != Some(Filled::Identity) {
            return refuse(format!(
                "`{name}`: PostgreSQL numbers an integer key; add `@default(autoincrement())`"
            ));
        }
    }
    Ok(())
}

fn check_default(field: &Field, scalar: Scalar) -> Result<()> {
    use Scalar::{BigInt, Boolean, DateTime, Decimal, Float, Int, String};
    let fits = match &field.default {
        None => true,
        Some(Filled::Identity) => field.id && matches!(scalar, Int | BigInt),
        Some(Filled::CreatedNow | Filled::UpdatedNow) => scalar == DateTime,
        Some(Filled::Literal(value)) => match scalar {
            Int | BigInt => value.parse::<i64>().is_ok(),
            Float | Decimal => value.parse::<f64>().is_ok(),
            Boolean => value == "true" || value == "false",
            String => value.starts_with('\''),
            // PostgreSQL reads the text, and refuses it when the migration runs.
            _ => value.starts_with('\''),
        },
    };
    if fits {
        return Ok(());
    }
    fail(
        field.line,
        format!("`{}`: that default does not fit its type", field.name),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(body: &str) -> String {
        parse(&format!("namespace shop {{\n{body}\n}}"))
            .expect_err(body)
            .to_string()
    }

    #[test]
    fn what_the_scaffold_writes_is_read() {
        let schema = parse(
            "// c\ndatasource db {\n  provider = \"postgresql\"\n  url = env(\"DATABASE_URL\")\n}\n\
             namespace notes {\n  // Models\n  model Record {\n    id      Uuid   @id\n    \
             title   String\n    version Int    @version\n  }\n}\n",
        )
        .expect("the placeholder model");
        let record = &schema.models[0];
        assert_eq!((record.table.as_str(), record.fields.len()), ("records", 3));
        assert!(record.fields[2].version);
    }

    #[test]
    fn a_mistake_is_named_with_its_line_and_never_skipped() {
        let id = "id Int @id @default(autoincrement())";
        for (body, expected) in [
            (
                "model A { id Uuid @id\n x String @uniqe }",
                "line 3: unknown attribute `@uniqe`",
            ),
            (
                "model A { id Uuid @id\n @@fulltext([id]) }",
                "line 3: unknown attribute `@@fulltext`",
            ),
            ("model A { id Uuid @id\n b Bee }", "`Bee` is neither"),
            ("model A { x Int }", "has no key"),
            (
                "model A { id Uuid @id\n x Int @ignore }",
                "every INSERT would fail",
            ),
            ("model A { id Int @id }", "add `@default(autoincrement())`"),
            (
                "model A { id Uuid @id\n n Int @default(\"x\") }",
                "does not fit",
            ),
            (
                "enum E { a }\nmodel A { id Uuid @id\n e E @default(b) }",
                "not a label",
            ),
            (
                "model A { id Uuid @id }\nmodel A { id Uuid @id }",
                "declared twice",
            ),
            (
                "model A { id Uuid @id\n @@map(\"t\") }\nmodel B { id Uuid @id\n @@map(\"t\") }",
                "`@@map`",
            ),
            (
                "model A { id Uuid @id\n @@map(\"T; DROP\") }",
                "not a lower-case",
            ),
            (
                "model A { id Uuid @id\n @@index([nope]) }",
                "no column `nope`",
            ),
            (
                "model A { id Uuid @id\n @@tenantScoped }",
                "no field `tenant`",
            ),
            ("model A { id Uuid @id\n @@softDelete }", "deletedAt"),
            (
                "model A { id Uuid @id\n a A @relation(onDelete: SetNull) }",
                "`A?`",
            ),
            (
                "model A { id Uuid @id\n xs B[] }\nmodel B { id Uuid @id }",
                "points at",
            ),
        ] {
            let found = message(body);
            assert!(found.contains(expected), "{body}\n  {found}");
        }
        assert!(parse(&format!("model A {{ {id} }}"))
            .unwrap_err()
            .message
            .contains("namespace"));
    }

    #[test]
    fn a_relation_does_not_leave_its_module() {
        let source = "namespace a { model User { id Uuid @id } enum Mood { ok } }\n\
                      namespace b { model Note { id Uuid @id\n by User } }";
        let error = parse(source).unwrap_err();
        assert_eq!(error.line, 3);
        assert!(
            error.message.contains("belongs to the module `a`"),
            "{error}"
        );
        assert!(parse(&source.replace("by User", "by Mood")).is_err());
    }
}
