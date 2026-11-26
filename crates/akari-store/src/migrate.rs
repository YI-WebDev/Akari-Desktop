//! First-run "start from an Akari backup" (docs/ARCHITECTURE.md §10.1 step 5).
//!
//! The page has already opened the backup's record with the master password
//! (so it is a real Akari record of a version this app understands). Here the
//! record and the attachment boxes are stored **as they are**, only when no
//! vault exists yet, and nothing is ever deleted:
//!
//! a. A vault already exists: `CONFLICT`, nothing written.
//! b. Attachments with a bad id or box are skipped (counted).
//! c. An attachment file that already exists with the same box is left as it
//!    is (re-running the same backup, or retrying after a crash). One with a
//!    different box stops everything with `CONFLICT` before anything is written.
//! d. The record is written with "create only" (`expected_rev = 0`).
//!
//! The caller holds the store's lock for the whole call, so two migrations
//! (or a migration and a normal write) never interleave.

use serde_json::{Map, Value};

use crate::{check_value, classify_key, KeyKind, Store, StoreError, ATTACHMENT_KEY_PREFIX, VAULT_KEY};

/// Sum of all attachment boxes in one migration. Akari caps attachments at
/// 32 MiB in total, about 43 MiB as base64.
pub const MAX_ATTACHMENTS_TOTAL_BYTES: usize = 64 * 1024 * 1024;
/// Akari allows at most a few hundred attachments; this only bounds the work.
pub const MAX_ATTACHMENTS: usize = 10_000;

/// The encrypted record as Akari writes it: `{ version, kdf, wrappedKey, data }`
/// (`extension/src/lib/vault/record.js`). The crypto details are checked by
/// Akari's own code in the page before this is called.
pub fn check_record(record: &Value) -> Result<(), StoreError> {
    let obj = record.as_object().ok_or(StoreError::InvalidValue("record must be an object"))?;
    let ok = obj.get("version").is_some_and(Value::is_u64)
        && obj.get("kdf").is_some_and(Value::is_object)
        && obj.get("wrappedKey").is_some_and(Value::is_object)
        && obj.get("data").is_some_and(Value::is_object);
    if !ok {
        return Err(StoreError::InvalidValue("record must be { version, kdf, wrappedKey, data }"));
    }
    check_value(KeyKind::Vault, record).map(|_| ())
}

