//! `cargo xtask changelog <version> [--date YYYY-MM-DD]` and `cargo xtask changelog --check`.
//!
//! One source, two languages: every change adds `changelog.d/<pr-or-slug>.toml`; a release adds
//! `changelog.d/_release.toml` with a short summary. The tool validates the fragments, renders
//! them into `CHANGELOG.md` (English) and `CHANGELOG.nl.md` (Dutch) and
//! `target/release-notes.md` (English, Dutch in a `<details>` block), then deletes them.
//!
//! `cargo xtask advisories --check` runs `cargo deny` and checks that every ignored advisory
//! only matches the `crate@version` its reason names (#20), and that this crate@version is
//! still in `Cargo.lock`.
#![deny(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use serde::Deserialize;

const MARKER: &str = "<!-- next-release -->";

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum Kind {
    HeadsUp,
    New,
    Improved,
    Fixed,
    Security,
}

impl Kind {
    const ORDER: [Kind; 5] = [
        Kind::HeadsUp,
        Kind::New,
        Kind::Improved,
        Kind::Fixed,
        Kind::Security,
    ];

    fn heading(self, lang: Lang) -> &'static str {
        match (self, lang) {
            (Kind::HeadsUp, Lang::En) => "⚠️ Heads-up",
            (Kind::HeadsUp, Lang::Nl) => "⚠️ Let op",
            (Kind::New, Lang::En) => "✨ New",
            (Kind::New, Lang::Nl) => "✨ Nieuw",
            (Kind::Improved, Lang::En) => "👍 Improved",
            (Kind::Improved, Lang::Nl) => "👍 Verbeterd",
            (Kind::Fixed, Lang::En) => "🐛 Fixed",
            (Kind::Fixed, Lang::Nl) => "🐛 Opgelost",
            (Kind::Security, Lang::En) => "🔒 Security",
            (Kind::Security, Lang::Nl) => "🔒 Beveiliging",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Lang {
    En,
    Nl,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Text {
    summary: String,
    #[serde(default)]
    detail: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Fragment {
    #[serde(rename = "type")]
    kind: Kind,
    #[serde(default)]
    pr: Option<u32>,
    en: Text,
    nl: Text,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Tldr {
    tldr: String,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Release {
    en: Tldr,
    nl: Tldr,
}

/// Counts sentences: a terminator (`.`, `!`, `?`) followed by whitespace or the end.
fn sentence_count(s: &str) -> usize {
    let chars: Vec<char> = s.trim().chars().collect();
    let mut n = 0;
    for (i, c) in chars.iter().enumerate() {
        if matches!(c, '.' | '!' | '?') {
            let next = chars.get(i + 1);
            if next.is_none_or(|n| n.is_whitespace()) {
                n += 1;
            }
        }
    }
    n
}

fn ends_like_sentence(s: &str) -> bool {
    s.trim_end().ends_with(['.', '!', '?'])
}

fn validate_text(t: &Text, lang: &str, name: &str) -> Vec<String> {
    let mut e = Vec::new();
    let s = t.summary.trim();
    if s.is_empty() {
        e.push(format!("{name}: [{lang}] summary is empty"));
    } else if !ends_like_sentence(s) || sentence_count(s) != 1 {
        e.push(format!(
            "{name}: [{lang}] summary must be exactly one sentence"
        ));
    }
    if s.contains('\n') {
        e.push(format!("{name}: [{lang}] summary must be on one line"));
    }
    if let Some(d) = &t.detail {
        let d = d.trim();
        if d.is_empty() || !ends_like_sentence(d) || sentence_count(d) > 2 {
            e.push(format!(
                "{name}: [{lang}] detail must be one or two sentences"
            ));
        }
    }
    e
}

fn parse_fragment(name: &str, text: &str) -> Result<Fragment, Vec<String>> {
    let f: Fragment = toml::from_str(text).map_err(|e| vec![format!("{name}: {e}")])?;
    let mut errs = validate_text(&f.en, "en", name);
    errs.extend(validate_text(&f.nl, "nl", name));
    if errs.is_empty() { Ok(f) } else { Err(errs) }
}

fn parse_release(text: &str) -> Result<Release, Vec<String>> {
    let r: Release = toml::from_str(text).map_err(|e| vec![format!("_release.toml: {e}")])?;
    let mut errs = Vec::new();
    for (l, t) in [("en", &r.en.tldr), ("nl", &r.nl.tldr)] {
        if t.trim().is_empty() {
            errs.push(format!("_release.toml: [{l}] tldr is empty"));
        }
    }
    if errs.is_empty() { Ok(r) } else { Err(errs) }
}

struct Loaded {
    fragments: Vec<(String, Fragment)>,
    release: Option<Release>,
    paths: Vec<PathBuf>,
}

fn load(dir: &Path) -> Result<Loaded, Vec<String>> {
    let mut fragments = Vec::new();
    let mut release = None;
    let mut paths = Vec::new();
    let mut errs = Vec::new();
    let mut entries: Vec<PathBuf> = match fs::read_dir(dir) {
        Ok(rd) => rd.filter_map(Result::ok).map(|e| e.path()).collect(),
        Err(e) => return Err(vec![format!("{}: {e}", dir.display())]),
    };
    entries.sort();
    for p in entries {
        let Some(name) = p.file_name().and_then(|n| n.to_str()).map(str::to_owned) else {
            continue;
        };
        if p.extension().and_then(|e| e.to_str()) != Some("toml") {
            continue;
        }
        let text = match fs::read_to_string(&p) {
            Ok(t) => t,
            Err(e) => {
                errs.push(format!("{name}: {e}"));
                continue;
            }
        };
        if name == "_release.toml" {
            match parse_release(&text) {
                Ok(r) => release = Some(r),
                Err(e) => errs.extend(e),
            }
        } else {
            match parse_fragment(&name, &text) {
                Ok(f) => fragments.push((name, f)),
                Err(e) => errs.extend(e),
            }
        }
        paths.push(p);
    }
    if errs.is_empty() {
        Ok(Loaded {
            fragments,
            release,
            paths,
        })
    } else {
        Err(errs)
    }
}

fn render(
    version: &str,
    date: &str,
    lang: Lang,
    release: &Release,
    fragments: &[(String, Fragment)],
    deps: &[String],
    heading_level: usize,
) -> String {
    let h = "#".repeat(heading_level);
    let mut out = String::new();
    let _ = writeln!(out, "{h} v{version} — {date}\n");
    let (short, tldr) = match lang {
        Lang::En => ("In short", &release.en.tldr),
        Lang::Nl => ("In het kort", &release.nl.tldr),
    };
    let _ = writeln!(out, "**{short}:** {}\n", tldr.trim());
    for kind in Kind::ORDER {
        let mut items: Vec<&(String, Fragment)> =
            fragments.iter().filter(|(_, f)| f.kind == kind).collect();
        if items.is_empty() {
            continue;
        }
        items.sort_by_key(|(n, f)| (f.pr.unwrap_or(u32::MAX), n.clone()));
        let _ = writeln!(out, "{h}# {}\n", kind.heading(lang));
        for (_, f) in items {
            let t = match lang {
                Lang::En => &f.en,
                Lang::Nl => &f.nl,
            };
            let mut line = format!("- {}", t.summary.trim());
            if let Some(d) = &t.detail {
                let _ = write!(line, " {}", d.trim());
            }
            if let Some(pr) = f.pr {
                let _ = write!(line, " (#{pr})");
            }
            let _ = writeln!(out, "{line}");
        }
        out.push('\n');
    }
    if !deps.is_empty() {
        let label = match lang {
            Lang::En => format!("Under the hood: {} dependency updates", deps.len()),
            Lang::Nl => format!(
                "Onder de motorkap: {} afhankelijkheden bijgewerkt",
                deps.len()
            ),
        };
        let _ = writeln!(out, "<details><summary>{label}</summary>\n");
        for d in deps {
            let _ = writeln!(out, "- {d}");
        }
        let _ = writeln!(out, "\n</details>\n");
    }
    out
}

fn insert_into_changelog(existing: Option<String>, lang: Lang, section: &str) -> String {
    let header = match lang {
        Lang::En => format!(
            "# Changelog\n\nAll notable changes to Teams HA Link. Dutch version: [CHANGELOG.nl.md](CHANGELOG.nl.md).\n\n{MARKER}\n\n"
        ),
        Lang::Nl => format!(
            "# Wijzigingen\n\nAlle belangrijke wijzigingen in Teams HA Link. Engelse versie: [CHANGELOG.md](CHANGELOG.md).\n\n{MARKER}\n\n"
        ),
    };
    let base = existing.unwrap_or(header);
    match base.find(MARKER) {
        Some(pos) => {
            let (a, b) = base.split_at(pos + MARKER.len());
            format!("{a}\n\n{}{}", section, b.trim_start_matches('\n'))
        }
        None => format!("{base}\n{section}"),
    }
}

/// The author Dependabot commits carry. Checked as name and e-mail together; the name alone
/// is easy to copy (#20).
const DEPENDABOT_AUTHOR: (&str, &str) = (
    "dependabot[bot]",
    "49699333+dependabot[bot]@users.noreply.github.com",
);

/// A Dependabot subject that is safe to list: from Dependabot, short, and in one of the
/// exact shapes Dependabot uses (review, #49), so nothing else can end up in the changelog:
///
/// - `Bump <crate or action> from <version> to <version> [in the <group> group [across <n> directory|directories]]`
/// - `Bump the <group> group [across <n> directory|directories] with <n> update[s]`
///
/// each optionally followed by the squash-merge suffix ` (#<n>)`.
fn dependabot_subject(name: &str, email: &str, subject: &str) -> Option<String> {
    let s = subject.trim();
    let ok = (name, email) == DEPENDABOT_AUTHOR && s.chars().count() <= 200 && dependabot_shape(s);
    ok.then(|| s.to_owned())
}

/// Whether `s` has one of the subject shapes listed at [`dependabot_subject`].
fn dependabot_shape(s: &str) -> bool {
    let words: Vec<&str> = s.split(' ').collect();
    let words = match words.split_last() {
        Some((last, rest)) if pr_suffix(last) => rest,
        _ => &words[..],
    };
    match words {
        ["Bump", "the", group, "group", rest @ ..] => {
            let tail = match rest {
                ["across", n, "directory" | "directories", tail @ ..] if number(n) => tail,
                tail => tail,
            };
            plain_name(group) && matches!(tail, ["with", n, "update" | "updates"] if number(n))
        }
        ["Bump", dep, "from", old, "to", new, tail @ ..] => {
            plain_name(dep) && version_text(old) && version_text(new) && group_tail(tail)
        }
        _ => false,
    }
}

/// What may follow `Bump <name> from <v> to <v>`: nothing, or `in the <group> group`,
/// optionally followed by `across <n> directory|directories` (review L4).
fn group_tail(tail: &[&str]) -> bool {
    match tail {
        [] => true,
        ["in", "the", group, "group", rest @ ..] => {
            let across = match rest {
                [] => true,
                ["across", n, "directory" | "directories"] => number(n),
                _ => false,
            };
            plain_name(group) && across
        }
        _ => false,
    }
}

/// `(#123)`: the pull request number GitHub appends on a squash merge.
fn pr_suffix(w: &str) -> bool {
    w.strip_prefix("(#")
        .and_then(|r| r.strip_suffix(')'))
        .is_some_and(number)
}

fn number(w: &str) -> bool {
    !w.is_empty() && w.len() <= 6 && w.bytes().all(|b| b.is_ascii_digit())
}

/// A crate, action or group name: letters, digits and `-_./@`.
fn plain_name(w: &str) -> bool {
    !w.is_empty()
        && w.len() <= 100
        && w.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'/' | b'@'))
}

/// A version or git revision: starts with a digit or `v`, then letters, digits and `.-+`.
fn version_text(w: &str) -> bool {
    w.len() <= 64
        && w.bytes()
            .next()
            .is_some_and(|b| b.is_ascii_digit() || b == b'v')
        && w.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'+'))
}

/// Dependabot PR titles since the previous tag (squash-merged commit subjects).
fn dependency_updates(root: &Path) -> Vec<String> {
    let prev = Command::new("git")
        .args(["describe", "--tags", "--abbrev=0", "--match", "v*"])
        .current_dir(root)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned());
    let range = prev.map_or_else(|| "HEAD".to_owned(), |t| format!("{t}..HEAD"));
    let out = Command::new("git")
        .args(["log", &range, "--format=%an%x09%ae%x09%s"])
        .current_dir(root)
        .output();
    let Ok(out) = out else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| {
            let mut parts = l.splitn(3, '\t');
            dependabot_subject(parts.next()?, parts.next()?, parts.next()?)
        })
        .collect()
}

