//! Library / Continue Watching / My List — local-first, synced with the
//! Stremio `libraryItem` datastore when signed in.
//!
//! Items are kept as raw JSON values with typed accessors: other
//! Stremio clients write fields we do not model (watched bitfield,
//! behaviorHints, …) and a round-trip must preserve them verbatim.
//! Semantics (stremio-core): `removed:false,temp:false` = in Library;
//! `removed:true,temp:true` = temporary tracking from playing;
//! `removed:true,temp:false` = removed/dismissed, history retained.
//! Continue Watching predicate (core): `type != "other" &&
//! (!removed || temp) && state.timeOffset > 0`, newest first.

use serde_json::{json, Map, Value};

use crate::account::{ApiError, ApiTransport};
use crate::addon::Meta;
use crate::storage;

pub const COLLECTION: &str = "libraryItem";

#[derive(Debug, Clone)]
pub struct LibraryItem {
    pub raw: Value,
}

impl LibraryItem {
    pub fn id(&self) -> &str {
        self.raw.get("_id").and_then(|v| v.as_str()).unwrap_or("")
    }
    pub fn name(&self) -> &str {
        self.raw.get("name").and_then(|v| v.as_str()).unwrap_or("")
    }
    pub fn type_(&self) -> &str {
        self.raw.get("type").and_then(|v| v.as_str()).unwrap_or("")
    }
    pub fn poster(&self) -> Option<String> {
        self.raw
            .get("poster")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string())
    }
    pub fn removed(&self) -> bool {
        self.raw
            .get("removed")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
    }
    pub fn temp(&self) -> bool {
        self.raw
            .get("temp")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
    }
    pub fn mtime_ms(&self) -> i64 {
        self.raw
            .get("_mtime")
            .and_then(|v| v.as_str())
            .map(storage::epoch_ms_from_iso)
            .unwrap_or(0)
    }
    fn state(&self) -> Option<&Map<String, Value>> {
        self.raw.get("state").and_then(|v| v.as_object())
    }
    fn state_i64(&self, key: &str) -> i64 {
        self.state()
            .and_then(|s| s.get(key))
            .and_then(|v| v.as_i64())
            .unwrap_or(0)
    }
    pub fn time_offset_ms(&self) -> i64 {
        self.state_i64("timeOffset")
    }
    pub fn duration_ms(&self) -> i64 {
        self.state_i64("duration")
    }
    pub fn video_id(&self) -> Option<String> {
        self.state()
            .and_then(|s| s.get("video_id"))
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string())
    }
    pub fn last_watched_ms(&self) -> i64 {
        self.state()
            .and_then(|s| s.get("lastWatched"))
            .and_then(|v| v.as_str())
            .map(storage::epoch_ms_from_iso)
            .unwrap_or_else(|| self.mtime_ms())
    }
    pub fn in_my_list(&self) -> bool {
        !self.removed() && !self.temp()
    }
    pub fn in_continue_watching(&self) -> bool {
        self.type_() != "other" && (!self.removed() || self.temp()) && self.time_offset_ms() > 0
    }
    pub fn progress_frac(&self) -> f32 {
        let d = self.duration_ms();
        if d > 0 {
            (self.time_offset_ms() as f32 / d as f32).clamp(0.0, 1.0)
        } else {
            0.0
        }
    }

    fn obj_mut(&mut self) -> &mut Map<String, Value> {
        if !self.raw.is_object() {
            self.raw = Value::Object(Map::new());
        }
        self.raw.as_object_mut().unwrap()
    }

    /// Bump `_mtime` to now (every local mutation, per core).
    pub fn touch(&mut self) {
        let now = storage::now_iso();
        self.obj_mut().insert("_mtime".into(), Value::String(now));
    }

    fn state_mut(&mut self) -> &mut Map<String, Value> {
        let obj = self.obj_mut();
        if !obj.get("state").map(|v| v.is_object()).unwrap_or(false) {
            obj.insert("state".into(), Value::Object(Map::new()));
        }
        obj.get_mut("state").unwrap().as_object_mut().unwrap()
    }

    pub fn set_in_my_list(&mut self, in_list: bool) {
        let obj = self.obj_mut();
        obj.insert("removed".into(), Value::Bool(!in_list));
        obj.insert("temp".into(), Value::Bool(false));
        self.touch();
    }

    pub fn set_watched(&mut self, watched: bool) {
        self.state_mut()
            .insert("flaggedWatched".into(), json!(if watched { 1 } else { 0 }));
        self.touch();
    }

    pub fn is_watched(&self) -> bool {
        self.state_i64("flaggedWatched") > 0
    }

    /// Record playback progress (ms). Keeps history fields coherent.
    pub fn record_progress(&mut self, video_id: Option<&str>, position_ms: i64, duration_ms: i64) {
        let now = storage::now_iso();
        {
            let st = self.state_mut();
            st.insert("timeOffset".into(), json!(position_ms.max(0)));
            if duration_ms > 0 {
                st.insert("duration".into(), json!(duration_ms));
            }
            st.insert("lastWatched".into(), Value::String(now.clone()));
            if let Some(vid) = video_id {
                st.insert("video_id".into(), Value::String(vid.to_string()));
            }
            // A played-but-not-saved title is temp tracking, unless it
            // is already in the library (then it stays a library item).
            let obj = self.obj_mut();
            if obj.get("removed").and_then(|v| v.as_bool()).unwrap_or(true) {
                obj.insert("removed".into(), Value::Bool(true));
                obj.insert("temp".into(), Value::Bool(true));
            }
        }
        self.touch();
    }

    /// Card meta for rows/grids (poster art; background falls back to
    /// the metahub background for tt ids so cards are wide art).
    pub fn to_meta(&self) -> Meta {
        let mut meta = Meta {
            id: self.id().to_string(),
            type_: if self.type_().is_empty() {
                "movie".into()
            } else {
                self.type_().to_string()
            },
            name: self.name().to_string(),
            poster: self.poster(),
            ..Default::default()
        };
        if self.id().starts_with("tt") {
            meta.background = Some(format!(
                "https://images.metahub.space/background/medium/{}/img",
                self.id()
            ));
            meta.logo = Some(format!(
                "https://images.metahub.space/logo/medium/{}/img",
                self.id()
            ));
        }
        meta
    }

    pub fn from_meta(meta: &Meta) -> Self {
        let now = storage::now_iso();
        LibraryItem {
            raw: json!({
                "_id": meta.id,
                "name": meta.name,
                "type": if meta.type_.is_empty() { "movie" } else { &meta.type_ },
                "poster": meta.poster.clone().unwrap_or_default(),
                "posterShape": "poster",
                "genres": meta.genres(),
                "removed": false,
                "temp": false,
                "_ctime": now,
                "_mtime": now,
                "state": {
                    "timeWatched": 0, "timeOffset": 0, "overallTimeWatched": 0,
                    "timesWatched": 0, "flaggedWatched": 0, "duration": 0,
                    "noNotif": false
                },
                "behaviorHints": {}
            }),
        }
    }
}

