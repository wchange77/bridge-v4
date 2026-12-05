use vessel_intel::{ComponentId, Privacy};

use crate::vessel::{files::{self, Error as FileError}, intel_bridge::other_project_labels};

use super::{Body, Error, Members, Req, Response, Result, Value, WriteBy, error, identity, json, parse_qs, presented};

impl Members {
    pub(super) async fn shared_files(&self, r: &mut Req, body: Body, initial: &Value) -> Response<Body> {
        let query = parse_qs(&r.query);
        let project = query.get("project").filter(|v| v.len() == 1).map(|v| v[0].as_str());
        let path = query.get("path").map_or(Some(""), |v| (v.len() == 1).then(|| v[0].as_str()));
        let (Some(project), Some(path)) = (project, path) else {
            return self.file_error(r, FileError::Path).await;
        };
        let id = r.members.as_ref().unwrap().member.as_ref().unwrap().id.clone();
        let write = matches!(r.method.as_str(), "PUT" | "DELETE");
        let project = match files::authorize(initial, &id, project, path, write) {
            Ok(p) => p,
            Err(e) => return self.file_error(r, e).await,
        };
        if write && r.header("x-bridge") != Some("1") {
            return self.member_deny(r, 403, "缺少 X-Bridge 请求头").await;
        }
        r.members.as_mut().unwrap().raw = true;
        let Ok(slot) = self.file_slots.clone().try_acquire_owned() else {
            return self.send_json(r, 429, &error("共享文件请求过多"), &[]).await;
        };
        let root = &self.shared_root;
        let revision = &initial["projects"][project];
        let check = |current: &Value| {
            if &current["projects"][project] != revision { return Err(FileError::Denied); }
            files::authorize(current, &id, project, path, write).map(|_| ())
        };
        let file_op = match r.method.as_str() {
            "PUT" => {
                let declared = match r.header("content-length").map(str::parse::<u64>).transpose() {
                    Ok(len) if !len.is_some_and(|n| n > files::MAX_BYTES) => len,
                    Ok(_) => return self.file_error(r, FileError::Limit).await,
                    Err(_) => return self.file_error(r, FileError::BadBody).await,
                };
                let staged = match tokio::task::block_in_place(|| files::Upload::begin(root, project, path)) {
                    Ok(pair) => pair,
                    Err(e) => return self.file_error(r, e).await,
                };
                let (upload, size) = match files::stream_upload(staged, body, declared, files::UPLOAD_DEADLINE).await {
                    Ok(saved) => saved,
                    Err(e) => return self.file_error(r, e).await,
                };
                self.member_write(r, &id, || {
                    check(self.registry.data().map_err(|_| FileError::Unavailable)?.as_ref())?;
                    upload.commit()?;
                    Ok(json!({"ok":true, "project":project, "path":path, "size":size}))
                })
            }
            "DELETE" => self.member_write(r, &id, || {
                check(self.registry.data().map_err(|_| FileError::Unavailable)?.as_ref())?;
                let entry = files::trash(root, project, path, &id)?;
                Ok(json!({"ok":true, "trash":entry}))
            }),
            _ if query.get("download").is_some_and(|v| v == &["1"]) => {
                let read = tokio::task::block_in_place(|| files::download(root, project, path));
                let (file, size) = match read {
                    Ok(v) => v,
                    Err(e) => return self.file_error(r, e).await,
                };
                if let Err(e) = self.shared_read(r, &id, check) { return self.file_error(r, e).await; }
                return Response::builder().status(200).header("content-type", "application/octet-stream")
                    .header("content-disposition", "attachment").header("content-length", size)
                    .header("x-content-type-options", "nosniff").header("cache-control", "no-store")
                    .body(if r.method == "HEAD" { Body::empty() } else { files::download_body(file, size, slot) }).unwrap();
            }
            _ => Ok(tokio::task::block_in_place(|| {
                let meta = files::metadata(root, project, path)?;
                self.shared_read(r, &id, check)?;
                Ok(meta)
            })),
        };
        match file_op {
            Ok(Ok(v)) => {
                if write { self.registry.audit(&id, &r.ip, &r.method, project, true, 0); }
                self.send_json(r, if r.method == "PUT" { 201 } else { 200 }, &v, &[]).await
            }
            Ok(Err(e)) => self.file_error(r, e).await,
            Err(e) => self.member_error(r, e).await,
        }
    }