#[derive(Deserialize)]
struct DenyConfig {
    advisories: DenyAdvisories,
}

#[derive(Deserialize)]
struct DenyAdvisories {
    #[serde(default)]
    ignore: Vec<DenyIgnore>,
}

#[derive(Deserialize)]
struct DenyIgnore {
    id: String,
    reason: String,
}

#[derive(Deserialize)]
struct AuditConfig {
    advisories: AuditAdvisories,
}

#[derive(Deserialize)]
struct AuditAdvisories {
    #[serde(default)]
    ignore: Vec<String>,
}

/// `crate@version` at the start of an ignore reason.
fn reason_scope(reason: &str) -> Option<(String, String)> {
    let first = reason.split_whitespace().next()?;
    let (krate, version) = first.split_once('@')?;
    let version = version.trim_end_matches([':', ',', ';']);
    (!krate.is_empty() && valid_version(version)).then(|| (krate.to_owned(), version.to_owned()))
}

/// `(advisory id, crate, version)` for every "advisory ignored" note in cargo-deny's JSON
/// lines output.
fn ignored_hits(json_lines: &str) -> BTreeSet<(String, String, String)> {
    let mut hits = BTreeSet::new();
    for line in json_lines.lines() {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        let f = &v["fields"];
        if v["type"] != "diagnostic" || f["code"] != "advisory-ignored" {
            continue;
        }
        let Some(id) = f["labels"][0]["span"].as_str() else {
            continue;
        };
        for g in f["graphs"].as_array().into_iter().flatten() {
            if let (Some(n), Some(ver)) =
                (g["Krate"]["name"].as_str(), g["Krate"]["version"].as_str())
            {
                hits.insert((id.to_owned(), n.to_owned(), ver.to_owned()));
            }
        }
    }
    hits
}

