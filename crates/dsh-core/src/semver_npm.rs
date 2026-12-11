use regex::Regex;
use semver::Version;
use serde::{Deserialize, Serialize};
use std::sync::OnceLock;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RangeKind {
    Dsh,
    Engine,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RangeStatus {
    Match,
    Mismatch,
    Invalid,
    Unknown,
    Undeclared,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RangeRow {
    pub name: String,
    pub range: String,
    pub version: Option<String>,
    pub kind: RangeKind,
    #[serde(default)]
    pub optional: bool,
    pub status: RangeStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Op {
    Lt,
    Lte,
    Gt,
    Gte,
    Eq,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Comparator {
    Any,
    Cmp(Op, Version),
}

#[derive(Debug, Clone)]
struct Partial {
    major: Option<u64>,
    minor: Option<u64>,
    patch: Option<u64>,
    pre: Option<String>,
}

fn hyphen_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\s+-\s+").expect("valid hyphen regex"))
}

fn space_after_op_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"([<>]=?|=|\^|~)\s+").expect("valid op regex"))
}

fn parse_u64_strict(part: &str) -> Result<Option<u64>, ()> {
    if part == "x" || part == "X" || part == "*" {
        return Ok(None);
    }
    if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
        return Err(());
    }
    if part.len() > 1 && part.starts_with('0') {
        return Err(());
    }
    part.parse::<u64>().map(Some).map_err(|_| ())
}

fn parse_partial(raw: &str) -> Result<Partial, ()> {
    let s = raw.trim().trim_start_matches(['v', 'V', '=']);
    if s.is_empty() {
        return Err(());
    }
    let (without_build, _) = match s.split_once('+') {
        Some((left, right)) => {
            if right.is_empty() {
                return Err(());
            }
            (left, Some(right))
        }
        None => (s, None),
    };
    let (core, pre) = match without_build.split_once('-') {
        Some((left, right)) => {
            if right.is_empty() {
                return Err(());
            }
            (left, Some(right.to_string()))
        }
        None => (without_build, None),
    };
    let parts: Vec<&str> = core.split('.').collect();
    if parts.is_empty() || parts.len() > 3 {
        return Err(());
    }
    let major = parse_u64_strict(parts[0])?;
    let minor = if parts.len() >= 2 {
        parse_u64_strict(parts[1])?
    } else {
        None
    };
    let patch = if parts.len() == 3 {
        parse_u64_strict(parts[2])?
    } else {
        None
    };

    if major.is_none() && (minor.is_some() || patch.is_some() || pre.is_some()) {
        return Err(());
    }
    if minor.is_none() && (patch.is_some() || pre.is_some()) {
        return Err(());
    }
    if patch.is_none() && pre.is_some() {
        return Err(());
    }

    if let Some(ref pre_str) = pre {
        let probe = format!(
            "{}.{}.{}-{}",
            major.unwrap_or(0),
            minor.unwrap_or(0),
            patch.unwrap_or(0),
            pre_str
        );
        Version::parse(&probe).map_err(|_| ())?;
    }

    Ok(Partial {
        major,
        minor,
        patch,
        pre,
    })
}

fn make_version(major: u64, minor: u64, patch: u64, pre: Option<&str>) -> Result<Version, ()> {
    let text = match pre {
        Some(p) => format!("{major}.{minor}.{patch}-{p}"),
        None => format!("{major}.{minor}.{patch}"),
    };
    Version::parse(&text).map_err(|_| ())
}

fn expand_hyphen(
    from_raw: &str,
    to_raw: &str,
    include_prerelease: bool,
) -> Result<Vec<Comparator>, ()> {
    let from = parse_partial(from_raw)?;
    let to = parse_partial(to_raw)?;
    let z = if include_prerelease { Some("0") } else { None };
    let mut out = Vec::new();

    if let Some(m) = from.major {
        let ver = match (from.minor, from.patch) {
            (None, _) => make_version(m, 0, 0, z)?,
            (Some(mi), None) => make_version(m, mi, 0, z)?,
            (Some(mi), Some(pa)) => make_version(m, mi, pa, from.pre.as_deref().or(z))?,
        };
        out.push(Comparator::Cmp(Op::Gte, ver));
    }

    if let Some(m) = to.major {
        match (to.minor, to.patch) {
            (None, _) => {
                out.push(Comparator::Cmp(
                    Op::Lt,
                    make_version(m + 1, 0, 0, Some("0"))?,
                ));
            }
            (Some(mi), None) => {
                out.push(Comparator::Cmp(
                    Op::Lt,
                    make_version(m, mi + 1, 0, Some("0"))?,
                ));
            }
            (Some(mi), Some(pa)) => {
                if to.pre.is_some() || !include_prerelease {
                    out.push(Comparator::Cmp(
                        Op::Lte,
                        make_version(m, mi, pa, to.pre.as_deref())?,
                    ));
                } else {
                    out.push(Comparator::Cmp(
                        Op::Lt,
                        make_version(m, mi, pa + 1, Some("0"))?,
                    ));
                }
            }
        }
    }

    if out.is_empty() {
        out.push(Comparator::Any);
    }
    Ok(out)
}

