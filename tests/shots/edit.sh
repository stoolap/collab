cat > lib.rs <<'EOF'
use stoolap::{Row, Value};

/// A row's integer at `i`.
fn int(r: &Row, i: usize) -> i64 {
    r.get(i).and_then(Value::as_int64).unwrap_or(0)
}

/// A row's text at `i`.
fn text(r: &Row, i: usize) -> &str {
    r.get(i).and_then(Value::as_str).unwrap_or("")
}
EOF
