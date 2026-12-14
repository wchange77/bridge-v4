//! 有界续查。旧端不认识 offset 时仍可展示当前窗口，不能推断历史待办为零。
use super::{LinkError, Method, ReplyError, StatusCode, Value, VesselClient, project_id, receive_once};
use std::collections::BTreeSet;

// shortcut: 四机一个项目每次同步最多 1,000 行，更多历史从按号查询进入。
const MAX_ROWS: usize = 1_000;

fn classify(error: ReplyError) -> LinkError {
    match error {
        ReplyError::Status(StatusCode::UNAUTHORIZED) => LinkError::Unauthorized(error.message()),
        ReplyError::Status(StatusCode::FORBIDDEN) => LinkError::Forbidden(error.message()),
        _ => LinkError::Other(error.message()),
    }
}

#[derive(Default)]
struct Window {
    rows: Vec<Value>,
    seen: BTreeSet<String>,
    skipped: bool,
}

impl Window {
    /// 游标基于服务端实际扫描范围。中途插入或撤权可能造成重复，不能把重复计为第二张卡。
    fn add(&mut self, value: &Value, pod: bool, offset: usize, limit: usize) -> Result<Option<usize>, LinkError> {
        let invalid = || LinkError::Other("舰艇分页响应无效".into());
        let legacy = value.is_array() || pod && value.get("task_page").is_none();
        let source = if pod { &value["tasks"] } else if legacy { value } else { &value["items"] };
        let items = source.as_array().ok_or_else(invalid)?;
        if items.len() > limit { return Err(invalid()); }
        for item in items {
            let Some(work) = item["work_id"].as_str() else { self.skipped = true; continue };
            if self.seen.insert(work.to_owned()) {
                self.rows.push(item.clone());
            } else {
                self.skipped = true;
            }
        }
        if legacy {
            self.skipped |= items.len() >= limit || offset != 0;
            return Ok(None);
        }
        let page = if pod { &value["task_page"] } else { value };
        if page["offset"] != offset || page["limit"] != limit { return Err(invalid()); }
        if page["next_offset"].is_null() {
            self.skipped |= page["complete"] != true;
            return Ok(None);
        }
        let next = offset + limit;
        if page["next_offset"] != next { return Err(invalid()); }
        self.skipped |= items.len() < limit || next >= MAX_ROWS;
        Ok((next < MAX_ROWS).then_some(next))
    }
}

impl VesselClient {
    pub(super) async fn project_pages(&self, project: &str, kind: &str, limit: usize)
        -> Result<(Vec<Value>, bool), LinkError>
    {
        project_id(project).map_err(LinkError::Other)?;
        let path = format!("/v1/projects/{project}/{kind}");
        let mut window = Window::default();
        let mut offset = 0;
        loop {
            let page = receive_once(self.intel(Method::GET, &path).query(&[("offset", offset)]))
                .await.map_err(classify)?;
            match window.add(&page, false, offset, limit)? {
                Some(next) => offset = next,
                None => return Ok((window.rows, !window.skipped)),
            }
        }
    }

    pub(crate) async fn task_pages(&self, project: &str) -> Result<(Value, bool), LinkError> {
        project_id(project).map_err(LinkError::Other)?;
        let mut window = Window::default();
        let mut offset = 0;
        loop {
            let mut request = self.member(Method::GET, "/api/vessel/pod").map_err(LinkError::Other)?
                .query(&[("project", project)]);
            if offset > 0 { request = request.query(&[("offset", offset)]); }
            let mut page: Value = receive_once(request).await.map_err(classify)?;
            if page["project"]["project_id"] != project {
                return Err(LinkError::Other("任务板所属项目不符".into()));
            }
            match window.add(&page, true, offset, 100)? {
                Some(next) => offset = next,
                None => {
                    page["tasks"] = Value::Array(window.rows);
                    return Ok((page, !window.skipped));
                }
            }
        }
    }

    pub(crate) async fn task_for_work(&self, project: &str, work: &str) -> Result<Value, String> {
        project_id(project)?;
        if !crate::git::is_work_id(work) { return Err("工作号无效".into()); }
        let mut pod: Value = super::receive(self.member(Method::GET, "/api/vessel/pod")?
            .query(&[("project", project), ("work_id", work)])).await?;
        if pod["project"]["project_id"] != project { return Err("任务板所属项目不符".into()); }
        let exact = pod.get("task_page").is_some_and(|page| page["work_id"] == work && page["complete"] == true);
        let tasks = pod["tasks"].as_array_mut().ok_or("任务板响应无效")?;
        tasks.retain(|t| t["work_id"] == work);
        if tasks.len() > 1 || tasks.is_empty() && !exact {
            return Err("当前任务板窗口无法定位，请升级舰艇或重新核对".into());
        }
        Ok(pod)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn old_windows_never_claim_completeness_and_duplicate_rows_are_not_new_tasks() {
        let mut read = Window::default();
        assert_eq!(read.add(&json!({"items":[{"work_id":"a"},{"work_id":"b"}],
            "offset":0,"limit":2,"complete":false,"next_offset":2}), false, 0, 2).unwrap(), Some(2));
        assert_eq!(read.add(&json!({"items":[{"work_id":"b"},{"work_id":"c"}],
            "offset":2,"limit":2,"complete":true,"next_offset":null}), false, 2, 2).unwrap(), None);
        assert!(read.skipped);
        assert_eq!(read.rows.len(), 3);
        let mut legacy = Window::default();
        legacy.add(&json!({"tasks":[{"work_id":"a"}]}),true,0,1).unwrap();
        assert!(legacy.skipped);
        assert!(legacy.add(&json!({"items":[],"offset":0,"limit":1,"next_offset":0}),false,0,1).is_err());
    }
}
