//! Matching the target app against the logins' `apps[]` and ordering the
//! rows (docs/APP-FILL.md §8). Pure functions over the secret-free index.
//!
//! A match means "the same app", never "a safe page": it is only computed for
//! targets that passed the judgement (§8.2).

use crate::signer::{link_warning, SignatureResult, Warning, WarningCode};
use crate::snapshot::FieldKind;
use serde::{Deserialize, Serialize};

/// One link on a login, the shape Akari's `cleanApp` produces.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct AppLink {
    pub exe: String,
    #[serde(default)]
    pub signer: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
}

/// One login in the `appfill/index` reply (§9.7). No secrets.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IndexItem {
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub username: String,
    #[serde(default)]
    pub host: String,
    #[serde(default)]
    pub hue: f64,
    #[serde(default)]
    pub has_password: bool,
    #[serde(default)]
    pub has_totp: bool,
    #[serde(default)]
    pub vault: Option<String>,
    #[serde(default)]
    pub apps: Vec<AppLink>,
    #[serde(default)]
    pub last_used_at: Option<f64>,
    #[serde(default)]
    pub updated_at: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Strength {
    /// Same exe, but the signer differs or is missing on either side.
    Warned,
    /// Same exe and the same signer.
    Strong,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkMatch {
    pub strength: Strength,
    pub warning: Option<Warning>,
    pub title_hit: bool,
}

/// What the target looks like to the matcher.
#[derive(Debug, Clone, Copy)]
pub struct MatchTarget<'a> {
    /// Lower-case file name.
    pub exe: &'a str,
    pub signature: &'a SignatureResult,
    pub window_title: &'a str,
}

/// §8.2 for one link. `None`: the exe differs. The title alone never matches.
pub fn match_link(link: &AppLink, target: MatchTarget<'_>) -> Option<LinkMatch> {
    if link.exe.to_lowercase() != target.exe.to_lowercase() {
        return None;
    }
    let warning = link_warning(link.signer.as_deref(), target.signature);
    let title_hit = match link.title.as_deref() {
        Some(t) if !t.is_empty() => target.window_title.to_lowercase().contains(&t.to_lowercase()),
        _ => false,
    };
    let strength = if warning.is_none() { Strength::Strong } else { Strength::Warned };
    Some(LinkMatch { strength, warning, title_hit })
}

/// The best link of a login: strong beats warned, then a title hit.
pub fn match_item(apps: &[AppLink], target: MatchTarget<'_>) -> Option<LinkMatch> {
    let mut best: Option<LinkMatch> = None;
    for m in apps.iter().filter_map(|a| match_link(a, target)) {
        let better = match &best {
            None => true,
            Some(b) => (m.strength, m.title_hit) > (b.strength, b.title_hit),
        };
        if better {
            best = Some(m);
        }
    }
    best
}

/// One row of the picker (§9.7). No secrets.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Row {
    pub id: String,
    pub title: String,
    pub username: String,
    pub host: String,
    pub hue: f64,
    pub has_password: bool,
    pub has_totp: bool,
    #[serde(rename = "match")]
    pub strength: Option<Strength>,
    pub title_hit: bool,
    /// Why a matched row is only "warned".
    pub warning: Option<WarningCode>,
    pub previous_signer: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Ranked {
    /// Linked logins first (§8.4), then every other login by recent use.
    pub rows: Vec<Row>,
    /// How many of `rows` are linked to this app.
    pub matched: usize,
}

fn recent(a: &IndexItem, b: &IndexItem) -> std::cmp::Ordering {
    // Same as the extension's `byRecent`: lastUsedAt, then updatedAt, newest first.
    let key = |it: &IndexItem| (it.last_used_at.unwrap_or(0.0), it.updated_at.unwrap_or(0.0));
    let (la, ua) = key(a);
    let (lb, ub) = key(b);
    lb.total_cmp(&la).then(ub.total_cmp(&ua))
}

/// A row is only listed if choosing it could put something into the focused
/// field (§9.4). With no field (the copy hint) everything is listed.
fn has_something_for(item: &IndexItem, field: Option<FieldKind>) -> bool {
    match field {
        Some(FieldKind::Password) => item.has_password || item.has_totp,
        Some(FieldKind::Username) => !item.username.is_empty() || item.has_password || item.has_totp,
        None => true,
    }
}