fn expand_comparator(token: &str, include_prerelease: bool) -> Result<Vec<Comparator>, ()> {
    let (op, rest) = if let Some(r) = token.strip_prefix(">=") {
        (">=", r)
    } else if let Some(r) = token.strip_prefix("<=") {
        ("<=", r)
    } else if let Some(r) = token.strip_prefix('>') {
        (">", r)
    } else if let Some(r) = token.strip_prefix('<') {
        ("<", r)
    } else if let Some(r) = token.strip_prefix('=') {
        ("=", r)
    } else if let Some(r) = token.strip_prefix('^') {
        ("^", r)
    } else if let Some(r) = token.strip_prefix('~') {
        ("~", r)
    } else {
        ("", token)
    };

    let p = parse_partial(rest)?;
    let z = if include_prerelease { Some("0") } else { None };
    match op {
        "^" => {
            let Some(m) = p.major else {
                return Ok(vec![Comparator::Any]);
            };
            match (p.minor, p.patch) {
                (None, _) => Ok(vec![
                    Comparator::Cmp(Op::Gte, make_version(m, 0, 0, z)?),
                    Comparator::Cmp(Op::Lt, make_version(m + 1, 0, 0, Some("0"))?),
                ]),
                (Some(mi), None) => {
                    let upper = if m == 0 {
                        make_version(0, mi + 1, 0, Some("0"))?
                    } else {
                        make_version(m + 1, 0, 0, Some("0"))?
                    };
                    Ok(vec![
                        Comparator::Cmp(Op::Gte, make_version(m, mi, 0, z)?),
                        Comparator::Cmp(Op::Lt, upper),
                    ])
                }
                (Some(mi), Some(pa)) => {
                    let lower = make_version(m, mi, pa, p.pre.as_deref())?;
                    let upper = if m > 0 {
                        make_version(m + 1, 0, 0, Some("0"))?
                    } else if mi > 0 {
                        make_version(0, mi + 1, 0, Some("0"))?
                    } else {
                        make_version(0, 0, pa + 1, Some("0"))?
                    };
                    Ok(vec![
                        Comparator::Cmp(Op::Gte, lower),
                        Comparator::Cmp(Op::Lt, upper),
                    ])
                }
            }
        }
        "~" => {
            let Some(m) = p.major else {
                return Ok(vec![Comparator::Any]);
            };
            match (p.minor, p.patch) {
                (None, _) => Ok(vec![
                    Comparator::Cmp(Op::Gte, make_version(m, 0, 0, z)?),
                    Comparator::Cmp(Op::Lt, make_version(m + 1, 0, 0, Some("0"))?),
                ]),
                (Some(mi), None) => Ok(vec![
                    Comparator::Cmp(Op::Gte, make_version(m, mi, 0, z)?),
                    Comparator::Cmp(Op::Lt, make_version(m, mi + 1, 0, Some("0"))?),
                ]),
                (Some(mi), Some(pa)) => Ok(vec![
                    Comparator::Cmp(Op::Gte, make_version(m, mi, pa, p.pre.as_deref())?),
                    Comparator::Cmp(Op::Lt, make_version(m, mi + 1, 0, Some("0"))?),
                ]),
            }
        }
        "" | "=" => match (p.major, p.minor, p.patch) {
            (None, _, _) => Ok(vec![Comparator::Any]),
            (Some(m), None, _) => Ok(vec![
                Comparator::Cmp(Op::Gte, make_version(m, 0, 0, z)?),
                Comparator::Cmp(Op::Lt, make_version(m + 1, 0, 0, Some("0"))?),
            ]),
            (Some(m), Some(mi), None) => Ok(vec![
                Comparator::Cmp(Op::Gte, make_version(m, mi, 0, z)?),
                Comparator::Cmp(Op::Lt, make_version(m, mi + 1, 0, Some("0"))?),
            ]),
            (Some(m), Some(mi), Some(pa)) => Ok(vec![Comparator::Cmp(
                Op::Eq,
                make_version(m, mi, pa, p.pre.as_deref())?,
            )]),
        },
        ">=" => match (p.major, p.minor, p.patch) {
            (None, _, _) => Ok(vec![Comparator::Any]),
            (Some(m), None, _) => Ok(vec![Comparator::Cmp(
                Op::Gte,
                make_version(m, 0, 0, z)?,
            )]),
            (Some(m), Some(mi), None) => Ok(vec![Comparator::Cmp(
                Op::Gte,
                make_version(m, mi, 0, z)?,
            )]),
            (Some(m), Some(mi), Some(pa)) => Ok(vec![Comparator::Cmp(
                Op::Gte,
                make_version(m, mi, pa, p.pre.as_deref())?,
            )]),
        },
        "<=" => match (p.major, p.minor, p.patch) {
            (None, _, _) => Ok(vec![Comparator::Any]),
            (Some(m), None, _) => Ok(vec![Comparator::Cmp(
                Op::Lt,
                make_version(m + 1, 0, 0, Some("0"))?,
            )]),
            (Some(m), Some(mi), None) => Ok(vec![Comparator::Cmp(
                Op::Lt,
                make_version(m, mi + 1, 0, Some("0"))?,
            )]),
            (Some(m), Some(mi), Some(pa)) => Ok(vec![Comparator::Cmp(
                Op::Lte,
                make_version(m, mi, pa, p.pre.as_deref())?,
            )]),
        },
        "<" => match (p.major, p.minor, p.patch) {
            (None, _, _) => Ok(vec![Comparator::Cmp(
                Op::Lt,
                make_version(0, 0, 0, Some("0"))?,
            )]),
            (Some(m), None, _) => Ok(vec![Comparator::Cmp(
                Op::Lt,
                make_version(m, 0, 0, Some("0"))?,
            )]),
            (Some(m), Some(mi), None) => Ok(vec![Comparator::Cmp(
                Op::Lt,
                make_version(m, mi, 0, Some("0"))?,
            )]),
            (Some(m), Some(mi), Some(pa)) => Ok(vec![Comparator::Cmp(
                Op::Lt,
                make_version(m, mi, pa, p.pre.as_deref())?,
            )]),
        },
        ">" => match (p.major, p.minor, p.patch) {
            (None, _, _) => Ok(vec![Comparator::Cmp(
                Op::Lt,
                make_version(0, 0, 0, Some("0"))?,
            )]),
            (Some(m), None, _) => Ok(vec![Comparator::Cmp(
                Op::Gte,
                make_version(m + 1, 0, 0, z)?,
            )]),
            (Some(m), Some(mi), None) => Ok(vec![Comparator::Cmp(
                Op::Gte,
                make_version(m, mi + 1, 0, z)?,
            )]),
            (Some(m), Some(mi), Some(pa)) => Ok(vec![Comparator::Cmp(
                Op::Gt,
                make_version(m, mi, pa, p.pre.as_deref())?,
            )]),
        },
        _ => Err(()),
    }
}