/// `(crate, version)` of every package in `Cargo.lock`.
fn lock_packages(lock: &str) -> Result<BTreeSet<(String, String)>, String> {
    #[derive(Deserialize)]
    struct Lock {
        #[serde(default)]
        package: Vec<Package>,
    }
    #[derive(Deserialize)]
    struct Package {
        name: String,
        version: String,
    }
    let l: Lock = toml::from_str(lock).map_err(|e| format!("Cargo.lock: {e}"))?;
    Ok(l.package.into_iter().map(|p| (p.name, p.version)).collect())
}

/// Compares the ignore lists of `deny.toml` and `.cargo/audit.toml` with what cargo-deny
/// reports as ignored and with `Cargo.lock`.
///
/// cargo-deny only looks at the targets in `deny.toml` and, for unmaintained crates, only
/// at direct dependencies; `cargo audit` reads the whole `Cargo.lock`. So an ignore that
/// cargo-deny never hits is still needed while its crate@version is in `Cargo.lock`
/// (#77-#80); it is stale once it is gone from there too.
fn check_advisory_scope(
    deny: &DenyConfig,
    audit: &AuditConfig,
    hits: &BTreeSet<(String, String, String)>,
    lock: &BTreeSet<(String, String)>,
) -> Result<usize, Vec<String>> {
    let mut errs = Vec::new();
    let mut scopes = BTreeMap::new();
    for i in &deny.advisories.ignore {
        match reason_scope(&i.reason) {
            Some(s) => {
                scopes.insert(i.id.clone(), s);
            }
            None => errs.push(format!(
                "deny.toml: the reason for {} must start with the reviewed crate@version",
                i.id
            )),
        }
    }
    let deny_ids: BTreeSet<&String> = deny.advisories.ignore.iter().map(|i| &i.id).collect();
    let audit_ids: BTreeSet<&String> = audit.advisories.ignore.iter().collect();
    for id in deny_ids.symmetric_difference(&audit_ids) {
        errs.push(format!(
            "{id} is ignored in only one of deny.toml and .cargo/audit.toml"
        ));
    }
    for (id, krate, version) in hits {
        match scopes.get(id) {
            Some((k, v)) if k == krate && v == version => {}
            Some((k, v)) => errs.push(format!(
                "{id} also matches {krate}@{version}, but was only reviewed for {k}@{v}"
            )),
            None => errs.push(format!("{id} is ignored without a reviewed crate@version")),
        }
    }
    for (id, (k, v)) in &scopes {
        if !hits.iter().any(|(h, _, _)| h == id) && !lock.contains(&(k.clone(), v.clone())) {
            errs.push(format!(
                "{id} ({k}@{v}) no longer matches anything: remove the ignore"
            ));
        }
    }
    if errs.is_empty() {
        Ok(scopes.len())
    } else {
        Err(errs)
    }
}