/// Matches and orders the whole index (§8.4, §8.5). `target` is `None` when
/// the app could not be identified (a copy hint for `UNVERIFIABLE`): nothing
/// is linked then, and the list is simply by recent use.
pub fn rank(items: &[IndexItem], target: Option<MatchTarget<'_>>, field: Option<FieldKind>) -> Ranked {
    let mut matched: Vec<(&IndexItem, LinkMatch)> = Vec::new();
    let mut others: Vec<&IndexItem> = Vec::new();
    for item in items.iter().filter(|it| has_something_for(it, field)) {
        match target.and_then(|t| match_item(&item.apps, t)) {
            Some(m) => matched.push((item, m)),
            None => others.push(item),
        }
    }
    matched.sort_by(|(a, ma), (b, mb)| {
        (mb.strength, mb.title_hit).cmp(&(ma.strength, ma.title_hit)).then_with(|| recent(a, b))
    });
    others.sort_by(|a, b| recent(a, b));

    let row = |item: &IndexItem, m: Option<&LinkMatch>| Row {
        id: item.id.clone(),
        title: item.title.clone(),
        username: item.username.clone(),
        host: item.host.clone(),
        hue: item.hue,
        has_password: item.has_password,
        has_totp: item.has_totp,
        strength: m.map(|m| m.strength),
        title_hit: m.is_some_and(|m| m.title_hit),
        warning: m.and_then(|m| m.warning.as_ref()).map(Warning::code),
        previous_signer: m.and_then(|m| m.warning.as_ref()).and_then(Warning::previous_signer).map(str::to_string),
    };
    let count = matched.len();
    let rows = matched.iter().map(|(it, m)| row(it, Some(m))).chain(others.iter().map(|it| row(it, None))).collect();
    Ranked { rows, matched: count }
}

/// Why "link this app" cannot be offered for a target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NotLinkable;

// The limits of Akari's `cleanApp` (extension/src/lib/vault/apps.js), counted
// in UTF-16 units like JavaScript's `length`.
const MAX_EXE: usize = 255;
const MAX_SIGNER: usize = 256;

fn utf16_len(s: &str) -> usize {
    s.encode_utf16().count()
}

/// What "link this app" stores (§8.6): built here from the snapshot, never
/// from anything the picker sends. The title is always left empty.
pub fn link_for(exe: &str, signature: &SignatureResult) -> Result<AppLink, NotLinkable> {
    let exe = exe.to_lowercase();
    let forbidden = |c: char| matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|') || c.is_control();
    if exe.is_empty() || utf16_len(&exe) > MAX_EXE || exe != exe.trim() || exe.ends_with('.') || exe.contains(forbidden)
    {
        return Err(NotLinkable);
    }
    let signer = match signature.signer() {
        None => None,
        // A name `cleanApp` would reject or change must not be stored: the
        // link would never compare equal again.
        Some(s) if s.is_empty() || s != s.trim() || utf16_len(s) > MAX_SIGNER || s.contains(char::is_control) => {
            return Err(NotLinkable)
        }
        Some(s) => Some(s.to_string()),
    };
    Ok(AppLink { exe, signer, title: None })
}