fn parse_comparator_set(raw: &str, include_prerelease: bool) -> Result<Vec<Comparator>, ()> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(vec![Comparator::Any]);
    }
    let collapsed = trimmed.split_whitespace().collect::<Vec<_>>().join(" ");
    let compact = space_after_op_regex()
        .replace_all(&collapsed, "$1")
        .into_owned();

    // Expand `A - B` hyphen ranges before tokenizing individual comparators.
    let mut expanded_tokens = Vec::new();
    let mut rest = compact.as_str();
    while let Some(m) = hyphen_regex().find(rest) {
        let before = &rest[..m.start()];
        let after = &rest[m.end()..];
        let mut before_parts: Vec<&str> = before.split_whitespace().collect();
        let left_tok = before_parts.pop().ok_or(())?;
        for tok in before_parts {
            expanded_tokens.extend(expand_comparator(tok, include_prerelease)?);
        }
        let mut after_parts = after.split_whitespace();
        let right_tok = after_parts.next().ok_or(())?;
        expanded_tokens.extend(expand_hyphen(left_tok, right_tok, include_prerelease)?);
        let consumed_after = right_tok.len();
        rest = after[consumed_after..].trim_start();
    }
    for tok in rest.split_whitespace() {
        expanded_tokens.extend(expand_comparator(tok, include_prerelease)?);
    }

    if expanded_tokens.is_empty() {
        return Ok(vec![Comparator::Any]);
    }
    Ok(expanded_tokens)
}

