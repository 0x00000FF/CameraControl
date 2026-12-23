//! Logins of timestamp services. The secret half never leaves the server: it is
//! shown as null next to `has_password` or `has_key`, and null in what comes
//! back means the stored one.

use crate::{
    error::{Fields, Problem, codes},
    util::tidy,
};
use cctv_core::config::{Settings, TimestampAuth, TimestampService};
use serde::de::DeserializeOwned;
use serde_json::Value;
use url::Url;

const SECRETS: [(&str, &str); 2] = [("password", "has_password"), ("key_pem", "has_key")];

fn services(v: &mut Value) -> impl Iterator<Item = &mut Value> {
    let list = v.pointer_mut("/timestamping/services");
    list.and_then(Value::as_array_mut).into_iter().flatten()
}

/// The settings as anyone but the server may see them.
pub fn shown(s: &Settings) -> Value {
    let mut v = tidy(s);
    for auth in services(&mut v).filter_map(|t| t.get_mut("auth")?.as_object_mut()) {
        for (secret, flag) in SECRETS {
            if let Some(x) = auth.get_mut(secret) {
                let there = x.as_str().is_some_and(|x| !x.is_empty());
                *x = Value::Null;
                auth.insert(flag.into(), there.into());
            }
        }
    }
    v
}

/// So that the audit log tells that a secret changed, which it does not show.
pub fn mark_replaced(shown: &mut Value, old: &Settings, new: &Settings) {
    let list = &new.timestamping.services;
    for (v, t) in services(shown).zip(list) {
        let was = old.timestamping.services.iter().find(|o| o.id == t.id);
        let was = was.and_then(|o| o.auth.as_ref()).map(secret);
        if let Some(now) = &t.auth
            && was.is_some_and(|w| w != secret(now))
        {
            v["auth"]["secret_replaced"] = true.into();
        }
    }
}

fn secret(a: &TimestampAuth) -> (&'static str, &str) {
    match a {
        TimestampAuth::Basic { password, .. } => ("password", password),
        TimestampAuth::ClientCert { key_pem, .. } => ("key_pem", key_pem),
    }
}

/// Puts the stored secret where `t` has null. Not if the address leads to
/// another server: who may change or test an address must not get at a
/// password by naming a server of their own. Returns the field if a secret is
/// needed and none is there.
fn restore(t: &mut Value, stored: &[TimestampService]) -> Option<String> {
    let origin = |u: &str| Url::parse(u.trim()).ok().map(|u| u.origin());
    let old = stored
        .iter()
        .find(|o| Some(o.id.as_str()) == t["id"].as_str());
    let old = old.filter(|o| {
        let there = origin(&o.url);
        there.is_some() && there == t["url"].as_str().and_then(origin)
    });
    let old = old.and_then(|o| o.auth.as_ref()).map(secret);
    let auth = t.get_mut("auth")?.as_object_mut()?;
    let name = match auth.get("type").and_then(Value::as_str) {
        Some("basic") => "password",
        Some("client_cert") => "key_pem",
        _ => return None,
    };
    for (_, flag) in SECRETS {
        auth.remove(flag);
    }
    if auth.get(name).is_some_and(|v| !v.is_null()) {
        return None;
    }
    let known = old.filter(|(n, _)| *n == name).map(|(_, s)| s);
    auth.insert(name.into(), known.unwrap_or_default().into());
    known.is_none().then(|| format!("auth.{name}"))
}

/// Reads JSON whose errors must not quote a secret.
fn read<T: DeserializeOwned>(v: Value) -> Result<T, Fields> {
    serde_path_to_error::deserialize(v).map_err(|e| {
        let path = e.path().to_string().replace('[', ".").replace(']', "");
        let p = if path.split('.').any(|p| p == "auth") {
            Problem::detail(codes::INVALID_VALUE, "not a login as described in API.md")
        } else {
            Problem::detail(codes::INVALID_VALUE, e.inner())
        };
        Fields::from([(path, p)])
    })
}

/// Settings from a client, with the secrets it was not shown.
pub fn read_settings(mut v: Value, old: &Settings) -> Result<Settings, Fields> {
    let stored = &old.timestamping.services;
    let missing: Fields = services(&mut v)
        .enumerate()
        .filter_map(|(i, t)| Some((i, restore(t, stored)?)))
        .map(|(i, f)| (format!("timestamping.services.{i}.{f}"), required()))
        .collect();
    let new = read(v)?;
    if missing.is_empty() {
        Ok(new)
    } else {
        Err(missing)
    }
}

/// Likewise a single service.
pub fn read_service(mut v: Value, old: &Settings) -> Result<TimestampService, Fields> {
    let missing = restore(&mut v, &old.timestamping.services);
    let new = read(v)?;
    match missing {
        None => Ok(new),
        Some(f) => Err(Fields::from([(f, required())])),
    }
}

