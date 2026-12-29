//! Authorize each table read by the member's SELECT before it runs.

use stoolap::parser::ast::{Expression as E, FunctionCall, GroupByModifier, SelectStatement};
use stoolap::parser::{Statement, parse_sql};

/// The last three are not in the tool's description yet: a change there starts
/// each member's prompt cache again, so they go with the next one.
const TABLES: &[&str] = &[
    "messages",
    "tasks",
    "polls",
    "metrics",
    "turns",
    "openai_requests",
    "openai_spend_summary",
    "openai_session_summary",
    "renames",
    "asks",
    "refusals",
    "receipts",
    "openai_tool_calls",
    "code_calls",
];

type Checked = Result<(), String>;

pub(super) fn check(sql: &str, db: &stoolap::Database) -> Checked {
    match parse_sql(sql).map_err(|e| e.to_string())?.as_slice() {
        [Statement::Select(s)] => select(s, &mut Scope { db, names: Vec::new(), closed: None }),
        _ => Err("Run one SELECT or WITH … SELECT statement.".into()),
    }
}

fn closed(name: &str) -> String {
    match name {
        "votes" => "Votes stay hidden while a poll is open. Read the closed poll's message for its votes.".into(),
        "sessions" => "The sessions table holds private session records. Query turns for member usage.".into(),
        _ => format!("Table {name} is not open to queries. Use {}.", TABLES.join(", ")),
    }
}

struct Scope<'a> {
    db: &'a stoolap::Database,
    names: Vec<&'a str>,
    closed: Option<Vec<String>>,
}

impl<'a> Scope<'a> {
    fn bind(&mut self, name: &'a str) -> Checked {
        if !TABLES.contains(&name) {
            // If name resolution falls back to a physical source, it must
            // not find a closed table or view. Read the catalog only for WITH.
            if self.closed.is_none() {
                let mut closed = Vec::new();
                for sql in ["SHOW TABLES", "SHOW VIEWS"] {
                    for row in self.db.query(sql, ()).map_err(|e| e.to_string())? {
                        closed.push(row.and_then(|r| r.get::<String>(0)).map_err(|e| e.to_string())?);
                    }
                }
                self.closed = Some(closed);
            }
            if name.contains('.') || self.closed.as_ref().is_some_and(|list| list.iter().any(|n| n.eq_ignore_ascii_case(name))) {
                return Err(closed(name));
            }
        }
        self.names.push(name);
        Ok(())
    }
}

fn select<'a>(s: &'a SelectStatement, scope: &mut Scope<'a>) -> Checked {
    let len = scope.names.len();
    for cte in s.with.iter().flat_map(|w| &w.ctes) {
        let name = cte.name.value_lower.as_str();
        if cte.is_recursive && cte.query.with.is_none() {
            // The anchor runs before the recursive name is bound.
            member(&cte.query, scope)?;
            scope.bind(name)?;
            for op in &cte.query.set_operations {
                select(&op.right, scope)?;
            }
        } else {
            // A non-recursive CTE can only refer to earlier CTEs.
            select(&cte.query, scope)?;
            scope.bind(name)?;
        }
    }
    member(s, scope)?;
    for op in &s.set_operations {
        select(&op.right, scope)?;
    }
    scope.names.truncate(len);
    Ok(())
}

fn member<'a>(s: &'a SelectStatement, scope: &mut Scope<'a>) -> Checked {
    let sets = match &s.group_by.modifier {
        GroupByModifier::GroupingSets(sets) => sets.as_slice(),
        _ => &[],
    };
    let exprs = s
        .columns
        .iter()
        .chain(&s.distinct_on)
        .chain(s.where_clause.as_deref())
        .chain(&s.group_by.columns)
        .chain(sets.iter().flatten())
        .chain(s.having.as_deref())
        .chain(s.window_defs.iter().flat_map(|w| w.expressions()))
        .chain(s.order_by.iter().map(|o| &o.expression))
        .chain(s.limit.as_deref())
        .chain(s.offset.as_deref());
    if let Some(from) = &s.table_expr {
        source(from, scope)?;
    }
    expressions(exprs, scope)
}

