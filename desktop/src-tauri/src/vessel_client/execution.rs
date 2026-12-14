//! 执行权属于服务端核实的成员、设备和轮次。启动标识不进入 WebView。
use super::*;
use serde::Serialize;

#[derive(Clone, Serialize, Deserialize, Debug, PartialEq, Eq)]
pub struct ExecutionInfo {
    pub project_id: String,
    pub work_id: String,
    pub member: String,
    pub role: String,
    pub device: String,
    pub owner_device: String,
    pub round: u64,
    pub phase: String,
    pub base_sha: String,
    pub head_sha: String,
    pub target_device: Option<String>,
    pub target_sha: Option<String>,
    pub transfer_id: Option<String>,
    pub can_write: bool,
    pub updated_at: i64,
}

impl ExecutionInfo {
    fn check(&self, help: &Help) -> bool {
        let transfer = self.target_device.as_deref().is_some_and(|s| git::safe_id(s, 80) && s != self.owner_device)
            && self.target_sha.as_deref().is_some_and(git::sha)
            && self.transfer_id.as_deref().is_some_and(key);
        self.project_id == help.project_id && self.work_id == help.work_id && self.member == help.to_member
            && self.role == "worker" && git::safe_id(&self.device, 80) && git::safe_id(&self.owner_device, 80)
            && self.round > 0 && self.round <= 9_007_199_254_740_991
            && git::sha(&self.base_sha) && git::sha(&self.head_sha)
            && self.base_sha.len() == self.head_sha.len()
            && match self.phase.as_str() {
                "active" | "failed" => self.target_device.is_none() && self.target_sha.is_none() && self.transfer_id.is_none(),
                "prepared" | "released" => transfer,
                _ => false,
            }
            && (!self.can_write || self.device == self.owner_device && matches!(self.phase.as_str(), "active" | "prepared"))
    }
}

fn key(s: &str) -> bool {
    s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

impl VesselClient {
    pub(crate) fn for_execution(&self, round: u64, launch: Option<&str>) -> Result<Self, String> {
        let mut client = self.clone();
        if round > 1 {
            let launch = launch.filter(|s| key(s)).ok_or("新轮次缺少本机启动记录")?;
            let mut header = reqwest::header::HeaderValue::from_str(launch).map_err(|_| "启动记录无效")?;
            header.set_sensitive(true);
            client.execution = Some((round, header));
        }
        Ok(client)
    }

    pub(super) fn round_headers(&self, request: RequestBuilder, include_launch: bool) -> RequestBuilder {
        let Some((round, key)) = &self.execution else { return request; };
        let request = request.header("X-Bridge-Execution-Round", *round);
        if include_launch { request.header("X-Bridge-Launch-Key", key.clone()) } else { request }
    }

    pub(crate) async fn execution(&self, help: &Help, action: Option<Value>) -> Result<ExecutionInfo, String> {
        self.lookup_execution(help, action).await?.ok_or_else(|| "还没有执行记录，请先在原机开工".into())
    }

    pub(crate) async fn lookup_execution(&self, help: &Help, action: Option<Value>) -> Result<Option<ExecutionInfo>, String> {
        if !help.validate() || help.task == Some(false) { return Err("没有可核实的执行任务".into()); }
        let route = format!("/v1/projects/{}/help/{}/execution", help.project_id, help.work_id);
        let read = action.is_none();
        let request = match action {
            None => self.intel(Method::GET, &route),
            Some(body) => self.intel(Method::POST, &route).json(&body),
        };
        let result: ExecutionInfo = match receive_once(request).await {
            Ok(state) => state,
            Err(ReplyError::Status(StatusCode::NOT_FOUND)) if read => return Ok(None),
            Err(e) => return Err(match e {
            ReplyError::Status(StatusCode::NOT_FOUND) => "还没有执行记录，请先在原机开工".into(),
            ReplyError::Status(StatusCode::CONFLICT) => "执行设备、版本或交接已变化，请刷新原卡核对".into(),
            e => e.message(),
            }),
        };
        if !result.check(help) { return Err("执行回执与任务或设备不符".into()); }
        Ok(Some(result))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn execution_round_authorizes_only_the_required_writes() {
        let client = VesselClient::with_intel(&format!("http://{}:9", std::net::Ipv4Addr::LOCALHOST), None, format!("bvl_{}", "A".repeat(43)),
            Some(format!("bm_{}", "B".repeat(43)))).unwrap();
        assert!(client.for_execution(2,None).is_err());
        let next = client.for_execution(2,Some(&"a".repeat(32))).unwrap();
        for (route, round, secret) in [
            ("/api/vessel/pod/rebase", true, true), ("/api/vessel/pod/evidence",true,true),
            ("/api/vessel/pod/merge",false,false), ("/v1/projects/alpha/cards/wk/notes",true,false),
            ("/v1/projects/alpha/help/wk/return",true,false), ("/v1/projects/alpha/help/wk/launch",true,false),
            ("/v1/projects/alpha/help/wk/execution",false,false),
        ] {
            let req = if route.starts_with("/v1") { next.intel(Method::POST,route) }
                else { next.member(Method::POST,route).unwrap() }.build().unwrap();
            assert_eq!(req.headers().get("X-Bridge-Execution-Round").is_some(),round);
            assert_eq!(req.headers().get("X-Bridge-Launch-Key").is_some(),secret);
        }
        assert!(client.execution.is_none());
    }
}