    pub(super) async fn weekly_upload(
        &self, r: &mut Req, body: Body, initial: &Value, intel: Option<&vessel_intel::App>, privacy: Option<&Privacy>,
    ) -> Response<Body> {
        r.members.as_mut().unwrap().raw = true;
        if !intel.is_some_and(|app| app.component_enabled(ComponentId::Weekly)) {
            return self.send_json(r, 404, &error("周报组件已关闭"), &[]).await;
        }
        let query = parse_qs(&r.query);
        let one = |key: &str| query.get(key).filter(|v| v.len() == 1).map(|v| v[0].as_str());
        let (Some(project), Some(period), Some(filename)) = (one("project"), one("period"), one("filename")) else {
            return self.file_error(r, FileError::Path).await;
        };
        let id = r.members.as_ref().unwrap().member.as_ref().unwrap().id.clone();
        let project = match files::authorize_weekly(initial, &id, project) {
            Ok(p) => p,
            Err(e) => return self.file_error(r, e).await,
        };
        if r.header("x-bridge") != Some("1") {
            return self.member_deny(r, 403, "缺少 X-Bridge 请求头").await;
        }
        if !files::valid_weekly_period(period) || !files::allowed_weekly_filename(filename) {
            return self.file_error(r, FileError::Path).await;
        }
        let Some(checker) = privacy else {
            return self.send_json(r, 503, &error("隐私检查服务未就绪"), &[]).await;
        };
        let foreign = other_project_labels(initial, Some(project));
        if checker.check(filename, &foreign).is_err() {
            return self.member_deny(r, 403, "周报附件名命中隐私保护或包含他项目名").await;
        }
        let declared = match r.header("content-length").map(str::parse::<u64>).transpose() {
            Ok(Some(0)) => return self.send_json(r, 400, &error("周报附件不能为空文件"), &[]).await,
            Ok(len) if !len.is_some_and(|n| n > files::WEEKLY_UPLOAD_MAX_BYTES) => len,
            Ok(_) => return self.file_error(r, FileError::Limit).await,
            Err(_) => return self.file_error(r, FileError::BadBody).await,
        };
        let Ok(_slot) = self.file_slots.clone().try_acquire_owned() else {
            return self.send_json(r, 429, &error("共享文件请求过多"), &[]).await;
        };
        let root = &self.shared_root;
        let revision = &initial["projects"][project];
        let (staged, file, rel_path) = match tokio::task::block_in_place(|| {
            files::Upload::begin_weekly(root, project, &id, period, filename)
        }) {
            Ok(tuple) => tuple,
            Err(e) => return self.file_error(r, e).await,
        };
        let (upload, size) = match files::stream_upload_limited(
            (staged, file), body, declared, files::WEEKLY_UPLOAD_MAX_BYTES, 1, files::WEEKLY_UPLOAD_DEADLINE,
        ).await {
            Ok(saved) => saved,
            Err(e) => return self.file_error(r, e).await,
        };
        enum CommitErr {
            WeeklyDisabled,
            File(FileError),
        }
        let committed = self.member_write(r, &id, || {
            if !intel.is_some_and(|app| app.component_enabled(ComponentId::Weekly)) {
                return Err(CommitErr::WeeklyDisabled);
            }
            let current = self.registry.data().map_err(|_| CommitErr::File(FileError::Unavailable))?;
            if &current["projects"][project] != revision {
                return Err(CommitErr::File(FileError::Denied));
            }
            files::authorize_weekly(&current, &id, project).map_err(CommitErr::File)?;
            upload.commit().map_err(CommitErr::File)?;
            Ok(json!({
                "ok": true,
                "project": project,
                "path": rel_path,
                "name": filename,
                "size": size,
            }))
        });
        match committed {
            Ok(Ok(v)) => {
                self.registry.audit(&id, &r.ip, "weekly-upload", &format!("{project} · {rel_path}"), true, 0);
                self.send_json(r, 201, &v, &[]).await
            }
            Ok(Err(CommitErr::WeeklyDisabled)) => self.send_json(r, 404, &error("周报组件已关闭"), &[]).await,
            Ok(Err(CommitErr::File(e))) => self.file_error(r, e).await,
            Err(e) => self.member_error(r, e).await,
        }
    }

    pub(super) fn member_write<T>(&self, r: &Req, id: &str, f: impl FnOnce() -> T) -> Result<T> {
        let (token, bearer) = presented(r).ok_or(Error::AuthenticationChanged)?;
        tokio::task::block_in_place(|| {
            let _guard = self.registry.authorized_write(WriteBy::Member { id, token, bearer, owner_required: false })?;
            Ok(f())
        })
    }

    pub(super) fn member_write_owner<T>(&self, r: &Req, id: &str, f: impl FnOnce() -> T) -> Result<T> {
        let (token, bearer) = presented(r).ok_or(Error::AuthenticationChanged)?;
        tokio::task::block_in_place(|| {
            let _guard = self.registry.authorized_write(WriteBy::Member { id, token, bearer, owner_required: true })?;
            Ok(f())
        })
    }

    fn shared_read(&self, r: &Req, id: &str, check: impl FnOnce(&Value) -> std::result::Result<(), FileError>) -> std::result::Result<(), FileError> {
        let (data, sessions) = self.registry.snapshot().map_err(|_| FileError::Unavailable)?;
        if identity(&self.registry, r, &data, &sessions).is_none_or(|m| m.id != id) { return Err(FileError::Denied); }
        check(&data)
    }

    async fn file_error(&self, r: &mut Req, e: FileError) -> Response<Body> {
        let (code, msg) = match e {
            FileError::Denied => (403, "项目文件权限不足"),
            FileError::Path => (400, "共享文件路径不合规或含敏感文件名"),
            FileError::Missing => (404, "没有这个共享文件"),
            FileError::Limit => (413, "超过共享文件大小或目录条目上限"),
            FileError::Conflict => (409, "文件已存在或不在同一文件系统"),
            FileError::BadBody => (400, "上传未完整收到"),
            FileError::TimedOut => (408, "上传超时，请重新上传"),
            FileError::Unavailable => (503, "共享文件存储不可用"),
        };
        r.members.as_mut().unwrap().raw = true;
        self.send_json(r, code, &error(msg), &[]).await
    }
}