#[derive(Debug, Default)]
pub struct Library {
    pub items: Vec<LibraryItem>,
    /// Account id this library belongs to (None = signed-out local).
    pub owner: Option<String>,
}

impl Library {
    pub fn get(&self, id: &str) -> Option<&LibraryItem> {
        self.items.iter().find(|i| i.id() == id)
    }
    fn get_mut(&mut self, id: &str) -> Option<&mut LibraryItem> {
        self.items.iter_mut().find(|i| i.id() == id)
    }
    pub fn in_my_list(&self, id: &str) -> bool {
        self.get(id).map(|i| i.in_my_list()).unwrap_or(false)
    }

    /// Toggle My List; returns the new state. Creates the item from
    /// meta when adding a title we have never tracked.
    pub fn toggle_my_list(&mut self, meta: &Meta) -> bool {
        if let Some(item) = self.get_mut(&meta.id) {
            let now_in = !item.in_my_list();
            // Refresh display fields on re-add.
            if now_in {
                let obj = item.obj_mut();
                obj.insert("name".into(), Value::String(meta.name.clone()));
                if let Some(p) = &meta.poster {
                    obj.insert("poster".into(), Value::String(p.clone()));
                }
                if !meta.genres().is_empty() {
                    obj.insert(
                        "genres".into(),
                        Value::Array(
                            meta.genres()
                                .iter()
                                .map(|g| Value::String(g.clone()))
                                .collect(),
                        ),
                    );
                }
            }
            item.set_in_my_list(now_in);
            now_in
        } else {
            let mut item = LibraryItem::from_meta(meta);
            item.set_in_my_list(true);
            self.items.push(item);
            true
        }
    }

    pub fn my_list(&self) -> Vec<&LibraryItem> {
        let mut v: Vec<&LibraryItem> = self.items.iter().filter(|i| i.in_my_list()).collect();
        v.sort_by_key(|i| std::cmp::Reverse(i.mtime_ms()));
        v
    }

    pub fn continue_watching(&self) -> Vec<&LibraryItem> {
        let mut v: Vec<&LibraryItem> = self
            .items
            .iter()
            .filter(|i| i.in_continue_watching())
            .collect();
        v.sort_by_key(|i| std::cmp::Reverse(i.last_watched_ms()));
        v
    }