fn parse_range(range: &str, kind: RangeKind) -> Result<(Vec<Vec<Comparator>>, bool), ()> {
    let effective = if kind == RangeKind::Dsh
        && matches!(range, "workspace:*" | "workspace:^" | "workspace:~")
    {
        "*"
    } else {
        range
    };
    let include_prerelease = kind == RangeKind::Dsh;
    let mut sets = Vec::new();
    for segment in effective.split("||") {
        sets.push(parse_comparator_set(segment, include_prerelease)?);
    }
    Ok((sets, include_prerelease))
}

fn comparator_matches(cmp: &Comparator, ver: &Version) -> bool {
    match cmp {
        Comparator::Any => true,
        Comparator::Cmp(op, target) => match op {
            Op::Lt => ver < target,
            Op::Lte => ver <= target,
            Op::Gt => ver > target,
            Op::Gte => ver >= target,
            Op::Eq => ver == target,
        },
    }
}

fn set_matches(set: &[Comparator], ver: &Version, include_prerelease: bool) -> bool {
    if !set.iter().all(|c| comparator_matches(c, ver)) {
        return false;
    }
    if ver.pre.is_empty() || include_prerelease {
        return true;
    }
    // node-semver rule when includePrerelease is false: a prerelease version
    // matches a comparator set only if at least one comparator in the set has a
    // prerelease tag with the exact same (major, minor, patch) tuple.
    set.iter().any(|c| match c {
        Comparator::Any => false,
        Comparator::Cmp(_, target) => {
            !target.pre.is_empty()
                && target.major == ver.major
                && target.minor == ver.minor
                && target.patch == ver.patch
        }
    })
}

pub fn evaluate_range(range: &str, version: Option<&str>, kind: RangeKind) -> RangeStatus {
    let Ok((sets, include_prerelease)) = parse_range(range, kind) else {
        return RangeStatus::Invalid;
    };
    let Some(ver_str) = version else {
        return RangeStatus::Unknown;
    };
    let trimmed = ver_str.trim().trim_start_matches(['v', 'V']);
    let Ok(ver) = Version::parse(trimmed) else {
        return RangeStatus::Unknown;
    };
    if sets
        .iter()
        .any(|set| set_matches(set, &ver, include_prerelease))
    {
        RangeStatus::Match
    } else {
        RangeStatus::Mismatch
    }
}

pub fn check_ranges(rows: &mut [RangeRow]) {
    for row in rows {
        row.status = evaluate_range(&row.range, row.version.as_deref(), row.kind);
    }
}

