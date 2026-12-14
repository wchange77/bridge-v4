//! 模板只使用本项目已核实的入口和仍可见的版本标识。这里没有运行或出卡操作。
use super::{Arc, Catalog, Session, Vessel, git, wire};
use crate::discover::{actual_directory, has_regular_marker};
use serde_json::{Value,json};
use std::path::Path;

const CHANGED: &str = "模板项目、目录或授权已变化，请重新选择";

fn checks(root: &Path) -> Vec<Value> {
    let dir = |name:&str| root.join(name).symlink_metadata().is_ok_and(|m| actual_directory(&m));
    let mut list = Vec::new();
    // 顺序与舰艇 detect_command 保持一致，只有 tests/ 时使用明确的 Python 子目录命令。
    if let Some(name) = ["Cargo.toml","package.json","pyproject.toml","setup.py"].into_iter()
        .find(|name| has_regular_marker(root,name)) {
        list.push(json!({"id":"","marker":name}));
    }
    for (id,sub,name) in [("rust_workspace","rust","Cargo.toml"),("desktop_npm","desktop","package.json")] {
        if dir(sub) && has_regular_marker(&root.join(sub),name) {
            list.push(json!({"id":id,"marker":format!("{sub}/{name}")}));
        }
    }
    if dir("tests") { list.push(json!({"id":"python_tests","marker":"tests/"})); }
    list
}

fn digest(value: &Value) -> Option<&str> {
    value.as_str().filter(|s| s.len()==64 && s.bytes().all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c)))
}

fn public_id(value: &Value) -> Option<&str> {
    value.as_str().filter(|s| !s.is_empty() && s.len()<=80 && !s.starts_with('.') && !s.contains("..")
        && s.bytes().all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
        && !wire::private_marker(s) && !crate::bundle_handover::secrets::contains_credential(s.as_bytes()))
}

fn skills(lock: Value) -> Option<Vec<Value>> {
    if lock["format_version"] != 1 { return None; }
    Some(lock["skills"].as_array()?.iter().filter_map(|entry| {
        Some(json!({"id":public_id(&entry["id"])?,"version":public_id(&entry["version"])?,
            "sha256":digest(&entry["sha256"])?}))
    }).collect())
}

fn decision(row: &Value) -> Option<Value> {
    let id = digest(&row["source_id"])?;
    let work = row["work_id"].as_str().filter(|id| git::is_work_id(id))?;
    let at = row["at"].as_i64().filter(|n| *n > 0)?;
    let sha = digest(&row["sha256"])?;
    let text = row["summary"].as_str()?;
    if !matches!(row["kind"].as_str(),Some("receipt" | "handover")) || text.trim().is_empty()
        || hex::encode(ring::digest::digest(&ring::digest::SHA256,text.as_bytes())) != sha
    { return None; }
    Some(json!({"id":id,"work_id":work,"at":at,"sha256":sha}))
}

fn page(data: Value, project: &str, member: &str, offset: u64) -> Option<(Vec<Value>,Option<u64>)> {
    if data["project_id"] != project || data["member_id"] != member { return None; }
    let rows = data["sources"].as_array()?;
    if rows.len()>100 { return None; }
    let next = match data.get("next_offset")? {
        Value::Null => None,
        n if n.as_u64() == Some(offset+100) => Some(offset+100),
        _ => return None,
    };
    Some((rows.iter().filter_map(decision).collect(), next))
}

async fn decisions(session:&Session, project:&str) -> Option<Vec<Value>> {
    let mut offset = 0;
    let mut list = Vec::new();
    loop {
        let route = format!("/v1/projects/{project}/card-decisions?offset={offset}");
        let request = session.client.intel_member(reqwest::Method::GET,&route).ok()?;
        let data = wire::receive_once(request).await.ok()?;
        let (rows, next) = page(data,project,&session.member,offset)?;
        list.extend(rows);
        let Some(n) = next else { return Some(list) };
        // shortcut: 单个项目最多查 2,000 个决定，超过时禁选引用，改成按需检索后再扩大。
        if n >= 2000 { return None; }
        offset = n;
    }
}