fn source<'a>(e: &'a E, scope: &mut Scope<'a>) -> Checked {
    match e {
        E::TableSource(t) => {
            let name = t.name.value_lower.as_str();
            if !TABLES.contains(&name) && !scope.names.contains(&name) {
                return Err(closed(name));
            }
            if let Some(as_of) = &t.as_of {
                expression(&as_of.value, scope)?;
            }
            Ok(())
        }
        E::JoinSource(j) => {
            source(&j.left, scope)?;
            source(&j.right, scope)?;
            expressions(j.condition.as_deref(), scope)
        }
        E::SubquerySource(s) => select(&s.subquery, scope),
        E::FunctionTableSource(f) => Err(format!("Table function {} is not open to queries. Use {}.", f.function.value, TABLES.join(", "))),
        _ => Err(format!("Use a named table, CTE, or SELECT as the table source. Open tables: {}.", TABLES.join(", "))),
    }
}

fn expressions<'a>(items: impl IntoIterator<Item = &'a E>, scope: &mut Scope<'a>) -> Checked {
    items.into_iter().try_for_each(|e| expression(e, scope))
}

fn function<'a>(f: &'a FunctionCall, scope: &mut Scope<'a>) -> Checked {
    expressions(f.arguments.iter().chain(f.order_by.iter().map(|o| &o.expression)).chain(f.filter.as_deref()), scope)
}

