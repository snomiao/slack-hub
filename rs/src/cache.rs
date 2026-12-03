//! ts/cache.ts: ~/.config/slack-cli/cache.json, user id → handle (and channel
//! name → id) for an hour, keyed by workspace. Every read and write is
//! fail-soft, as there.

use crate::api::{Api, Fail};
use crate::js;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::path::PathBuf;

const TTL_MS: f64 = 60.0 * 60.0 * 1000.0;

struct Entry {
    value: Value,
    expires: f64,
}

#[derive(Default)]
struct Store {
    channels: Vec<(String, Entry)>,
    users: Vec<(String, Entry)>,
}

/// ts/cache.ts CacheKind.
#[derive(Clone, Copy)]
#[allow(dead_code)] // shared infrastructure: no native command uses it yet (P5 onwards will)
pub enum Kind {
    /// `#name` → channel id.
    Channels,
    /// user id → handle.
    Users,
}

pub struct Cache {
    path: PathBuf,
    mem: Option<Store>,
    /// ts/cache.ts `enabled`: off with `--no-cache` (todo, mytodo).
    enabled: bool,
}

fn now_ms() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_millis() as f64)
}

fn scoped(scope: &Value, key: &str) -> Option<String> {
    js::truthy(Some(scope)).then(|| format!("{}\t{key}", js::to_string(Some(scope))))
}

impl Cache {
    pub fn new(path: PathBuf) -> Cache {
        Cache { path, mem: None, enabled: true }
    }

    /// The cache after setCacheEnabled(on): with `false` (`--no-cache`)
    /// nothing is read and nothing is written.
    pub fn enabled(path: PathBuf, on: bool) -> Cache {
        Cache { path, mem: None, enabled: on }
    }

    fn load(&mut self) -> &mut Store {
        if self.mem.is_none() {
            let mut store = Store::default();
            if let Ok(text) = std::fs::read(&self.path).map(|b| String::from_utf8_lossy(&b).into_owned()) {
                if let Ok(Value::Object(raw)) = serde_json::from_str::<Value>(&text) {
                    for (kind, section) in [("channels", &mut store.channels), ("users", &mut store.users)] {
                        let Some(Value::Object(s)) = raw.get(kind) else { continue };
                        for k in js::key_order(s) {
                            let v = &s[k.as_str()];
                            if let (Some(Value::String(value)), Some(Value::Number(expires))) = (v.get("value"), v.get("expires")) {
                                section.push((k.clone(), Entry { value: Value::String(value.clone()), expires: expires.as_f64().unwrap_or(f64::NAN) }));
                            }
                        }
                    }
                }
            }
            self.mem = Some(store);
        }
        self.mem.as_mut().unwrap()
    }

    fn section(&mut self, kind: Kind) -> &mut Vec<(String, Entry)> {
        let store = self.load();
        match kind {
            Kind::Channels => &mut store.channels,
            Kind::Users => &mut store.users,
        }
    }

    /// cacheGet(kind, scope, key).
    pub fn get(&mut self, kind: Kind, scope: &Value, key: &str) -> Option<String> {
        if !self.enabled {
            return None;
        }
        let k = scoped(scope, key)?;
        let entries = self.section(kind);
        let i = entries.iter().position(|(ek, _)| *ek == k)?;
        if entries[i].1.expires <= now_ms() {
            entries.remove(i);
            return None;
        }
        entries[i].1.value.as_str().map(str::to_string)
    }

    /// cacheSet(kind, scope, key, value), then the whole store written back.
    pub fn set(&mut self, kind: Kind, scope: &Value, key: &str, value: Value) {
        if !self.enabled {
            return;
        }
        let Some(k) = scoped(scope, key) else { return };
        let expires = now_ms() + TTL_MS;
        let entries = self.section(kind);
        match entries.iter_mut().find(|(ek, _)| *ek == k) {
            Some((_, e)) => *e = Entry { value, expires },
            None => entries.push((k, Entry { value, expires })),
        }
        self.persist();
    }

    /// cacheGet("users", …).
    pub fn get_user(&mut self, scope: &Value, key: &str) -> Option<String> {
        self.get(Kind::Users, scope, key)
    }

    /// cacheSet("users", …).
    pub fn set_user(&mut self, scope: &Value, key: &str, value: Value) {
        self.set(Kind::Users, scope, key, value)
    }

    fn persist(&self) {
        let Some(store) = &self.mem else { return };
        let section = |entries: &[(String, Entry)]| {
            let mut m = Map::new();
            for (k, e) in entries {
                m.insert(k.clone(), json!({ "value": e.value, "expires": e.expires }));
            }
            Value::Object(m)
        };
        let doc = json!({ "channels": section(&store.channels), "users": section(&store.users) });
        if let Some(dir) = self.path.parent() {
            if std::fs::create_dir_all(dir).is_err() {
                return;
            }
        }
        let _ = std::fs::write(&self.path, js::stringify_pretty(&doc) + "\n");
    }
}

/// What ts/todo.ts's identity() learns from auth.test: `user_id ?? ""` and
/// `team_id ?? ""`.
#[derive(Clone)]
#[allow(dead_code)] // shared infrastructure: no native command uses it yet (P5 onwards will)
pub struct Identity {
    pub user_id: Value,
    pub team_id: Value,
}

/// ts/todo.ts's lookups: the cache, and auth.test per token, kept for the
/// process once it worked (identityMemo).
pub struct Lookups {
    pub cache: Cache,
    identity: HashMap<String, Identity>,
}

impl Lookups {
    pub fn new(cache: Cache) -> Lookups {
        Lookups { cache, identity: HashMap::new() }
    }

    /// ts/todo.ts identity(): auth.test through withRateLimitRetry, memoised.
    pub fn identity(&mut self, api: &Api, token: &str, cookie: Option<&str>) -> Result<Identity, Fail> {
        if let Some(id) = self.identity.get(token) {
            return Ok(id.clone());
        }
        let resp = api.retry("auth.test", || api.get(token, "auth.test", &[], cookie))?;
        let field = |k: &str| js::coalesce(js::get(Some(&resp), k), None).cloned().unwrap_or_else(|| Value::String(String::new()));
        let id = Identity { user_id: field("user_id"), team_id: field("team_id") };
        self.identity.insert(token.to_string(), id.clone());
        Ok(id)
    }

    /// ts/todo.ts cacheScope: the token's team id, or "" when auth.test
    /// fails (then nothing is cached). A failure the JavaScript would only
    /// see in its runtime's words is the same "" there: it is caught.
    pub fn cache_scope(&mut self, api: &Api, token: &str, cookie: Option<&str>) -> Value {
        match self.identity(api, token, cookie) {
            Ok(id) => id.team_id,
            Err(_) => Value::String(String::new()),
        }
    }
}