pub fn compatibility(rows: &[RangeRow]) -> RangeStatus {
    let dsh: Vec<&RangeRow> = rows.iter().filter(|r| r.kind == RangeKind::Dsh).collect();
    if dsh.is_empty() {
        return RangeStatus::Undeclared;
    }
    for status in [
        RangeStatus::Invalid,
        RangeStatus::Mismatch,
        RangeStatus::Unknown,
    ] {
        if dsh.iter().any(|r| r.status == status) {
            return status;
        }
    }
    RangeStatus::Match
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn npm_semver_cases() {
        let cases = [
            ("^0.1.5-rc.1", Some("0.1.7-rc.2"), RangeKind::Dsh, RangeStatus::Match),
            ("^0.1.5-rc.1", Some("0.2.0-rc.1"), RangeKind::Dsh, RangeStatus::Mismatch),
            ("^0.1.5-rc.1", Some("0.1.5-rc.0"), RangeKind::Dsh, RangeStatus::Mismatch),
            ("^0.0.3-beta", Some("0.0.3"), RangeKind::Dsh, RangeStatus::Match),
            ("^0.0.3-beta", Some("0.0.4-alpha"), RangeKind::Dsh, RangeStatus::Mismatch),
            ("~0.1.5-rc.1", Some("0.1.7-rc.2"), RangeKind::Dsh, RangeStatus::Match),
            ("~0.1.5-rc.1", Some("0.2.0-rc.1"), RangeKind::Dsh, RangeStatus::Mismatch),
            (">=0.1.5 <0.2.0", Some("0.1.7-rc.2"), RangeKind::Dsh, RangeStatus::Match),
            (">=0.1.5 <0.2.0", Some("0.2.0-rc.1"), RangeKind::Dsh, RangeStatus::Match),
            ("^0.1.7-rc.1", Some("0.1.5-rc.1"), RangeKind::Dsh, RangeStatus::Mismatch),
            ("0.1.5-rc.1 || 0.1.2-rc.1", Some("0.1.7-rc.2"), RangeKind::Dsh, RangeStatus::Mismatch),
            ("workspace:^", Some("0.1.5-rc.1"), RangeKind::Dsh, RangeStatus::Match),
            ("workspace:*", Some("0.1.5-rc.1"), RangeKind::Dsh, RangeStatus::Match),
            ("workspace:~", Some("0.1.5-rc.1"), RangeKind::Dsh, RangeStatus::Match),
            ("nonsense!", Some("0.1.5-rc.1"), RangeKind::Dsh, RangeStatus::Invalid),
            ("nonsense!", None, RangeKind::Dsh, RangeStatus::Invalid),
            (">=0.1.5", None, RangeKind::Dsh, RangeStatus::Unknown),
            ("*", Some("0.1.5-rc.1"), RangeKind::Dsh, RangeStatus::Match),
            ("", Some("0.1.5-rc.1"), RangeKind::Dsh, RangeStatus::Match),
            ("*", Some("0.1.5-rc.1"), RangeKind::Engine, RangeStatus::Mismatch),
            (">=20", Some("22.1.0"), RangeKind::Engine, RangeStatus::Match),
            (">=20", Some("22.1.0-rc.1"), RangeKind::Engine, RangeStatus::Mismatch),
            (">=24", Some("22.1.0"), RangeKind::Engine, RangeStatus::Mismatch),
            ("^18", Some("18.2.0"), RangeKind::Engine, RangeStatus::Match),
            ("20.x", Some("20.5.0"), RangeKind::Engine, RangeStatus::Match),
            ("1.2.3 - 2.3.4", Some("2.0.0"), RangeKind::Engine, RangeStatus::Match),
            ("1.2.3 - 2.3.4", Some("1.2.3-alpha"), RangeKind::Dsh, RangeStatus::Match),
            ("1.2.3 - 2.3.4", Some("2.3.5-alpha"), RangeKind::Dsh, RangeStatus::Mismatch),
            ("1.2 - 2.3", Some("2.4.0"), RangeKind::Engine, RangeStatus::Mismatch),
            ("1.2 - 2.3", Some("2.3.9"), RangeKind::Engine, RangeStatus::Match),
            (">20", Some("21.0.0-alpha"), RangeKind::Dsh, RangeStatus::Match),
            ("~1.2", Some("1.2.0-alpha"), RangeKind::Dsh, RangeStatus::Match),
            ("^1.2", Some("1.2.0-alpha"), RangeKind::Dsh, RangeStatus::Match),
            ("1.2", Some("1.2.0-alpha"), RangeKind::Dsh, RangeStatus::Match),
            ("^0.1.5", Some("0.1.5-alpha"), RangeKind::Dsh, RangeStatus::Mismatch),
            (">=0.1.5", Some("0.1.5-alpha"), RangeKind::Dsh, RangeStatus::Mismatch),
            (">= 1.0.0 < 2.0.0", Some("1.5.0"), RangeKind::Dsh, RangeStatus::Match),
        ];

        for (range, ver, kind, expected) in cases {
            let actual = evaluate_range(range, ver, kind);
            assert_eq!(
                actual, expected,
                "failed for range={range:?} version={ver:?} kind={kind:?}"
            );
        }
    }

    #[test]
    fn compatibility_precedence() {
        assert_eq!(compatibility(&[]), RangeStatus::Undeclared);
        let make = |kind, status| RangeRow {
            name: "x".into(),
            range: "*".into(),
            version: None,
            kind,
            optional: false,
            status,
            reason: None,
        };
        assert_eq!(
            compatibility(&[make(RangeKind::Other, RangeStatus::Invalid)]),
            RangeStatus::Undeclared
        );
        assert_eq!(
            compatibility(&[
                make(RangeKind::Dsh, RangeStatus::Match),
                make(RangeKind::Dsh, RangeStatus::Unknown),
                make(RangeKind::Dsh, RangeStatus::Mismatch),
                make(RangeKind::Dsh, RangeStatus::Invalid),
            ]),
            RangeStatus::Invalid
        );
        assert_eq!(
            compatibility(&[
                make(RangeKind::Dsh, RangeStatus::Match),
                make(RangeKind::Dsh, RangeStatus::Unknown),
                make(RangeKind::Dsh, RangeStatus::Mismatch),
            ]),
            RangeStatus::Mismatch
        );
        assert_eq!(
            compatibility(&[
                make(RangeKind::Dsh, RangeStatus::Match),
                make(RangeKind::Dsh, RangeStatus::Unknown),
            ]),
            RangeStatus::Unknown
        );
        assert_eq!(
            compatibility(&[make(RangeKind::Dsh, RangeStatus::Match)]),
            RangeStatus::Match
        );
    }
}