fn expression<'a>(e: &'a E, scope: &mut Scope<'a>) -> Checked {
    match e {
        E::Prefix(e) => expression(&e.right, scope),
        E::Infix(e) => expressions([&*e.left, &*e.right], scope),
        E::List(e) => expressions(&e.elements, scope),
        E::Exists(e) => select(&e.subquery, scope),
        E::AllAny(e) => {
            expression(&e.left, scope)?;
            select(&e.subquery, scope)
        }
        E::In(e) => expressions([&*e.left, &*e.right], scope),
        E::QuantifiedSet(e) => expression(&e.left, scope),
        E::Between(e) => expressions([&*e.expr, &*e.lower, &*e.upper], scope),
        E::Like(e) => expressions([&*e.left, &*e.pattern].into_iter().chain(e.escape.as_deref()), scope),
        E::ScalarSubquery(e) => select(&e.subquery, scope),
        E::ExpressionList(e) => expressions(&e.expressions, scope),
        E::Case(e) => expressions(
            e.value.as_deref().into_iter().chain(e.when_clauses.iter().flat_map(|w| [&w.condition, &w.then_result])).chain(e.else_value.as_deref()),
            scope,
        ),
        E::Cast(e) => expression(&e.expr, scope),
        E::FunctionCall(e) => function(e, scope),
        E::Aliased(e) => expression(&e.expression, scope),
        E::Window(e) => {
            function(&e.function, scope)?;
            expressions(e.partition_by.iter().chain(e.order_by.iter().map(|o| &o.expression)).chain(e.frame.iter().flat_map(|f| f.offsets())), scope)
        }
        E::Identifier(_)
        | E::QualifiedIdentifier(_)
        | E::Column(_)
        | E::IntegerLiteral(_)
        | E::FloatLiteral(_)
        | E::StringLiteral(_)
        | E::BooleanLiteral(_)
        | E::NullLiteral(_)
        | E::IntervalLiteral(_)
        | E::Parameter(_)
        | E::Star(_)
        | E::QualifiedStar(_)
        | E::Default(_) => Ok(()),
        E::TableSource(_) | E::JoinSource(_) | E::SubquerySource(_) | E::ValuesSource(_) | E::FunctionTableSource(_) => source(e, scope),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Session;
    use stoolap::Database;

    fn session() -> (Database, Session) {
        let db = Database::open_in_memory().unwrap();
        super::super::init_schema(&db).unwrap();
        let s = Session::new(db.clone()).unwrap();
        (db, s)
    }

    #[test]
    fn the_tool_lists_and_reads_the_same_tables() {
        let (db, s) = session();
        let list: serde_json::Value = serde_json::from_str(crate::runtime::mcp::TOOLS).unwrap();
        let desc = list["tools"].as_array().unwrap().iter().find(|t| t["name"] == "query").unwrap()["description"].as_str().unwrap();
        let documented = desc.split_once("Open tables: ").unwrap().1.split_once("). ").unwrap().0;
        let names: Vec<_> = documented.split("; ").map(|entry| entry.split_once(" (").unwrap().0).collect();
        assert_eq!([&names[..], &["receipts", "openai_tool_calls", "code_calls"]].concat(), TABLES);
        for table in TABLES {
            s.query(&format!("SELECT COUNT(*) FROM \"{table}\""), 100, &mut String::new()).unwrap();
        }
        db.execute(
            "INSERT INTO openai_requests (at, name, session, turn, seq, kind, model, input, cached, output, reasoning, tries, ms) \
                    VALUES (TIMESTAMP '2026-12-02 00:00:00', 'ann', 'a', 1, 0, 'turn', 'model', 100, 75, 0, 0, 1, 1)",
            (),
        )
        .unwrap();
        let example = desc.split_once("by model: ").unwrap().1.split_once(". Use TIMESTAMP").unwrap().0;
        let mut out = String::new();
        s.query(example, 1000, &mut out).unwrap();
        assert_eq!(out, "model | cache_pct\nmodel | 75");
    }

    #[test]
    fn closed_sources_stay_closed_in_nested_selects() {
        let (db, s) = session();
        db.execute("CREATE TABLE future_private (id INTEGER)", ()).unwrap();
        db.execute("CREATE VIEW future_view AS SELECT * FROM openai_items", ()).unwrap();
        for table in ["openai_items", "openai_prompts", "openai_web", "calls", "votes", "sessions", "future_private", "future_view"] {
            for sql in [
                format!("SELECT * FROM \"{}\"", table.to_uppercase()),
                format!("SELECT * FROM messages JOIN {table} ON TRUE"),
                format!("SELECT * FROM (SELECT * FROM {table}) AS t"),
                format!("SELECT 1 WHERE EXISTS (SELECT 1 FROM {table})"),
                format!("SELECT (SELECT COUNT(*) FROM {table})"),
                format!("WITH messages AS (SELECT 1 FROM {table}) SELECT * FROM messages"),
                format!("WITH {table} AS (SELECT 1) SELECT * FROM {table}"),
                format!("SELECT 1 UNION ALL SELECT 1 FROM {table}"),
            ] {
                let err = s.query(&sql, 100, &mut String::new()).unwrap_err();
                assert!(err.to_ascii_lowercase().contains(table), "{sql}: {err}");
            }
        }
        for sql in ["SELECT * FROM GENERATE_SERIES(1, 2)", "SELECT * FROM information_schema.tables", "SELECT * FROM (VALUES (1))"] {
            assert!(s.query(sql, 100, &mut String::new()).is_err(), "{sql}");
        }
    }

    #[test]
    fn names_in_text_columns_and_ctes_are_not_table_reads() {
        let (_, s) = session();
        for sql in [
            "SELECT 'votes' AS sessions FROM messages",
            "WITH m AS (SELECT id FROM messages), n AS (SELECT id FROM m) SELECT * FROM n",
            "WITH messages AS (SELECT id FROM tasks) SELECT id FROM messages",
            "WITH RECURSIVE n(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM n WHERE x<2) SELECT * FROM n",
        ] {
            s.query(sql, 100, &mut String::new()).unwrap_or_else(|e| panic!("{sql}: {e}"));
        }
    }
}