impl Vessel {
    pub async fn template_catalog(&self, project:&str, scope:&str) -> Result<Value,String> {
        let session = self.authorized_session(project)?;
        let (repo,Some(path)) = session.projects.get(project).ok_or(CHANGED)? else { return Err(CHANGED.into()); };
        let current = || {
            let live = self.authorized_session(project)?;
            if scope != session.launch_binding || !Arc::ptr_eq(&session,&live)
                || !session.inbox.lock().online.contains(project) { return Err(CHANGED.to_string()); }
            Ok(())
        };
        current()?;
        let grant = || async {
            if !session.client.granted_projects().await?.iter().any(|(p,r)| p == project && r == repo) {
                return Err(CHANGED.to_string());
            }
            current()
        };
        grant().await?;
        if !path.symlink_metadata().is_ok_and(|m| actual_directory(&m)) { return Err(CHANGED.into()); }
        let canonical = git::project_root(path).await?;
        if &canonical != path { return Err(CHANGED.into()); }
        let (lock, decisions) = tokio::join!(session.client.catalog(Catalog::Skills, project, ""), decisions(&session, project));
        grant().await?;
        if git::project_root(path).await? != canonical { return Err(CHANGED.into()); }
        current()?;
        Ok(json!({"scope":scope,"project":project,"checks":checks(&canonical),
            "skills":lock.ok().and_then(skills),"decisions":decisions}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn two_projects_have_different_commands_and_no_directory_aliases() {
        let a = tempfile::tempdir().unwrap();
        let b = tempfile::tempdir().unwrap();
        fs::create_dir(a.path().join("rust")).unwrap();
        fs::write(a.path().join("rust/Cargo.toml"),"").unwrap();
        fs::write(b.path().join("package.json"),"").unwrap();
        fs::write(b.path().join("setup.py"),"").unwrap();
        fs::create_dir(b.path().join("tests")).unwrap();
        #[cfg(unix)] {
            std::os::unix::fs::symlink(b.path(),a.path().join("desktop")).unwrap();
            std::os::unix::fs::symlink(a.path().join("rust/Cargo.toml"),b.path().join("Cargo.toml")).unwrap();
        }
        assert_eq!(checks(a.path()),vec![json!({"id":"rust_workspace","marker":"rust/Cargo.toml"})]);
        assert_eq!(checks(b.path()),vec![json!({"id":"","marker":"package.json"}),json!({"id":"python_tests","marker":"tests/"})]);
    }

    #[test]
    fn only_locked_public_ids_leave_the_template_catalog() {
        let item=json!({"id":"layout","version":"1.4.0","sha256":"a".repeat(64)});
        let mut good=item.clone();
        good["contents"]=json!("not published");
        let mut bad=item.clone(); bad["id"]=json!("../project");
        assert_eq!(skills(json!({"format_version":1,"skills":[good,bad]})),Some(vec![item]));
        assert_eq!(skills(json!({"format_version":0,"skills":[]})),None);
    }

    #[test]
    fn decisions_require_current_member_version_timestamp_and_receipt() {
        let work="wk-20261213-0800-abcd";
        let hash=hex::encode(ring::digest::digest(&ring::digest::SHA256,b"done"));
        let row=json!({"kind":"receipt","source_id":"b".repeat(64),"at":77,"work_id":work,
            "sha256":hash,"summary":"done"});
        let mut data=json!({"project_id":"alpha","member_id":"a","sources":[row],"next_offset":100});
        assert!(page(data.clone(),"alpha","b",0).is_none());
        assert!(page(data.clone(),"other","a",0).is_none());
        assert!(page(data.clone(),"alpha","a",100).is_none());
        let (list,next)=page(data.clone(),"alpha","a",0).unwrap();
        assert_eq!(next,Some(100));
        assert_eq!(list.len(),1);
        assert!(list[0].get("summary").is_none());
        data["sources"][0]["summary"]=json!("new");
        assert!(page(data,"alpha","a",0).unwrap().0.is_empty());
        for (k,v) in [("kind",json!("progress")),("at",Value::Null),("source_id",json!("forged"))] {
            let mut bad=row.clone(); bad[k]=v;
            assert!(decision(&bad).is_none());
        }
    }
}