/// False when the login already has a link with the same exe and signer
/// (Akari's `sameApp`). A different signer is added next to the old one.
pub fn needs_adding(existing: &[AppLink], new: &AppLink) -> bool {
    !existing.iter().any(|a| a.exe == new.exe && a.signer == new.signer)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn link(exe: &str, signer: Option<&str>, title: Option<&str>) -> AppLink {
        AppLink { exe: exe.into(), signer: signer.map(Into::into), title: title.map(Into::into) }
    }

    fn item(id: &str, apps: Vec<AppLink>, last_used: Option<f64>, updated: Option<f64>) -> IndexItem {
        IndexItem {
            id: id.into(),
            title: format!("Title {id}"),
            username: format!("user-{id}"),
            host: String::new(),
            hue: 0.0,
            has_password: true,
            has_totp: false,
            vault: None,
            apps,
            last_used_at: last_used,
            updated_at: updated,
        }
    }

    fn target<'a>(sig: &'a SignatureResult, title: &'a str) -> MatchTarget<'a> {
        MatchTarget { exe: "example.exe", signature: sig, window_title: title }
    }

    fn ids(r: &Ranked) -> Vec<&str> {
        r.rows.iter().map(|r| r.id.as_str()).collect()
    }

    #[test]
    fn table_8_2_every_row() {
        let x = SignatureResult::ok("X");
        let y = SignatureResult::ok("Y");
        let none = SignatureResult::None;

        // exe differs: no match, whatever the signer.
        assert_eq!(match_link(&link("other.exe", Some("X"), None), target(&x, "")), None);

        // exe same, signer X / now X: strong.
        let m = match_link(&link("example.exe", Some("X"), None), target(&x, "")).unwrap();
        assert_eq!((m.strength, m.warning), (Strength::Strong, None));

        // signer X / now Y.
        let m = match_link(&link("example.exe", Some("X"), None), target(&y, "")).unwrap();
        assert_eq!(m.strength, Strength::Warned);
        assert_eq!(m.warning.unwrap().code(), WarningCode::SignerChanged);

        // signer X / now none.
        let m = match_link(&link("example.exe", Some("X"), None), target(&none, "")).unwrap();
        assert_eq!(m.strength, Strength::Warned);
        assert_eq!(m.warning.unwrap().code(), WarningCode::SignatureLost);

        // signer null / now Y.
        let m = match_link(&link("example.exe", None, None), target(&y, "")).unwrap();
        assert_eq!(m.strength, Strength::Warned);
        assert_eq!(m.warning.unwrap().code(), WarningCode::PreviouslyUnsigned);

        // signer null / now none.
        let m = match_link(&link("example.exe", None, None), target(&none, "")).unwrap();
        assert_eq!(m.strength, Strength::Warned);
        assert_eq!(m.warning.unwrap().code(), WarningCode::Unsigned);
    }

    #[test]
    fn exe_compares_whole_names_in_lower_case_and_ignores_the_title() {
        let x = SignatureResult::ok("X");
        assert!(match_link(&link("Example.EXE", Some("X"), None), target(&x, "")).is_some());
        assert!(match_link(&link("example.exe.bak", Some("X"), None), target(&x, "")).is_none());
        assert!(match_link(&link("xample.exe", Some("X"), None), target(&x, "")).is_none());
        // A link whose title is in the window title does not match on its own.
        assert!(match_link(&link("other.exe", Some("X"), Some("Sign in")), target(&x, "Example - Sign in")).is_none());
    }

    #[test]
    fn title_is_a_case_insensitive_substring() {
        let x = SignatureResult::ok("X");
        let hit = |t: Option<&str>, win: &str| {
            match_link(&link("example.exe", Some("X"), t), target(&x, win)).unwrap().title_hit
        };
        assert!(hit(Some("sign in"), "Example - Sign In"));
        assert!(!hit(Some("Settings"), "Example - Sign In"));
        assert!(!hit(None, "Example - Sign In"));
        assert!(!hit(Some(""), "Example - Sign In"));
    }

    #[test]
    fn an_item_takes_its_best_link() {
        let x = SignatureResult::ok("X");
        let apps = vec![link("example.exe", Some("Old"), None), link("example.exe", Some("X"), None)];
        assert_eq!(match_item(&apps, target(&x, "")).unwrap().strength, Strength::Strong);
        assert_eq!(match_item(&[link("a.exe", None, None)], target(&x, "")), None);
        assert_eq!(match_item(&[], target(&x, "")), None);
    }

    #[test]
    fn order_is_strength_then_title_then_recent() {
        let x = SignatureResult::ok("X");
        let strong = |t: Option<&str>| vec![link("example.exe", Some("X"), t)];
        let warned = |t: Option<&str>| vec![link("example.exe", Some("Old"), t)];
        let items = vec![
            item("warned-new", warned(None), Some(900.0), None),
            item("strong-old", strong(None), Some(100.0), None),
            item("unlinked-new", vec![], Some(950.0), None),
            item("warned-title", warned(Some("sign in")), Some(1.0), None),
            item("strong-title", strong(Some("Sign in")), Some(50.0), None),
            item("strong-new", strong(None), Some(500.0), None),
            item("unlinked-old", vec![link("other.exe", None, None)], Some(10.0), None),
        ];
        let r = rank(&items, Some(target(&x, "Example - Sign in")), Some(FieldKind::Username));
        assert_eq!(
            ids(&r),
            ["strong-title", "strong-new", "strong-old", "warned-title", "warned-new", "unlinked-new", "unlinked-old"]
        );
        assert_eq!(r.matched, 5);
        assert_eq!(r.rows[0].strength, Some(Strength::Strong));
        assert!(r.rows[0].title_hit);
        assert_eq!(r.rows[3].warning, Some(WarningCode::SignerChanged));
        assert_eq!(r.rows[3].previous_signer.as_deref(), Some("Old"));
        assert_eq!(r.rows[5].strength, None);
    }

    #[test]
    fn recent_uses_last_used_then_updated_like_by_recent() {
        let x = SignatureResult::ok("X");
        let items = vec![
            item("never-used-old", vec![], None, Some(10.0)),
            item("used", vec![], Some(5.0), Some(1.0)),
            item("never-used-new", vec![], None, Some(20.0)),
            item("nothing", vec![], None, None),
        ];
        let r = rank(&items, Some(target(&x, "")), Some(FieldKind::Username));
        assert_eq!(ids(&r), ["used", "never-used-new", "never-used-old", "nothing"]);
        assert_eq!(r.matched, 0);
    }

    #[test]
    fn rows_with_nothing_to_enter_are_left_out() {
        let x = SignatureResult::ok("X");
        let mut no_password = item("no-password", vec![], None, None);
        no_password.has_password = false;
        let mut empty = item("empty", vec![], None, None);
        empty.has_password = false;
        empty.username.clear();
        let mut totp_only = item("totp-only", vec![], None, None);
        totp_only.has_password = false;
        totp_only.username.clear();
        totp_only.has_totp = true;
        let items = vec![no_password, empty, totp_only, item("full", vec![], None, None)];

        let on_password = rank(&items, Some(target(&x, "")), Some(FieldKind::Password));
        assert_eq!(ids(&on_password), ["totp-only", "full"]);
        let on_username = rank(&items, Some(target(&x, "")), Some(FieldKind::Username));
        assert_eq!(ids(&on_username), ["no-password", "totp-only", "full"]);
        assert_eq!(rank(&items, None, None).rows.len(), 4);
    }

    #[test]
    fn without_a_target_nothing_is_linked() {
        let items = vec![item("a", vec![link("example.exe", Some("X"), None)], Some(1.0), None)];
        let r = rank(&items, None, None);
        assert_eq!(r.matched, 0);
        assert_eq!(r.rows[0].strength, None);
    }

    #[test]
    fn link_is_built_from_exe_and_signer_with_no_title() {
        let l = link_for("Example.EXE", &SignatureResult::ok("Example Corp")).unwrap();
        assert_eq!(l, link("example.exe", Some("Example Corp"), None));
        for unsigned in [SignatureResult::None, SignatureResult::Invalid, SignatureResult::Unknown] {
            assert_eq!(link_for("example.exe", &unsigned).unwrap(), link("example.exe", None, None));
        }
    }

    #[test]
    fn link_refuses_what_clean_app_would_reject() {
        let ok = SignatureResult::ok("X");
        for exe in ["", "a/b.exe", "a\\b.exe", "trailing.", " lead.exe", "bad\u{1}.exe", "q?.exe"] {
            assert_eq!(link_for(exe, &ok), Err(NotLinkable), "{exe:?}");
        }
        assert_eq!(link_for(&format!("{}.exe", "a".repeat(252)), &ok), Err(NotLinkable));
        assert!(link_for(&format!("{}.exe", "a".repeat(251)), &ok).is_ok());
        assert_eq!(link_for("a.exe", &SignatureResult::Ok("x".repeat(257))), Err(NotLinkable));
        assert_eq!(link_for("a.exe", &SignatureResult::Ok("bad\nname".into())), Err(NotLinkable));
        assert_eq!(link_for("a.exe", &SignatureResult::Ok(" padded".into())), Err(NotLinkable));
    }

    #[test]
    fn a_duplicate_is_not_added_but_a_new_signer_is() {
        let existing = vec![link("example.exe", Some("X"), Some("kept title"))];
        assert!(!needs_adding(&existing, &link("example.exe", Some("X"), None)));
        assert!(needs_adding(&existing, &link("example.exe", Some("Y"), None)));
        assert!(needs_adding(&existing, &link("example.exe", None, None)));
        assert!(needs_adding(&existing, &link("other.exe", Some("X"), None)));
        assert!(needs_adding(&[], &link("example.exe", None, None)));
    }

    #[test]
    fn index_item_reads_the_relay_shape() {
        let json = r#"{"id":"i1","title":"T","username":"u","host":"h","hue":210,"hasPassword":true,
            "hasTotp":false,"vault":"v1","apps":[{"exe":"example.exe","signer":null,"title":null}],
            "lastUsedAt":1732000000000,"updatedAt":null}"#;
        let it: IndexItem = serde_json::from_str(json).unwrap();
        assert_eq!(it.apps, [link("example.exe", None, None)]);
        assert_eq!(it.last_used_at, Some(1732000000000.0));
        assert_eq!(it.updated_at, None);
        let row = &rank(&[it], None, None).rows[0];
        let out = serde_json::to_value(row).unwrap();
        assert_eq!(out["match"], serde_json::Value::Null);
        assert_eq!(out["hasPassword"], true);
        assert_eq!(out["titleHit"], false);
    }
}