fn required() -> Problem {
    Problem::new(codes::REQUIRED)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn stored() -> Settings {
        let s = json!({"timestamping": {"enabled": true, "services": [
            {"id": "old", "name": "old", "kind": "rfc3161", "url": "https://a.example/", "enabled": true, "ca_pem": null},
            {"id": "b", "name": "b", "kind": "rfc3161", "url": "https://b.example/tsa", "enabled": true,
             "auth": {"type": "basic", "username": "u", "password": "sesame"}},
            {"id": "c", "name": "c", "kind": "rfc3161", "url": "https://c.example/", "enabled": true,
             "auth": {"type": "client_cert", "cert_pem": "cert", "key_pem": "sesame"}},
        ]}});
        serde_json::from_value(s).unwrap()
    }
    const B: &str = "/timestamping/services/1";

    #[test]
    fn what_is_shown_comes_back_whole() {
        let s = stored();
        let v = shown(&s);
        assert!(!v.to_string().contains("sesame"));
        assert_eq!(v["timestamping"]["services"][0].get("auth"), None);
        assert_eq!(
            v.pointer(B).unwrap()["auth"],
            json!({"type": "basic", "username": "u", "password": null, "has_password": true})
        );
        assert_eq!(v["timestamping"]["services"][2]["auth"]["has_key"], true);
        assert_eq!(read_settings(v, &s).unwrap(), s);
    }

    #[test]
    fn secrets_are_kept_replaced_and_cleared() {
        let s = stored();
        let change = |f: &dyn Fn(&mut Value)| {
            let mut v = shown(&s);
            f(v.pointer_mut(B).unwrap());
            read_settings(v, &s).map(|s| s.timestamping.services[1].auth.clone())
        };
        let basic = |u: &str, p: &str| {
            Ok(Some(TimestampAuth::Basic {
                username: u.into(),
                password: p.into(),
            }))
        };
        assert_eq!(
            change(&|t| t["auth"]["username"] = "v".into()),
            basic("v", "sesame")
        );
        assert_eq!(
            change(&|t| t["url"] = "https://b.example/x".into()),
            basic("u", "sesame")
        );
        assert_eq!(
            change(&|t| t["auth"]["password"] = "new".into()),
            basic("u", "new")
        );
        assert_eq!(
            change(&|t| t["auth"]["password"] = "".into()),
            basic("u", "")
        );
        assert_eq!(change(&|t| t["auth"] = Value::Null), Ok(None));
        for url in [
            "https://evil.example/tsa",
            "http://b.example/tsa",
            "https://b.example:1/",
            "x",
        ] {
            let e = change(&|t| t["url"] = url.into()).unwrap_err();
            assert_eq!(
                e["timestamping.services.1.auth.password"].code, "required",
                "{url}"
            );
        }
        // Another service, or another kind of login.
        change(&|t| t["id"] = "c".into()).unwrap_err();
        let e = change(&|t| t["auth"] = json!({"type": "client_cert", "cert_pem": "x"}));
        assert!(
            e.unwrap_err()
                .contains_key("timestamping.services.1.auth.key_pem")
        );
    }

    #[test]
    fn errors_and_log_do_not_quote_secrets() {
        let s = stored();
        for auth in [
            json!("sesame"),
            json!({"type": "sesame"}),
            json!({"type": "basic", "username": "u", "password": ["sesame"]}),
            json!({"type": "basic", "username": "u", "password": 736_173}),
            json!({"type": "basic", "username": "u", "password": "x", "sesame": 1}),
        ] {
            let mut v = shown(&s);
            v.pointer_mut(B).unwrap()["auth"] = auth.clone();
            let one = v.pointer(B).unwrap().clone();
            let e = read_settings(v, &s).unwrap_err();
            let e = [json!(e), json!(read_service(one, &s).unwrap_err())];
            let text = json!(e).to_string();
            assert!(
                !text.contains("sesame") && !text.contains("736173"),
                "{auth}: {text}"
            );
        }
        let mut new = s.clone();
        for t in &mut new.timestamping.services[1..] {
            match t.auth.as_mut().unwrap() {
                TimestampAuth::Basic { password: x, .. }
                | TimestampAuth::ClientCert { key_pem: x, .. } => *x = "mellon".into(),
            }
        }
        let log = crate::validate::changes(&s, &new);
        let after = &log["timestamping.services"][1];
        assert_eq!(after[1]["auth"]["secret_replaced"], true);
        assert_eq!(after[2]["auth"]["secret_replaced"], true);
        let text = log.to_string();
        assert!(
            !text.contains("sesame") && !text.contains("mellon"),
            "{text}"
        );
    }
}
