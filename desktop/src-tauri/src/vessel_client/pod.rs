use super::{VesselClient, private_marker, project_id, receive};
use crate::git;
use reqwest::Method;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// 任务板（`GET /api/vessel/pod?project=`）上的一行（第 4 步）：档位、这次交回的提交、验收、审查、谁能合并。
/// 旧舰艇没有的字段按空的读。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct BoardTask {
    pub work_id: String,
    pub title: String,
    /// light、standard、strict。
    pub tier: String,
    pub base_sha: String,
    pub command_sha256: String,
    pub output_sha256: String,
    pub acceptance_sha256: String,
    /// 交回的提交；还没交回是空的。
    pub head_sha: String,
    /// 验收各项都过了、分支头也对得上：能合并。
    pub ready: bool,
    pub merge_blocked: bool,
    /// 交回的提交从基线长出来。
    pub commit: bool,
    /// 接卡人交了这个提交上的测试证据。
    pub test: bool,
    pub worker: String,
    pub reviewers: Vec<String>,
    /// 审查人给的结论和审的提交。
    pub reviews: BTreeMap<String, TaskReview>,
    /// 接卡人和审查人里能合并的。
    pub can_merge: Vec<String>,
    pub merged: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct TaskReview {
    pub verdict: String,
    pub head_sha: String,
}

/// 从任务板的回执里读出每张卡；格式不对的行、不认识的成员和提交都跳过。
pub fn board_tasks(pod: &Value) -> Vec<BoardTask> {
    let text = |row: &Value, key: &str| row[key].as_str().unwrap_or_default().to_owned();
    let sha = |row: &Value, key: &str| row[key].as_str().filter(|sha| git::sha(sha)).unwrap_or_default().to_owned();
    let flag = |row: &Value, pointer: &str| row.pointer(pointer) == Some(&Value::Bool(true));
    let ids = |row: &Value, key: &str| -> Vec<String> {
        row[key]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .filter(|id| git::safe_id(id, 80))
            .map(str::to_owned)
            .collect()
    };
    pod["tasks"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|row| {
            let work_id = row["work_id"].as_str().filter(|id| git::is_work_id(id))?.to_owned();
            let reviews = row["reviews"]
                .as_object()
                .into_iter()
                .flatten()
                .filter_map(|(member, review)| {
                    let verdict = review["verdict"].as_str().filter(|verdict| matches!(*verdict, "pass" | "fail"))?;
                    let head_sha = review["head_sha"].as_str().filter(|sha| git::sha(sha))?;
                    git::safe_id(member, 80).then(|| {
                        (member.clone(), TaskReview { verdict: verdict.to_owned(), head_sha: head_sha.to_owned() })
                    })
                })
                .collect();
            Some(BoardTask {
                work_id,
                title: text(row, "title"),
                tier: text(row, "tier"),
                base_sha: sha(row, "base_sha"),
                command_sha256: sha(row, "command_sha256"),
                output_sha256: sha(row, "output_sha256"),
                acceptance_sha256: sha(row, "acceptance_sha256"),
                head_sha: sha(row, "head_sha"),
                ready: flag(row, "/pow/ready"),
                merge_blocked: flag(row, "/merge_blocked"),
                commit: flag(row, "/pow/checks/commit"),
                test: flag(row, "/pow/checks/test"),
                worker: row["worker"].as_str().filter(|id| git::safe_id(id, 80)).unwrap_or_default().to_owned(),
                reviewers: ids(row, "reviewers"),
                reviews,
                can_merge: ids(row, "can_merge"),
                merged: flag(row, "/merged"),
            })
        })
        .collect()
}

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

/// 用户点下合并时看见的版本。这里和内核写入点都核对，避免检查以后又发生变化。
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct MergePin {
    pub work_id: String,
    pub base_sha: String,
    pub head_sha: String,
    pub acceptance_sha256: String,
}

impl MergePin {
    pub fn for_task(task: &BoardTask) -> Result<Self, String> {
        if !git::is_work_id(&task.work_id) || !git::sha(&task.head_sha) || !git::sha(&task.base_sha)
            || task.base_sha == task.head_sha || task.acceptance_sha256.len() != 64
            || !task.acceptance_sha256.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err("缺少本次提交、基线或验收摘要，请核对舰艇版本".into());
        }
        Ok(Self {
            work_id: task.work_id.clone(), base_sha: task.base_sha.clone(),
            head_sha: task.head_sha.clone(), acceptance_sha256: task.acceptance_sha256.clone(),
        })
    }

    pub fn matches(&self, task: &BoardTask) -> bool {
        Self::for_task(task).as_ref() == Ok(self)
    }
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

    pub(crate) async fn merge_pinned(&self, project: &str, pin: &MergePin) -> Result<(), String> {
        let result = self.pod_write(project, "/api/vessel/pod/merge", pin).await;
        if result.as_ref().is_ok_and(|receipt| {
            receipt["ok"] == true && receipt["work_id"] == pin.work_id
                && receipt["merged_sha"] == pin.head_sha && receipt["base_sha"] == pin.base_sha
                && receipt["acceptance_sha256"] == pin.acceptance_sha256
        }) {
            return Ok(());
        }
        // 回执丢失或他人先行完成时，只接受相同工作号、基线、提交、验收证据。
        let confirmed = self.task_for_work(project, &pin.work_id).await.is_ok_and(|pod|
            board_tasks(&pod).iter().any(|task| task.merged && pin.matches(task)));
        if confirmed { return Ok(()); }
        Err(result.err().unwrap_or_else(|| "本版合并回执尚未核实，未标为已合并".into()))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn board_tasks_read_tier_reviews_and_who_can_merge() {
        let head = "1".repeat(40);
        let pod = json!({"tasks": [
            {"work_id": "wk-20261204-0100-0001", "title": "导出", "tier": "standard", "base_sha": "0".repeat(40),
             "head_sha": head, "pow": {"ready": true, "checks": {"commit": true, "test": true}},
             "worker": "alice", "reviewers": ["bob", "Bad Name"],
             "reviews": {"bob": {"verdict": "pass", "head_sha": head}, "carol": {"verdict": "maybe", "head_sha": head}},
             "can_merge": ["bob"], "merged": false},
            // 旧舰艇：没有第 4 步的字段，按空的读。
            {"work_id": "wk-20261204-0100-0002", "title": "旧", "tier": "light", "head_sha": ""},
            {"work_id": "not-a-work-id"}
        ]});
        let tasks = board_tasks(&pod);
        assert_eq!(tasks.len(), 2);
        let task = &tasks[0];
        assert_eq!((task.tier.as_str(), task.ready, task.commit, task.test), ("standard", true, true, true));
        assert_eq!((task.reviewers.clone(), task.can_merge.clone()), (vec!["bob".to_owned()], vec!["bob".to_owned()]));
        assert_eq!(task.reviews.len(), 1);
        assert_eq!(task.reviews["bob"].verdict, "pass");
        let old = &tasks[1];
        assert!(old.head_sha.is_empty() && old.worker.is_empty() && old.reviewers.is_empty() && !old.ready && !old.merged);
    }
}