    /// Merge remote items, last-writer-wins by `_mtime`. Invalid
    /// entries are skipped, never fatal (core does the same).
    pub fn merge_remote(&mut self, remote: Vec<Value>) -> usize {
        let mut changed = 0;
        for raw in remote {
            let item = LibraryItem { raw };
            if item.id().is_empty() {
                continue;
            }
            match self.get_mut(item.id()) {
                Some(local) => {
                    if item.mtime_ms() > local.mtime_ms() {
                        *local = item;
                        changed += 1;
                    }
                }
                None => {
                    self.items.push(item);
                    changed += 1;
                }
            }
        }
        changed
    }

    /// Local items newer than the remote meta map (or absent remotely)
    /// that should be pushed. Skips `type:"other"` and removed items
    /// older than a year (core `should_sync`).
    pub fn items_to_push(&self, remote_meta: &[(String, i64)]) -> Vec<Value> {
        let year_ago = storage::now_epoch_ms() - 365 * 86_400_000;
        self.items
            .iter()
            .filter(|i| i.type_() != "other")
            .filter(|i| !(i.removed() && !i.temp() && i.mtime_ms() < year_ago))
            .filter(|i| match remote_meta.iter().find(|(id, _)| id == i.id()) {
                Some((_, remote_ms)) => i.mtime_ms() > *remote_ms,
                None => true,
            })
            .map(|i| i.raw.clone())
            .collect()
    }

    // ---- persistence (plain JSON; library holds no secrets) ----

    pub fn save(&self) {
        let doc = json!({
            "version": 1,
            "owner": self.owner,
            "items": self.items.iter().map(|i| i.raw.clone()).collect::<Vec<_>>(),
        });
        let _ = storage::save_json("library.json", &doc);
    }

    pub fn load() -> Library {
        match storage::load_json::<Value>("library.json") {
            Some(doc) => Library {
                owner: doc
                    .get("owner")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string()),
                items: doc
                    .get("items")
                    .and_then(|v| v.as_array())
                    .map(|a| {
                        a.iter()
                            .cloned()
                            .map(|raw| LibraryItem { raw })
                            .filter(|i| !i.id().is_empty())
                            .collect()
                    })
                    .unwrap_or_default(),
            },
            None => Library::default(),
        }
    }
}

// ---- datastore sync (worker-thread side) ----

/// `datastoreMeta` -> [(id, mtime epoch ms)].
pub fn parse_datastore_meta(result: &Value) -> Vec<(String, i64)> {
    result
        .as_array()
        .map(|rows| {
            rows.iter()
                .filter_map(|row| {
                    let pair = row.as_array()?;
                    let id = pair.first()?.as_str()?.to_string();
                    let ms = pair.get(1)?.as_i64()?;
                    Some((id, ms))
                })
                .collect()
        })
        .unwrap_or_default()
}

pub fn datastore_meta<T: ApiTransport>(
    t: &T,
    auth_key: &str,
) -> Result<Vec<(String, i64)>, ApiError> {
    let result = t.post(
        "datastoreMeta",
        &json!({"authKey": auth_key, "collection": COLLECTION}),
    )?;
    Ok(parse_datastore_meta(&result))
}

pub fn datastore_get<T: ApiTransport>(
    t: &T,
    auth_key: &str,
    ids: &[String],
) -> Result<Vec<Value>, ApiError> {
    let result = t.post(
        "datastoreGet",
        &json!({"authKey": auth_key, "collection": COLLECTION, "ids": ids, "all": false}),
    )?;
    Ok(result.as_array().cloned().unwrap_or_default())
}

