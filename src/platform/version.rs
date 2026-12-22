/// A version as its numbers, to compare.
pub type Version = (u64, u64, u64);

/// "1.2.3" (or "v1.2.3") as its numbers.
pub fn parse(v: &str) -> Option<Version> {
    let mut n = v.strip_prefix('v').unwrap_or(v).split('.').map(|p| p.parse().ok());
    let v = (n.next()??, n.next()??, n.next()??);
    n.next().is_none().then_some(v)
}

/// This build's version.
pub fn current() -> Version {
    parse(env!("CARGO_PKG_VERSION")).unwrap_or_default()
}
