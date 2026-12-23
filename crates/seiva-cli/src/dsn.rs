//! Database addresses: which database a DSN names, and never showing its password.

/// The database a DSN reaches, without its credentials.
#[derive(Debug, PartialEq, Eq)]
pub struct Target {
    /// `host[:port]/database`, or the file of an SQLite database.
    pub label: String,
    /// Whether it is on this machine: a loopback host, a socket or a file.
    pub local: bool,
}

fn is_local_host(host: &str) -> bool {
    let host = host.trim_start_matches('[').trim_end_matches(']');
    host.eq_ignore_ascii_case("localhost")
        || host.starts_with('/')
        || host.to_ascii_lowercase().starts_with("%2f")
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

/// Reads the target of `dsn`: a URL, or libpq's `host=… dbname=…`. `default_host` is
/// where a DSN with no host goes (`PGHOST`; without it, this machine).
///
/// # Errors
///
/// The DSN has a shape this does not know, so nobody can say what it reaches.
pub fn target(dsn: &str, default_host: Option<&str>) -> Result<Target, String> {
    let unknown = || "the database address has a form seiva cannot read".to_owned();
    let dsn = dsn.trim();
    if let Some(file) = dsn.strip_prefix("sqlite:") {
        let file = file.strip_prefix("//").unwrap_or(file);
        return Ok(Target {
            label: file.split('?').next().unwrap_or(file).to_owned(),
            local: true,
        });
    }
    let (mut host, mut port, mut database) = (String::new(), String::new(), String::new());
    let mut set = |key: &str, value: &str| match key {
        "host" | "hostaddr" => host = value.to_owned(),
        "port" => port = value.to_owned(),
        "dbname" => database = value.to_owned(),
        _ => {}
    };
    if let Some((_, rest)) = dsn.split_once("://") {
        let (rest, query) = rest.split_once('?').unwrap_or((rest, ""));
        let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
        // A raw `/`, `?` or `@` in a password would move these borders.
        if path.contains('@') || query.contains('@') {
            return Err(unknown());
        }
        let address = authority.rsplit_once('@').map_or(authority, |(_, a)| a);
        match address.rsplit_once(':') {
            Some((h, p)) if !p.contains(']') => {
                set("host", h);
                set("port", p);
            }
            _ => set("host", address),
        }
        set("dbname", path);
        // The drivers let the query override the authority.
        for pair in query.split('&') {
            if let Some((key, value)) = pair.split_once('=') {
                set(key, value);
            }
        }
    } else if dsn.contains('=') && !dsn.contains(['\'', '\\']) {
        for pair in dsn.split_whitespace() {
            let (key, value) = pair.split_once('=').ok_or_else(unknown)?;
            set(key, value);
        }
    } else {
        return Err(unknown());
    }
    if host.is_empty() {
        host = default_host.unwrap_or("localhost").to_owned();
    }
    let colon = if port.is_empty() { "" } else { ":" };
    Ok(Target {
        local: is_local_host(&host),
        label: format!("{host}{colon}{port}/{database}"),
    })
}

/// `text` with the password of every URL and `password=` replaced by `***`.
#[must_use]
pub fn redact(text: &str) -> String {
    let ends = |c: char| c.is_whitespace() || c == '\'' || c == '"';
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find("://") {
        let (head, tail) = rest.split_at(at + 3);
        out.push_str(head);
        let (url, after) = tail.split_at(tail.find(ends).unwrap_or(tail.len()));
        // The LAST `@`: a password may hold a raw `@`, `/` or `:`.
        match url.rfind('@').map(|i| url.split_at(i)) {
            Some((user, address)) if user.contains(':') => {
                out.push_str(user.split(':').next().unwrap_or_default());
                out.push_str(":***");
                out.push_str(address);
            }
            _ => out.push_str(url),
        }
        rest = after;
    }
    out.push_str(rest);

    let mut text = std::mem::take(&mut out);
    while let Some(at) = text.find("password=") {
        let (head, tail) = text.split_at(at);
        let value = &tail["password=".len()..];
        let end = value
            .find(|c: char| ends(c) || c == '&')
            .unwrap_or(value.len());
        out.push_str(head);
        out.push_str("password=***");
        text = value[end..].to_owned();
    }
    out.push_str(&text);
    out
}

/// The value `.env` text gives `var`, unquoted. The first assignment wins, as in
/// `dotenvy`; a commented line does not count.
#[must_use]
pub fn dotenv_value(contents: &str, var: &str) -> Option<String> {
    contents.lines().find_map(|line| {
        let line = line.trim_start();
        let line = line.strip_prefix("export ").unwrap_or(line).trim_start();
        let value = line
            .strip_prefix(var)?
            .trim_start()
            .strip_prefix('=')?
            .trim();
        for quote in ['"', '\''] {
            if let Some(inner) = value.strip_prefix(quote) {
                return Some(inner.split(quote).next().unwrap_or(inner).to_owned());
            }
        }
        Some(value.split(" #").next().unwrap_or(value).trim().to_owned())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_target_names_the_database_and_never_the_credentials() {
        for (dsn, label, local) in [
            (
                "postgres://u:p@localhost:5432/shop",
                "localhost:5432/shop",
                true,
            ),
            ("postgres://127.0.0.1/shop", "127.0.0.1/shop", true),
            ("postgres://u:p@[::1]:5432/shop", "[::1]:5432/shop", true),
            ("postgres:///shop", "localhost/shop", true),
            ("sqlite://data/app.db?mode=rwc", "data/app.db", true),
            (
                "host=/var/run/postgresql user=me dbname=shop",
                "/var/run/postgresql/shop",
                true,
            ),
            (
                "mysql://u:p@db.prod.example/shop",
                "db.prod.example/shop",
                false,
            ),
            // The query wins over the authority in the driver, so it must here.
            (
                "postgres://localhost/shop?host=db.prod",
                "db.prod/shop",
                false,
            ),
            (
                "postgres://localhost.evil.example/x",
                "localhost.evil.example/x",
                false,
            ),
        ] {
            let got = target(dsn, None).expect(dsn);
            assert_eq!((got.label.as_str(), got.local), (label, local), "{dsn}");
        }
        assert!(
            !target("postgres:///shop", Some("db.prod"))
                .expect("PGHOST")
                .local
        );
        assert!(target("postgres://u:p/w@db.prod/shop", None).is_err());
        assert!(target("$DB", None).is_err());
    }

    #[test]
    fn a_password_never_survives_redaction() {
        for text in [
            "postgres://app:S3cret@db/x",
            "+ tool -u 'postgres://app:S3cret@db/x' -o out",
            "postgres://app:S3cret/with@odd:S3cret@db/x and mysql://b:S3cret@h/y",
            "host=db password=S3cret dbname=x",
            "postgres://db/x?password=S3cret&sslmode=require",
        ] {
            let shown = redact(text);
            assert!(!shown.contains("S3cret"), "{shown}");
            assert!(shown.contains("***"), "{shown}");
        }
        assert_eq!(redact("see https://seiva.dev/a"), "see https://seiva.dev/a");
        assert_eq!(redact("postgres://app@db/x"), "postgres://app@db/x");
    }

    #[test]
    fn dotenv_values_are_read_as_the_tools_read_them() {
        let env = "# DATABASE_URL=no\nSHADOW_DATABASE_URL=no\nexport DATABASE_URL = \"a b\" # c\nAPP_ENV=prod # live\n";
        assert_eq!(dotenv_value(env, "DATABASE_URL").as_deref(), Some("a b"));
        assert_eq!(dotenv_value(env, "APP_ENV").as_deref(), Some("prod"));
        assert_eq!(dotenv_value(env, "NOPE"), None);
        assert_eq!(dotenv_value("DATABASE_URL_REPLICA=x", "DATABASE_URL"), None);
    }
}