fn advisories_check(root: &Path) -> Result<(), Vec<String>> {
    let read = |p: &str| fs::read_to_string(root.join(p)).map_err(|e| vec![format!("{p}: {e}")]);
    let deny: DenyConfig =
        toml::from_str(&read("deny.toml")?).map_err(|e| vec![format!("deny.toml: {e}")])?;
    let audit: AuditConfig = toml::from_str(&read(".cargo/audit.toml")?)
        .map_err(|e| vec![format!(".cargo/audit.toml: {e}")])?;
    let out = Command::new("cargo")
        .args([
            "deny",
            "--log-level",
            "info",
            "--format",
            "json",
            "check",
            "advisories",
        ])
        .current_dir(root)
        .output()
        .map_err(|e| vec![format!("could not run cargo deny: {e}")])?;
    // cargo-deny writes its diagnostics to stderr.
    let mut text = String::from_utf8_lossy(&out.stderr).into_owned();
    text.push_str(&String::from_utf8_lossy(&out.stdout));
    if !text.contains("\"type\":\"summary\"") {
        return Err(vec![
            "cargo deny produced no result (is cargo-deny installed?)".into(),
        ]);
    }
    let lock = lock_packages(&read("Cargo.lock")?).map_err(|e| vec![e])?;
    let n = check_advisory_scope(&deny, &audit, &ignored_hits(&text), &lock)?;
    println!("advisory ignores: {n} checked, each matches only its reviewed crate@version");
    Ok(())
}

