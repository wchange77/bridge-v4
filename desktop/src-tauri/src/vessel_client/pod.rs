use super::{VesselClient, private_marker, project_id, receive};
use crate::git;
use reqwest::Method;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PodTask {
    pub title: String,
    pub worker: String,
    pub tester: String,
    pub command: Vec<String>,
    pub paths: Vec<String>,
    pub max_files: u32,
    pub reviewers: [PodReviewer; 2],
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PodReviewer {
    pub member: String,
    pub provider: String,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum PodEvidence {
    Handback {
        work_id: String,
        head_sha: String,
    },
    Test {
        work_id: String,
        head_sha: String,
        command_sha256: String,
        output_sha256: String,
        exit_code: i32,
    },
    Review {
        work_id: String,
        head_sha: String,
        verdict: String,
        report_sha256: String,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PodMerge {
    pub work_id: String,
    pub head_sha: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HandoverOp {
    Strike,
    Comment,
    Insert,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HandoverCreate {
    pub work_id: String,
    pub title: String,
    pub source_markdown: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recall_ids: Option<Vec<String>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HandoverAnnotation {
    pub op: HandoverOp,
    pub line_start: usize,
    pub line_end: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DecisionKind {
    Accepted,
    Rejected,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HandoverDecision {
    pub id: String,
    pub decision: DecisionKind,
}

impl VesselClient {
    pub async fn pod(&self, project: Option<&str>) -> Result<Value, String> {
        let mut request = self.member(Method::GET, "/api/vessel/pod")?;
        if let Some(project) = project {
            project_id(project)?;
            request = request.query(&[("project", project)]);
        }
        let result: Value = receive(request).await?;
        if project.is_some_and(|expected| result["project"]["project_id"] != expected) {
            return Err("舰艇项目舱回执的项目标识不匹配".into());
        }
        Ok(result)
    }

    pub async fn pod_task(&self, project: &str, task: &PodTask) -> Result<Value, String> {
        self.pod_write(project, "/api/vessel/pod/task", task).await
    }

    pub async fn pod_evidence(
        &self,
        project: &str,
        evidence: &PodEvidence,
    ) -> Result<Value, String> {
        self.pod_write(project, "/api/vessel/pod/evidence", evidence)
            .await
    }

    pub async fn pod_merge(&self, project: &str, merge: &PodMerge) -> Result<Value, String> {
        self.pod_write(project, "/api/vessel/pod/merge", merge)
            .await
    }

    /// 主线在这张卡之前往前走了：请舰艇把锁定的基线换成现在的主线头（舰艇只认往前走，旧证据作废）。
    pub async fn pod_rebase(&self, project: &str, work_id: &str) -> Result<Value, String> {
        if !git::is_work_id(work_id) {
            return Err("工作号无效".into());
        }
        self.pod_write(project, "/api/vessel/pod/rebase", &serde_json::json!({ "work_id": work_id }))
            .await
    }

    pub async fn handover_list(&self, project: &str) -> Result<Value, String> {
        project_id(project)?;
        receive(self.intel_member_or_device(
            Method::GET,
            &format!("/v1/projects/{project}/handovers"),
        ))
        .await
    }

    pub async fn handover_get(&self, project: &str, work_id: &str) -> Result<Value, String> {
        project_id(project)?;
        if !git::is_work_id(work_id) {
            return Err("交接单工作编号无效".into());
        }
        receive(self.intel_member_or_device(
            Method::GET,
            &format!("/v1/projects/{project}/handovers/{work_id}"),
        ))
        .await
    }

    pub async fn handover_create(
        &self,
        project: &str,
        request: &HandoverCreate,
    ) -> Result<Value, String> {
        self.handover_create_confirmed(project, request, false)
            .await
    }

    pub async fn handover_create_confirmed(
        &self,
        project: &str,
        request: &HandoverCreate,
        confirm_guard: bool,
    ) -> Result<Value, String> {
        project_id(project)?;
        if !git::is_work_id(&request.work_id) {
            return Err("交接单工作编号无效".into());
        }
        if request.title.trim().is_empty()
            || request.title.len() > 200
            || request.title.contains('\0')
            || private_marker(&request.title)
        {
            return Err("交接单标题无效或包含受保护标记".into());
        }
        if request.source_markdown.trim().is_empty()
            || request.source_markdown.len() > 64 * 1024
            || request.source_markdown.contains('\0')
            || private_marker(&request.source_markdown)
        {
            return Err("交接单正文无效、超限或包含受保护标记".into());
        }
        if let Some(ids) = &request.recall_ids
            && (ids.len() > 32
                || ids
                    .iter()
                    .any(|id| !git::safe_id(id, 80) || private_marker(id)))
        {
            return Err("交接单召回引用列表无效".into());
        }
        let req = self
            .handover_write_request(
                &format!("/v1/projects/{project}/handovers"),
                false,
                confirm_guard,
            )?
            .json(request);
        receive(req).await
    }

    pub async fn handover_annotate(
        &self,
        project: &str,
        work_id: &str,
        annotation: &HandoverAnnotation,
    ) -> Result<Value, String> {
        self.handover_annotate_confirmed(project, work_id, annotation, false)
            .await
    }

    pub async fn handover_annotate_confirmed(
        &self,
        project: &str,
        work_id: &str,
        annotation: &HandoverAnnotation,
        confirm_guard: bool,
    ) -> Result<Value, String> {
        project_id(project)?;
        if !git::is_work_id(work_id) {
            return Err("交接单工作编号无效".into());
        }
        match annotation.op {
            HandoverOp::Strike => {
                if annotation.line_start == 0 || annotation.line_end < annotation.line_start {
                    return Err("批注行号范围无效".into());
                }
                if annotation
                    .text
                    .as_deref()
                    .is_some_and(|value| !value.trim().is_empty())
                {
                    return Err("划掉动作不能携带正文文本".into());
                }
            }
            HandoverOp::Comment => {
                if annotation.line_start == 0 || annotation.line_end < annotation.line_start {
                    return Err("批注行号范围无效".into());
                }
                let text = annotation
                    .text
                    .as_deref()
                    .filter(|value| !value.trim().is_empty())
                    .ok_or("批注或新增动作必须提供文本内容")?;
                if text.len() > 2048 || text.contains('\0') || private_marker(text) {
                    return Err("批注内容超限或包含受保护标记".into());
                }
            }
            HandoverOp::Insert => {
                if annotation.line_end != annotation.line_start {
                    return Err("新增行号锚点必须满足 line_start == line_end".into());
                }
                let text = annotation
                    .text
                    .as_deref()
                    .filter(|value| !value.trim().is_empty())
                    .ok_or("批注或新增动作必须提供文本内容")?;
                if text.len() > 4096 || text.contains('\0') || private_marker(text) {
                    return Err("新增内容超限或包含受保护标记".into());
                }
            }
        }
        let req = self
            .handover_write_request(
                &format!("/v1/projects/{project}/handovers/{work_id}/annotate"),
                true,
                confirm_guard,
            )?
            .json(annotation);
        receive(req).await
    }

    pub async fn handover_decide(
        &self,
        project: &str,
        work_id: &str,
        decisions: &[HandoverDecision],
    ) -> Result<Value, String> {
        self.handover_decide_confirmed(project, work_id, decisions, false)
            .await
    }

    pub async fn handover_decide_confirmed(
        &self,
        project: &str,
        work_id: &str,
        decisions: &[HandoverDecision],
        confirm_guard: bool,
    ) -> Result<Value, String> {
        project_id(project)?;
        if !git::is_work_id(work_id) {
            return Err("交接单工作编号无效".into());
        }
        if decisions.is_empty()
            || decisions.len() > 128
            || decisions
                .iter()
                .any(|item| !git::safe_id(&item.id, 80) || private_marker(&item.id))
        {
            return Err("审批决定列表为空、超限或编号无效".into());
        }
        let req = self
            .handover_write_request(
                &format!("/v1/projects/{project}/handovers/{work_id}/decide"),
                true,
                confirm_guard,
            )?
            .json(&json!({ "decisions": decisions }));
        receive(req).await
    }

    pub async fn handover_finalize(&self, project: &str, work_id: &str) -> Result<Value, String> {
        self.handover_finalize_confirmed(project, work_id, false)
            .await
    }

    pub async fn handover_finalize_confirmed(
        &self,
        project: &str,
        work_id: &str,
        confirm_guard: bool,
    ) -> Result<Value, String> {
        project_id(project)?;
        if !git::is_work_id(work_id) {
            return Err("交接单工作编号无效".into());
        }
        let req = self
            .handover_write_request(
                &format!("/v1/projects/{project}/handovers/{work_id}/finalize"),
                true,
                confirm_guard,
            )?
            .json(&json!({}));
        receive(req).await
    }

    fn handover_write_request(
        &self,
        route: &str,
        member_only: bool,
        confirm_guard: bool,
    ) -> Result<reqwest::RequestBuilder, String> {
        if confirm_guard {
            return Ok(self
                .intel_member(Method::POST, route)
                .map_err(|_| {
                    "多步门卫需要人工确认，请先在「连接舰艇 → 高级选项」补充 bm_ 成员令牌后再确认重试"
                        .to_owned()
                })?
                .header("X-Bridge-Confirm", "1"));
        }
        if member_only {
            self.intel_member(Method::POST, route)
        } else {
            Ok(self.intel_member_or_device(Method::POST, route))
        }
    }

    async fn pod_write(
        &self,
        project: &str,
        path: &str,
        body: &impl Serialize,
    ) -> Result<Value, String> {
        project_id(project)?;
        receive(
            self.member(Method::POST, path)?
                .query(&[("project", project)])
                .json(body),
        )
        .await
    }
}
