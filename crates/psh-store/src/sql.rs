//! One SQL text for both backends.
//!
//! Statements are written with SQLite's `?` and `?N` placeholders and the
//! subset of SQL that SQLite and PostgreSQL read alike. Before a statement
//! runs, its placeholders become `$N`, which PostgreSQL requires and SQLite
//! also accepts. The rewrite happens once per distinct statement: the
//! result is kept for the life of the process, so these helpers hand out a
//! `'static` text and are drop-in replacements for `sqlx::query` and
//! friends.
//!
//! Statements never carry values (those are bound), so the set of distinct
//! texts is bounded by the code: fixed statements plus `IN (?, …)` lists up
//! to the largest batch the domain accepts.

use std::collections::HashMap;
use std::sync::{LazyLock, RwLock};

use sqlx::any::{AnyArguments, AnyRow};
use sqlx::query::{Query, QueryAs, QueryScalar};
use sqlx::{Any, FromRow};

static STATEMENTS: LazyLock<RwLock<HashMap<String, &'static str>>> =
    LazyLock::new(Default::default);

/// Above this many distinct statements, something builds SQL from values.
const STATEMENT_WARNING: usize = 4096;

pub(crate) fn query<'q>(sql: &str) -> Query<'q, Any, AnyArguments<'q>> {
    #[allow(clippy::disallowed_methods)]
    sqlx::query(portable(sql))
}

pub(crate) fn query_scalar<'q, O>(sql: &str) -> QueryScalar<'q, Any, O, AnyArguments<'q>>
where
    (O,): for<'r> FromRow<'r, AnyRow>,
{
    #[allow(clippy::disallowed_methods)]
    sqlx::query_scalar(portable(sql))
}

pub(crate) fn query_as<'q, O>(sql: &str) -> QueryAs<'q, Any, O, AnyArguments<'q>>
where
    O: for<'r> FromRow<'r, AnyRow>,
{
    #[allow(clippy::disallowed_methods)]
    sqlx::query_as(portable(sql))
}

/// `sql` with numbered `$N` placeholders, from the cache.
fn portable(sql: &str) -> &'static str {
    if let Some(found) = STATEMENTS
        .read()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .get(sql)
    {
        return found;
    }
    let mut statements = STATEMENTS
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(found) = statements.get(sql) {
        return found;
    }
    let rewritten: &'static str = Box::leak(number_placeholders(sql).into_boxed_str());
    statements.insert(sql.to_owned(), rewritten);
    if statements.len() == STATEMENT_WARNING {
        tracing::warn!(
            statements = STATEMENT_WARNING,
            "many distinct SQL statements; one may be built from values"
        );
    }
    rewritten
}

/// Rewrite `?` and `?N` to `$N`, numbering a bare `?` as SQLite does: one
/// more than the largest number given so far. Quoted text is left alone.
fn number_placeholders(sql: &str) -> String {
    let mut out = String::with_capacity(sql.len() + 16);
    let mut chars = sql.chars().peekable();
    let mut largest = 0u32;
    let mut quote: Option<char> = None;
    while let Some(c) = chars.next() {
        if let Some(open) = quote {
            out.push(c);
            if c == open {
                quote = None;
            }
            continue;
        }
        match c {
            '\'' | '"' => {
                quote = Some(c);
                out.push(c);
            }
            '?' => {
                let mut digits = String::new();
                while let Some(d) = chars.peek().filter(|d| d.is_ascii_digit()) {
                    digits.push(*d);
                    chars.next();
                }
                let number = if digits.is_empty() {
                    largest + 1
                } else {
                    digits.parse().expect("placeholder number")
                };
                largest = largest.max(number);
                out.push('$');
                out.push_str(&number.to_string());
            }
            _ => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::number_placeholders;

    #[test]
    fn placeholders_are_numbered_as_sqlite_numbers_them() {
        assert_eq!(
            number_placeholders("SELECT a FROM t WHERE b = ? AND c IN (?, ?)"),
            "SELECT a FROM t WHERE b = $1 AND c IN ($2, $3)"
        );
        assert_eq!(
            number_placeholders("UPDATE t SET a = ?2, b = ?1 WHERE c = ?2"),
            "UPDATE t SET a = $2, b = $1 WHERE c = $2"
        );
        assert_eq!(
            number_placeholders("SELECT ?3, ?"),
            "SELECT $3, $4",
            "a bare placeholder follows the largest number so far"
        );
        assert_eq!(
            number_placeholders("SELECT '?' || ? FROM t WHERE \"?\" = ?"),
            "SELECT '?' || $1 FROM t WHERE \"?\" = $2"
        );
    }
}
