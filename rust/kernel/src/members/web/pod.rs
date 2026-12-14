use crate::vessel::pod::{Error as PodError, Pod};

use super::{Body, Members, Req, Response, Value, error, identity, json, level, parse_qs, read_body};

pub(super) fn read_pod(pod: &Pod<'_>, data: &Value, id: &str, r: &Req) -> Result<Value, PodError> {
    #[derive(serde::Deserialize)]
    struct Query {
        project: Option<String>,
        work_id: Option<String>,
        offset: Option<u32>,
    }
    let uri = r.target.parse().map_err(|_| PodError::Invalid)?;
    let axum::extract::Query(query) = axum::extract::Query::<Query>::try_from_uri(&uri)
        .map_err(|_| PodError::Invalid)?;
    match (query.project.as_deref(), query.work_id.as_deref(), query.offset) {
        (None, None, None) => Ok(pod.projects(data, id)),
        (Some(project), work, offset) if !project.is_empty() && !(work.is_some() && offset.is_some()) =>
            pod.view(data, id, project, work, offset.unwrap_or(0)),
        _ => Err(PodError::Invalid),
    }
}

impl Members {
    pub(super) async fn pod_api(&self, r: &mut Req, body: &mut Body, initial: &Value) -> Response<Body> {
        let id = r.members.as_ref().unwrap().member.as_ref().unwrap().id.clone();
        r.members.as_mut().unwrap().raw = true;
        let Ok(_slot) = self.file_slots.clone().try_acquire_owned() else {
            return self.send_json(r, 429, &error("项目请求过多"), &[]).await;
        };
        let pod = Pod { db:&self.decisions, shared_root:&self.shared_root, git_root:&self.git.root };
        if r.method != "POST" {
            let result = tokio::task::block_in_place(|| {
                let value = read_pod(&pod, initial, &id, r)?;
                let (current, sessions) = self.registry.snapshot().map_err(|_| PodError::Unavailable)?;
                if identity(&self.registry, r, &current, &sessions).is_none_or(|m| m.id != id) {
                    return Err(PodError::Denied);
                }
                let stable = if let Some(project) = value["project"]["project_id"].as_str() {
                    initial["projects"][project] == current["projects"][project]
                        && level(initial, &id, project) == level(&current, &id, project)
                } else {
                    pod.projects(&current, &id) == value
                };
                if !stable { return Err(PodError::Denied); }
                Ok(value)
            });
            return match result {
                Ok(v) => self.send_json(r, 200, &v, &[]).await,
                Err(e) => self.pod_error(r, e).await,
            };
        }
        if r.header("x-bridge") != Some("1") { return self.member_deny(r, 403, "缺少 X-Bridge 请求头").await; }
        let mut value = match read_body(body, r).await {
            Ok(v) => v,
            Err(e) => return self.member_error(r, e).await,
        };
        let query = parse_qs(&r.query);
        let project = match query.get("project") {
            Some(v) if v.len() == 1 && !v[0].is_empty() => v[0].as_str(),
            _ => return self.pod_error(r, PodError::Invalid).await,
        };
        let result = self.member_write(r, &id, || {
            let data = self.registry.data().map_err(|_| PodError::Unavailable)?;
            match r.path.as_str() {
                "/api/vessel/pod/task" => pod.create(&data, &id, project, value).map(|row| (201, row)),
                "/api/vessel/pod/evidence" => {
                    let work = value.as_object_mut().and_then(|body| body.shift_remove("work_id")).ok_or(PodError::Invalid)?;
                    pod.evidence_from(&data, &id, project, work.as_str().ok_or(PodError::Invalid)?, value, &r.headers).map(|row| (200, row))
                }
                "/api/vessel/pod/merge" => pod.merge(&data, &id, project, value).map(|row| (200, row)),
                "/api/vessel/pod/rebase" => pod.rebase_from(&data, &id, project,
                    value["work_id"].as_str().ok_or(PodError::Invalid)?, &r.headers).map(|row| (200, row)),
                _ => Err(PodError::Missing),
            }
        });
        match result {
            Ok(Ok((code, v))) => {
                self.registry.audit(&id, &r.ip, &r.path, &format!("{project} · {}", v["work_id"].as_str().unwrap_or("")), true, 0);
                self.send_json(r, code, &v, &[]).await
            }
            Ok(Err(e)) => self.pod_error(r, e).await,
            Err(e) => self.member_error(r, e).await,
        }
    }

    async fn pod_error(&self, r: &Req, err: PodError) -> Response<Body> {
        let (code, message) = match err {
            PodError::Denied => (403, "没有项目或任务授权"),
            PodError::Missing => (404, "没有这个项目仓、分支或任务"),
            PodError::Invalid => (400, "项目舱请求格式错误"),
            PodError::Conflict => (409, "当前提交已变化或工作证明未通过"),
            PodError::Unavailable => (503, "项目舱暂时不可用"),
        };
        self.send_json(r, code, &json!({"ok":false,"error":message}), &[]).await
    }
}