fn workspace_root() -> PathBuf {
    let here = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    here.parent().map_or(here.clone(), Path::to_path_buf)
}

fn valid_version(v: &str) -> bool {
    let core = v.split(['-', '+']).next().unwrap_or("");
    let parts: Vec<&str> = core.split('.').collect();
    parts.len() == 3
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()))
}

fn valid_date(d: &str) -> bool {
    let b = d.as_bytes();
    b.len() == 10
        && b[4] == b'-'
        && b[7] == b'-'
        && d.chars()
            .enumerate()
            .all(|(i, c)| i == 4 || i == 7 || c.is_ascii_digit())
}

fn today() -> String {
    // Days since the epoch to a civil date (proleptic Gregorian, UTC).
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let days = i64::try_from(secs / 86_400).unwrap_or(0);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

fn run(args: &[String]) -> Result<(), Vec<String>> {
    let root = workspace_root();
    let dir = root.join("changelog.d");
    match args {
        [cmd, flag] if cmd == "advisories" && flag == "--check" => advisories_check(&root),
        [cmd, flag] if cmd == "changelog" && flag == "--check" => {
            let l = load(&dir)?;
            println!(
                "changelog.d: {} fragment(s) valid{}",
                l.fragments.len(),
                if l.release.is_some() { ", release summary present" } else { "" }
            );
            Ok(())
        }
        [cmd, version, rest @ ..] if cmd == "changelog" => {
            let version = version.trim_start_matches('v');
            if !valid_version(version) {
                return Err(vec![format!("invalid version '{version}'")]);
            }
            let date = match rest {
                [] => today(),
                [f, d] if f == "--date" && valid_date(d) => d.clone(),
                _ => return Err(vec!["usage: cargo xtask changelog <version> [--date YYYY-MM-DD]".into()]),
            };
            let l = load(&dir)?;
            let Some(release) = l.release else {
                return Err(vec!["changelog.d/_release.toml is missing".into()]);
            };
            if l.fragments.is_empty() {
                return Err(vec!["no changelog fragments found".into()]);
            }
            let deps = dependency_updates(&root);
            for (lang, file) in [(Lang::En, "CHANGELOG.md"), (Lang::Nl, "CHANGELOG.nl.md")] {
                let section = render(version, &date, lang, &release, &l.fragments, &deps, 2);
                let path = root.join(file);
                let existing = fs::read_to_string(&path).ok();
                let new = insert_into_changelog(existing, lang, &section);
                fs::write(&path, new).map_err(|e| vec![format!("{file}: {e}")])?;
            }
            let en = render(version, &date, Lang::En, &release, &l.fragments, &deps, 2);
            let nl = render(version, &date, Lang::Nl, &release, &l.fragments, &deps, 3);
            let notes = format!("{en}\n<details><summary>🇳🇱 Nederlands</summary>\n\n{nl}</details>\n");
            let target = root.join("target");
            fs::create_dir_all(&target).map_err(|e| vec![format!("target/: {e}")])?;
            fs::write(target.join("release-notes.md"), notes)
                .map_err(|e| vec![format!("release-notes.md: {e}")])?;
            for p in &l.paths {
                fs::remove_file(p).map_err(|e| vec![format!("{}: {e}", p.display())])?;
            }
            println!(
                "Rendered v{version} ({date}) from {} fragment(s); fragments removed.",
                l.fragments.len()
            );
            Ok(())
        }
        _ => Err(vec![
            "usage: cargo xtask changelog <version> [--date YYYY-MM-DD] | cargo xtask changelog --check | cargo xtask advisories --check"
                .into(),
        ]),
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(errs) => {
            for e in errs {
                eprintln!("error: {e}");
            }
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OK: &str = r#"
type = "fixed"
pr = 42
[en]
summary = "The tray icon no longer flickers."
detail = "It was redrawn twice. Now once."
[nl]
summary = "Het tray-icoon knippert niet meer."
"#;

    fn release() -> Release {
        toml::from_str("[en]\ntldr = \"First release.\"\n[nl]\ntldr = \"Eerste versie.\"\n")
            .unwrap()
    }

    #[test]
    fn dependabot_subjects_need_the_real_author() {
        let (n, e) = DEPENDABOT_AUTHOR;
        assert_eq!(
            dependabot_subject(n, e, "Bump serde from 1.0.1 to 1.0.2 (#50)").as_deref(),
            Some("Bump serde from 1.0.1 to 1.0.2 (#50)")
        );
        assert!(dependabot_subject("dependabot", "x@example.com", "Bump a").is_none());
        assert!(dependabot_subject(n, "x@example.com", "Bump a").is_none());
        assert!(dependabot_subject(n, e, "Add a feature").is_none());
        assert!(dependabot_subject(n, e, "Bump <img src=x>").is_none());
        assert!(dependabot_subject(n, e, "Bump [x](https://example.com)").is_none());
    }

    #[test]
    fn dependabot_subjects_must_have_an_exact_shape() {
        let (n, e) = DEPENDABOT_AUTHOR;
        let ok = |s: &str| dependabot_subject(n, e, s).is_some();
        // The shapes Dependabot uses, with and without the squash-merge suffix.
        assert!(ok("Bump serde from 1.0.1 to 1.0.2"));
        assert!(ok("Bump actions/checkout from 4.1.0 to 5.0.0 (#61)"));
        assert!(ok("Bump github/codeql-action from v3 to v4"));
        assert!(ok("Bump windows from 0.62.2 to 0.101.0-rc.1 (#7)"));
        assert!(ok("Bump the egui-stack group with 4 updates (#52)"));
        assert!(ok("Bump the cargo-minor-patch group with 1 update"));
        // A single update inside a group (review L4).
        assert!(ok(
            "Bump windows from 0.62.2 to 0.101.0 in the windows-rs group"
        ));
        assert!(ok(
            "Bump windows from 0.62.2 to 0.101.0 in the windows-rs group (#57)"
        ));
        assert!(ok(
            "Bump serde from 1.0.1 to 1.0.2 in the cargo-minor-patch group across 1 directory (#8)"
        ));
        assert!(ok(
            "Bump the actions-minor-patch group across 1 directory with 3 updates (#9)"
        ));
        // Anything else is not listed, even from the real author.
        assert!(!ok("Bump"));
        assert!(!ok("Bump serde"));
        assert!(!ok("Bump serde from 1.0.1 to 1.0.2 and more"));
        assert!(!ok("Bump serde from 1.0.1 to https://example.com"));
        assert!(!ok("Bump se*rde from 1.0.1 to 1.0.2"));
        assert!(!ok("Bump serde from 1.0.1 to 1.0.2 (#abc)"));
        assert!(!ok("Bump serde from 1.0.1 to 1.0.2  (#5)"));
        assert!(!ok("Bump the x group with many updates"));
        assert!(!ok("Bump the x group across 1 folder with 2 updates"));
        assert!(!ok(
            "Bump the x group with 2 updates, see https://example.com"
        ));
        assert!(!ok("Bump windows from 0.62.2 to 0.101.0 in the windows-rs"));
        assert!(!ok(
            "Bump windows from 0.62.2 to 0.101.0 in the windows-rs group extra"
        ));
        assert!(!ok("Bump windows from 0.62.2 to 0.101.0 in the w<b> group"));
        assert!(!ok(
            "Bump windows from 0.62.2 to 0.101.0 in the windows-rs group across many directories"
        ));
        assert!(!ok("Bump windows from 0.62.2 to 0.101.0 in /app"));
    }

    fn deny_cfg(entries: &[(&str, &str)]) -> DenyConfig {
        DenyConfig {
            advisories: DenyAdvisories {
                ignore: entries
                    .iter()
                    .map(|(id, reason)| DenyIgnore {
                        id: (*id).into(),
                        reason: (*reason).into(),
                    })
                    .collect(),
            },
        }
    }

    fn audit_cfg(ids: &[&str]) -> AuditConfig {
        AuditConfig {
            advisories: AuditAdvisories {
                ignore: ids.iter().map(|s| (*s).to_owned()).collect(),
            },
        }
    }

    fn hit(id: &str, k: &str, v: &str) -> (String, String, String) {
        (id.into(), k.into(), v.into())
    }

    #[test]
    fn advisory_ignores_are_scoped_to_one_crate_version() {
        let deny = deny_cfg(&[("RUSTSEC-1", "webpki@0.102.8 via rumqttc: unused")]);
        let audit = audit_cfg(&["RUSTSEC-1"]);
        let ok: BTreeSet<_> = [hit("RUSTSEC-1", "webpki", "0.102.8")].into();
        let lock: BTreeSet<(String, String)> = BTreeSet::new();
        assert_eq!(check_advisory_scope(&deny, &audit, &ok, &lock), Ok(1));
        // The same advisory also hits another version: not reviewed.
        let more: BTreeSet<_> = [
            hit("RUSTSEC-1", "webpki", "0.102.8"),
            hit("RUSTSEC-1", "webpki", "0.103.1"),
        ]
        .into();
        assert!(check_advisory_scope(&deny, &audit, &more, &lock).is_err());
        // Stale ignore: neither cargo-deny nor Cargo.lock has it.
        assert!(check_advisory_scope(&deny, &audit, &BTreeSet::new(), &lock).is_err());
        // Not seen by cargo-deny (other target, or unmaintained outside its scope) but
        // still in Cargo.lock, where cargo audit finds it: still needed (#77-#80).
        let in_lock: BTreeSet<_> = [("webpki".to_owned(), "0.102.8".to_owned())].into();
        assert_eq!(
            check_advisory_scope(&deny, &audit, &BTreeSet::new(), &in_lock),
            Ok(1)
        );
        // Another version in Cargo.lock does not keep it alive.
        let other: BTreeSet<_> = [("webpki".to_owned(), "0.103.1".to_owned())].into();
        assert!(check_advisory_scope(&deny, &audit, &BTreeSet::new(), &other).is_err());
        // Lists out of sync, or a reason without a scope.
        assert!(check_advisory_scope(&deny, &audit_cfg(&[]), &ok, &lock).is_err());
        let vague = deny_cfg(&[("RUSTSEC-1", "webpki via rumqttc")]);
        assert!(check_advisory_scope(&vague, &audit, &ok, &lock).is_err());
    }

    #[test]
    fn reads_packages_from_cargo_lock() {
        let lock = "version = 4\n\n[[package]]\nname = \"a\"\nversion = \"1.2.3\"\nsource = \"x\"\n\n[[package]]\nname = \"b\"\nversion = \"0.1.0\"\n";
        let p = lock_packages(lock).unwrap();
        assert!(p.contains(&("a".to_owned(), "1.2.3".to_owned())));
        assert!(p.contains(&("b".to_owned(), "0.1.0".to_owned())));
        assert_eq!(p.len(), 2);
    }

    #[test]
    fn reads_ignored_hits_from_cargo_deny_json() {
        let json = concat!(
            r#"{"fields":{"level":"INFO","message":"x"},"type":"log"}"#,
            "\n",
            r#"{"fields":{"code":"advisory-ignored","graphs":[{"Krate":{"name":"webpki","version":"0.102.8"},"parents":[]}],"labels":[{"span":"RUSTSEC-1"}],"severity":"note"},"type":"diagnostic"}"#,
            "\n",
            r#"{"fields":{"advisories":{"errors":0}},"type":"summary"}"#,
        );
        let hits = ignored_hits(json);
        assert_eq!(hits.len(), 1);
        assert!(hits.contains(&hit("RUSTSEC-1", "webpki", "0.102.8")));
        assert_eq!(
            reason_scope("webpki@0.102.8: why"),
            Some(("webpki".into(), "0.102.8".into()))
        );
        assert_eq!(reason_scope("webpki 0.102"), None);
    }

    #[test]
    fn valid_fragment() {
        let f = parse_fragment("42.toml", OK).unwrap();
        assert_eq!(f.kind, Kind::Fixed);
        assert_eq!(f.pr, Some(42));
    }

    #[test]
    fn rejects_bad_fragments() {
        let two = OK.replace(
            "The tray icon no longer flickers.",
            "It flickered. Now it does not.",
        );
        assert!(parse_fragment("x.toml", &two).is_err());
        let no_nl = "type = \"new\"\n[en]\nsummary = \"A.\"\n";
        assert!(parse_fragment("x.toml", no_nl).is_err());
        let bad_type = OK.replace("fixed", "misc");
        assert!(parse_fragment("x.toml", &bad_type).is_err());
        let no_dot = OK.replace("flickers.", "flickers");
        assert!(parse_fragment("x.toml", &no_dot).is_err());
        let long_detail = OK.replace("It was redrawn twice. Now once.", "One. Two. Three.");
        assert!(parse_fragment("x.toml", &long_detail).is_err());
        let extra = format!("{OK}\nfoo = 1\n");
        assert!(parse_fragment("x.toml", &extra).is_err());
    }

    #[test]
    fn sentences() {
        assert_eq!(sentence_count("Version 1.2 is out."), 1);
        assert_eq!(sentence_count("Works with e.g. TLS."), 2);
        assert_eq!(sentence_count("One! Two?"), 2);
    }

    #[test]
    fn render_order_and_languages() {
        let mut frags = vec![
            ("b.toml".to_owned(), parse_fragment("b.toml", OK).unwrap()),
            (
                "a.toml".to_owned(),
                parse_fragment(
                    "a.toml",
                    "type = \"new\"\n[en]\nsummary = \"New thing.\"\n[nl]\nsummary = \"Nieuw ding.\"\n",
                )
                .unwrap(),
            ),
        ];
        frags.push((
            "c.toml".to_owned(),
            parse_fragment(
                "c.toml",
                "type = \"heads-up\"\n[en]\nsummary = \"Careful.\"\n[nl]\nsummary = \"Pas op.\"\n",
            )
            .unwrap(),
        ));
        let en = render("0.1.0", "2026-12-15", Lang::En, &release(), &frags, &[], 2);
        assert!(en.starts_with("## v0.1.0 — 2026-12-15\n\n**In short:** First release."));
        let hu = en.find("Heads-up").unwrap();
        let new = en.find("✨ New").unwrap();
        let fixed = en.find("🐛 Fixed").unwrap();
        assert!(hu < new && new < fixed);
        assert!(!en.contains("Improved"));
        assert!(!en.contains("Under the hood"));
        assert!(en.contains("(#42)"));
        let nl = render(
            "0.1.0",
            "2026-12-15",
            Lang::Nl,
            &release(),
            &frags,
            &["Bump x from 1 to 2".into()],
            2,
        );
        assert!(nl.contains("**In het kort:** Eerste versie."));
        assert!(nl.contains("🐛 Opgelost"));
        assert!(nl.contains("Onder de motorkap: 1 afhankelijkheden bijgewerkt"));
    }

    #[test]
    fn changelog_insertion() {
        let first = insert_into_changelog(None, Lang::En, "## v0.1.0 — x\n\nA\n\n");
        assert!(first.starts_with("# Changelog"));
        let second = insert_into_changelog(Some(first), Lang::En, "## v0.2.0 — y\n\nB\n\n");
        let a = second.find("v0.2.0").unwrap();
        let b = second.find("v0.1.0").unwrap();
        assert!(a < b);
        assert_eq!(second.matches(MARKER).count(), 1);
    }

    #[test]
    fn versions_and_dates() {
        assert!(valid_version("0.1.0"));
        assert!(valid_version("1.2.3-rc.1"));
        assert!(!valid_version("1.2"));
        assert!(valid_date("2026-12-15"));
        assert!(!valid_date("15-12-2026"));
        assert_eq!(today().len(), 10);
    }
}