/// Put changes, then read them back and verify the server holds our
/// `_mtime` (or newer). A put that cannot be read back is reported,
/// not assumed.
pub fn datastore_put_verified<T: ApiTransport>(
    t: &T,
    auth_key: &str,
    changes: &[Value],
) -> Result<(), ApiError> {
    if changes.is_empty() {
        return Ok(());
    }
    t.post(
        "datastorePut",
        &json!({"authKey": auth_key, "collection": COLLECTION, "changes": changes}),
    )?;
    let ids: Vec<String> = changes
        .iter()
        .filter_map(|c| c.get("_id").and_then(|v| v.as_str()).map(|s| s.to_string()))
        .collect();
    let back = datastore_get(t, auth_key, &ids)?;
    for change in changes {
        let id = change.get("_id").and_then(|v| v.as_str()).unwrap_or("");
        let want = change
            .get("_mtime")
            .and_then(|v| v.as_str())
            .map(storage::epoch_ms_from_iso)
            .unwrap_or(0);
        let got = back
            .iter()
            .find(|i| i.get("_id").and_then(|v| v.as_str()) == Some(id))
            .and_then(|i| i.get("_mtime"))
            .and_then(|v| v.as_str())
            .map(storage::epoch_ms_from_iso)
            .unwrap_or(0);
        if got < want {
            return Err(ApiError::Transport(
                "library write could not be verified on the server".into(),
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::account::mock::MockTransport;

    fn item(json: Value) -> LibraryItem {
        LibraryItem { raw: json }
    }

    #[test]
    fn continue_watching_predicate_matches_core() {
        let base = |removed: bool, temp: bool, offset: i64| {
            item(
                json!({"_id":"tt1","name":"X","type":"movie","removed":removed,"temp":temp,
                        "_mtime":"2026-12-29T10:00:00.000Z",
                        "state":{"timeOffset":offset,"duration":1000}}),
            )
        };
        assert!(base(false, false, 500).in_continue_watching());
        assert!(
            base(true, true, 500).in_continue_watching(),
            "temp tracking shows"
        );
        assert!(
            !base(true, false, 500).in_continue_watching(),
            "removed hides"
        );
        assert!(
            !base(false, false, 0).in_continue_watching(),
            "not started hides"
        );
        let other = item(
            json!({"_id":"x","type":"other","removed":false,"temp":false,
                                "state":{"timeOffset":5}}),
        );
        assert!(!other.in_continue_watching());
    }

    #[test]
    fn datastore_meta_parse_and_merge_last_writer_wins() {
        let meta = parse_datastore_meta(&json!([["tt1", 1000], ["tt2", 2000], ["bad"]]));
        assert_eq!(
            meta,
            vec![("tt1".to_string(), 1000), ("tt2".to_string(), 2000)]
        );
        let mut lib = Library::default();
        lib.items.push(item(
            json!({"_id":"tt1","name":"Old","type":"movie","removed":false,
                                   "_mtime":"2026-12-01T00:00:00.000Z","state":{}}),
        ));
        let changed = lib.merge_remote(vec![
            json!({"_id":"tt1","name":"New","type":"movie","removed":false,
                   "_mtime":"2026-12-29T00:00:00.000Z","state":{},"futureField":{"keep":true}}),
            json!({"_id":"","name":"invalid"}),
            json!({"_id":"tt2","name":"Two","type":"series","removed":false,
                   "_mtime":"2026-12-29T00:00:00.000Z","state":{}}),
        ]);
        assert_eq!(changed, 2);
        assert_eq!(lib.get("tt1").unwrap().name(), "New");
        // unknown fields preserved verbatim for round-trip
        assert_eq!(lib.get("tt1").unwrap().raw["futureField"]["keep"], true);
        // older remote does not clobber
        lib.merge_remote(vec![json!({"_id":"tt1","name":"Older","type":"movie",
            "_mtime":"2026-11-01T00:00:00.000Z","state":{}})]);
        assert_eq!(lib.get("tt1").unwrap().name(), "New");
    }

    #[test]
    fn toggle_and_push_selection() {
        let mut lib = Library::default();
        let meta = Meta {
            id: "tt1".into(),
            type_: "movie".into(),
            name: "One".into(),
            ..Default::default()
        };
        assert!(lib.toggle_my_list(&meta));
        assert!(lib.in_my_list("tt1"));
        assert!(!lib.toggle_my_list(&meta));
        assert!(!lib.in_my_list("tt1"));
        assert_eq!(lib.items_to_push(&[]).len(), 1, "absent remotely -> push");
        let now = storage::now_epoch_ms();
        assert_eq!(lib.items_to_push(&[("tt1".into(), now + 60_000)]).len(), 0);
    }

    #[test]
    fn put_is_verified_by_read_back() {
        let change = json!({"_id":"tt1","name":"One","type":"movie","removed":false,
                            "_mtime":"2026-12-29T10:00:00.000Z","state":{}});
        let mock = MockTransport::new(vec![
            ("datastorePut", Ok(json!({"success": true}))),
            ("datastoreGet", Ok(json!([change.clone()]))),
        ]);
        datastore_put_verified(&mock, "key", &[change.clone()]).unwrap();
        assert_eq!(
            mock.calls.borrow().as_slice(),
            ["datastorePut", "datastoreGet"]
        );
        // stale read-back -> error, not silent success
        let stale = json!({"_id":"tt1","_mtime":"2026-12-01T00:00:00.000Z"});
        let mock = MockTransport::new(vec![
            ("datastorePut", Ok(json!({"success": true}))),
            ("datastoreGet", Ok(json!([stale]))),
        ]);
        assert!(datastore_put_verified(&mock, "key", &[change]).is_err());
    }
}