/// Stores the record and its attachments. Returns how many attachments were
/// skipped because their id or box was not valid.
pub fn adopt(store: &mut dyn Store, record: Value, attachments: Map<String, Value>) -> Result<usize, StoreError> {
    check_record(&record)?;
    if attachments.len() > MAX_ATTACHMENTS {
        return Err(StoreError::TooLarge);
    }

    // a.
    let current = store.rev(VAULT_KEY)?;
    if current != 0 {
        return Err(StoreError::Conflict { current });
    }

    // b. Keep only well-formed attachments.
    let mut skipped = 0usize;
    let mut total = 0usize;
    let mut valid = Vec::new();
    for (id, value) in attachments {
        let key = format!("{ATTACHMENT_KEY_PREFIX}{id}");
        match classify_key(&key).and_then(|kind| check_value(kind, &value)) {
            Ok(size) => {
                total += size;
                valid.push((key, value));
            }
            Err(_) => skipped += 1,
        }
    }
    if total > MAX_ATTACHMENTS_TOTAL_BYTES {
        return Err(StoreError::TooLarge);
    }

    // c. Check every existing file before writing anything.
    let mut to_write = Vec::new();
    for (key, value) in valid {
        let rev = store.rev(&key)?;
        if rev == 0 {
            to_write.push((key, value));
            continue;
        }
        let existing = store.get(std::slice::from_ref(&key))?;
        match existing.get(&key) {
            Some(old) if *old == value => {}
            _ => return Err(StoreError::Conflict { current: rev }),
        }
    }
    for (key, value) in to_write {
        store.set(&key, value, Some(0))?;
    }

    // d.
    store.set(VAULT_KEY, record, Some(0))?;
    Ok(skipped)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::file::tests::TempDir;
    use crate::{FileStore, MemoryStore};
    use serde_json::json;

    const ID1: &str = "0123abcd-4567-89ab-cdef-0123456789ab";
    const ID2: &str = "0123abcd-4567-89ab-cdef-0123456789ac";

    fn record() -> Value {
        json!({ "version": 1, "kdf": { "name": "PBKDF2" }, "wrappedKey": { "iv": "a", "ct": "b" }, "data": { "iv": "c", "ct": "d" } })
    }

    fn boxed(ct: &str) -> Value {
        json!({ "v": 1, "iv": "aXY=", "ct": ct })
    }

    fn atts(pairs: &[(&str, Value)]) -> Map<String, Value> {
        pairs.iter().map(|(k, v)| (k.to_string(), v.clone())).collect()
    }

    fn att_key(id: &str) -> String {
        format!("{ATTACHMENT_KEY_PREFIX}{id}")
    }

    #[test]
    fn stores_the_record_and_boxes_unchanged() {
        let mut s = MemoryStore::new();
        let skipped = adopt(&mut s, record(), atts(&[(ID1, boxed("x")), (ID2, boxed("y"))])).unwrap();
        assert_eq!(skipped, 0);
        let got = s.get(&[VAULT_KEY.into(), att_key(ID1), att_key(ID2)]).unwrap();
        assert_eq!(got[VAULT_KEY], record());
        assert_eq!(got[&att_key(ID1)], boxed("x"));
        assert_eq!(got[&att_key(ID2)], boxed("y"));
    }

    #[test]
    fn an_existing_vault_stops_before_anything_is_written() {
        let mut s = MemoryStore::new();
        s.set(VAULT_KEY, json!({ "mine": true }), None).unwrap();
        assert_eq!(adopt(&mut s, record(), atts(&[(ID1, boxed("x"))])), Err(StoreError::Conflict { current: 1 }));
        assert_eq!(s.keys(), Ok(vec![VAULT_KEY.to_string()]), "no attachment written");
        assert_eq!(s.get(&[VAULT_KEY.into()]).unwrap()[VAULT_KEY], json!({ "mine": true }));
    }

    #[test]
    fn the_same_backup_twice_conflicts_and_keeps_everything() {
        let dir = TempDir::new("migrate-twice");
        let mut s = FileStore::open(&dir.0).unwrap();
        adopt(&mut s, record(), atts(&[(ID1, boxed("x"))])).unwrap();
        assert_eq!(adopt(&mut s, record(), atts(&[(ID1, boxed("x"))])), Err(StoreError::Conflict { current: 1 }));
        assert_eq!(s.get(&[att_key(ID1)]).unwrap()[&att_key(ID1)], boxed("x"));
    }

    #[test]
    fn identical_leftover_attachments_are_reused() {
        // A previous attempt crashed after writing the attachment.
        let mut s = MemoryStore::new();
        s.set(&att_key(ID1), boxed("x"), None).unwrap();
        assert_eq!(adopt(&mut s, record(), atts(&[(ID1, boxed("x")), (ID2, boxed("y"))])), Ok(0));
        assert_eq!(s.rev(&att_key(ID1)), Ok(1), "not rewritten");
        assert_eq!(s.rev(VAULT_KEY), Ok(1));
    }

    #[test]
    fn a_different_attachment_with_the_same_id_stops_before_any_write() {
        let mut s = MemoryStore::new();
        s.set(&att_key(ID2), boxed("other"), None).unwrap();
        assert_eq!(
            adopt(&mut s, record(), atts(&[(ID1, boxed("x")), (ID2, boxed("y"))])),
            Err(StoreError::Conflict { current: 1 })
        );
        assert_eq!(s.keys(), Ok(vec![att_key(ID2)]), "ID1 was not written, the record was not written");
        assert_eq!(s.get(&[att_key(ID2)]).unwrap()[&att_key(ID2)], boxed("other"), "the existing file is unchanged");
    }

    #[test]
    fn bad_attachments_are_skipped_and_counted() {
        let mut s = MemoryStore::new();
        let skipped = adopt(
            &mut s,
            record(),
            atts(&[
                (ID1, boxed("x")),
                ("0123ABCD-4567-89ab-cdef-0123456789ab", boxed("upper")),
                ("../../evil", boxed("path")),
                (ID2, json!({ "v": 1, "iv": "a" })),
            ]),
        )
        .unwrap();
        assert_eq!(skipped, 3);
        assert_eq!(s.keys(), Ok(vec![att_key(ID1), VAULT_KEY.to_string()]));
    }

    #[test]
    fn the_record_must_look_like_an_akari_record() {
        let mut s = MemoryStore::new();
        for bad in [
            json!(null),
            json!({}),
            json!({ "version": "1", "kdf": {}, "wrappedKey": {}, "data": {} }),
            json!({ "version": 1, "kdf": {}, "wrappedKey": {} }),
            json!({ "version": 1, "kdf": {}, "wrappedKey": "x", "data": {} }),
        ] {
            assert!(matches!(adopt(&mut s, bad, Map::new()), Err(StoreError::InvalidValue(_))));
        }
        assert_eq!(s.keys(), Ok(vec![]));
    }

    #[test]
    fn too_many_attachment_bytes_are_refused() {
        let mut s = MemoryStore::new();
        let ct = "x".repeat(6 * 1024 * 1024);
        let many: Map<String, Value> =
            (0..11).map(|i| (format!("0123abcd-4567-89ab-cdef-{i:012x}"), boxed(&ct))).collect();
        assert_eq!(adopt(&mut s, record(), many), Err(StoreError::TooLarge));
        assert_eq!(s.keys(), Ok(vec![]));
    }
}
