//! Read-only device metadata projected from the existing kit-status snapshot.
use crate::status::Snapshot;
use serde_json::{Value, json};
use std::collections::HashSet;

pub fn view(snap: &Snapshot) -> Value {
    let data = snap.data.as_deref().unwrap_or(&Value::Null);
    snapshot(data, snap.fetched_at, snap.error.is_none())
}

pub(crate) fn snapshot(data: &Value, fetched_at: f64, ok: bool) -> Value {
    device_view(fetched_at, ok, devices(data))
}

pub(crate) fn device_view(fetched_at: f64, ok: bool, devices: Vec<Value>) -> Value {
    json!({"ok": ok, "fetched_at": fetched_at, "devices": devices})
}

pub(crate) fn devices(data: &Value) -> Vec<Value> {
    let machines = data["machines"].as_array().map_or(&[][..], Vec::as_slice);
    let mut names = HashSet::new();
    let from_machines = machines.iter().filter_map(|machine| Some((machine["name"].as_str()?, machine)));
    let from_hosts = data["hosts"].as_object().into_iter().flatten().map(|(name, host)| (name.as_str(), host));
    let mut rows: Vec<_> = from_machines.chain(from_hosts)
        .filter(|(name, _)| !name.is_empty() && names.insert(*name))
        .collect();
    if rows.is_empty() {
        rows.extend(data["env"].as_object().into_iter().flatten()
            .map(|(name, _)| (name.as_str(), &Value::Null)));
    }
    rows.into_iter().map(|(name, host)| device(name, host, &data["env"][name])).collect()
}

fn device(name: &str, host: &Value, env: &Value) -> Value {
    let online = host["reachable"].as_bool().or_else(|| host["online"].as_bool());
    let disks: Vec<_> = env["disks"].as_array().into_iter().flatten().filter_map(disk).collect();
    projected_device(name, online, host["self"] == true, env["collected_at"].as_f64().or_else(|| env["ts"].as_f64()), &disks)
}

pub(crate) fn projected_device(name: &str, online: Option<bool>, hub: bool, collected_at: Option<f64>, disks: &[Value]) -> Value {
    let status = match online { Some(true) => "online", Some(false) => "offline", None => "unknown" };
    json!({"name": name, "status": status, "hub": hub, "collected_at": collected_at, "disks": disks})
}

pub(crate) fn disk(row: &Value) -> Option<Value> {
    let mount = row["mount"].as_str()?;
    let measured = row.get("used_pct").and_then(Value::as_f64).or_else(|| {
        Some(100.0 * row["used"].as_f64()? / row["total"].as_f64()?)
    });
    let used_pct = measured.filter(|v| row["status"] != "unknown" && v.is_finite() && *v >= 0.0
        && !row["used"].as_f64().is_some_and(|used| used < 0.0)
        && !row["total"].as_f64().is_some_and(|total| total <= 0.0));
    let status = if used_pct.is_some() { "ok" } else { "unknown" };
    let bytes = |name: &str| row.get(name).filter(|x| x.is_number());
    Some(json!({"mount": mount, "status": status, "used_pct": used_pct,
        "used": bytes("used"), "total": bytes("total"), "free": bytes("free")}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_device_order_for_zero_one_four_and_nine() {
        assert_eq!(devices(&Value::Null), Vec::<Value>::new());
        for n in [1, 4, 9] {
            let names: Vec<_> = (0..n).map(|i| format!("device-{i}")).collect();
            let machines: Vec<_> = names.iter().enumerate().map(|(i, name)| {
                json!({"name": name, "reachable": i == 0, "self": i == 0, "ip": "private"})
            }).collect();
            let rows = devices(&json!({"machines": machines, "env": {"removed": {}}}));
            assert_eq!(rows.iter().map(|d| d["name"].as_str().unwrap()).collect::<Vec<_>>(), names);
            assert_eq!(rows[0]["status"], "online");
            assert_eq!(rows[0]["hub"], true);
            assert!(rows[0].get("ip").is_none());
            if n > 1 { assert_eq!(rows[1]["status"], "offline"); }
        }
        assert_eq!(devices(&json!({"hosts":{"legacy":{"online":true}}}))[0]["status"], "online");
    }

    #[test]
    fn cleans_negative_df_and_keeps_original_byte_counts() {
        let rows = devices(&json!({"machines":[{"name":"mac"}], "env":{"mac":{"disks":[
            {"mount":"/Volumes/store","used_pct":-53.7,"used":-537,"total":1000,"free":1537},
            {"mount":"/","used":537,"total":1000,"free":463},
            {"mount":"/unknown","used":0,"total":0}
        ]}}}));
        let d = &rows[0]["disks"];
        assert_eq!(d[0], json!({"mount":"/Volumes/store","status":"unknown","used_pct":null,
            "used":-537,"total":1000,"free":1537}));
        assert_eq!(d[1]["used_pct"], 53.7);
        assert_eq!(d[1]["status"], "ok");
        assert_eq!(d[2]["used_pct"], Value::Null);
        assert_eq!(disk(&json!({"mount":"/store","used":-537,"total":1000})).unwrap()["status"], "unknown");
    }
}
