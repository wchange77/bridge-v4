//! 知识库跟着仓库走：项目仓库默认分支上 `docs/knowledge` 换了内容，查知识前就按新内容重建这个仓库那部分索引。
//! 宿主（舰艇内核）负责从裸仓读出 Markdown；这里只认它给的路径和正文，照样过隐私检查和大小限制。

use std::{collections::BTreeSet, sync::Arc};

use rusqlite::{OptionalExtension, TransactionBehavior, params};

use super::{
    MAX_DOCUMENT, MAX_IMPORT_SECTIONS, delete_path, import_stamps, insert_sections, store_import_stamp,
};
use crate::{
    App, Error, Result,
    acl::{digest, relative_path},
};

/// 一次最多收多少个文件，和手动导入一样。
const MAX_FILES: usize = 1024;

/// 宿主告诉中枢：项目仓库默认分支上 `docs/knowledge` 现在是哪棵树，以及里面的 Markdown。
pub trait KnowledgeSource: Send + Sync {
    /// 项目的仓库名，和默认分支上 `docs/knowledge` 的树号（没有这个目录时是 None）。读不到仓库时整个返回 None。
    fn knowledge_tree(&self, project: &str) -> Option<(String, Option<String>)>;
    /// 那棵树里的 Markdown：相对 `docs/knowledge` 的路径和正文。软链接、子模块、太大或不是 UTF-8 的文件不给。
    fn knowledge_documents(&self, project: &str, tree: &str) -> Result<Vec<(String, String)>>;
}

impl App {
    async fn current_tree(
        &self,
        source: &Arc<dyn KnowledgeSource>,
        project: &str,
    ) -> Option<(String, Option<String>, String, String)> {
        let (owned, probe) = (project.to_owned(), source.clone());
        let (repo, tree) = tokio::task::spawn_blocking(move || probe.knowledge_tree(&owned))
            .await
            .ok()??;
        if !self
            .0
            .access
            .project(project)
            .is_some_and(|info| info.public_engineering && info.repos.contains(&repo))
        {
            return None;
        }
        let policy = self.import_policy(project).ok()?;
        let key = format!("{}:{policy}", tree.as_deref().unwrap_or("none"));
        Some((repo, tree, policy, key))
    }

    /// 查知识前先跟上仓库。跟不上（读不到仓库、出错、和别的导入撞车）就照用旧索引，不挡查询。
    pub(crate) async fn follow_repository(&self, project: &str) {
        let Some(source) = self.0.knowledge.clone() else {
            return;
        };
        let Some((repo, _, _, key)) = self.current_tree(&source, project).await else {
            return;
        };
        if self.followed(project, &repo).ok().flatten().as_deref() == Some(key.as_str()) {
            return;
        }
        let _serial = self.0.kb_follow.lock().await;
        // 拿到锁后重读仓库树号，避免并发请求把更新的索引覆写回旧树。
        let Some((repo, tree, policy, key)) = self.current_tree(&source, project).await else {
            return;
        };
        if self.followed(project, &repo).ok().flatten().as_deref() == Some(key.as_str()) {
            return;
        }
        let documents = match tree {
            None => Vec::new(),
            Some(tree) => {
                let owned = project.to_owned();
                match tokio::task::spawn_blocking(move || source.knowledge_documents(&owned, &tree)).await {
                    Ok(Ok(documents)) => documents,
                    _ => return,
                }
            }
        };
        if self
            .replace_followed(project, &repo, documents, &policy, &key)
            .await
            .is_ok()
        {
            let _ = self.announce_knowledge(project);
        }
    }

    /// 上次跟到的树号（带隐私规则的摘要）。
    fn followed(&self, project: &str, repo: &str) -> Result<Option<String>> {
        let db = self.0.database.lock()?;
        Ok(db
            .query_row(
                "SELECT tree FROM kb_git_sources WHERE project_id=?1 AND repo=?2",
                params![project, repo],
                |row| row.get(0),
            )
            .optional()?)
    }

    /// 按仓库给的整份 `docs/knowledge` 替换这个仓库那部分索引：没变的文件不动，删掉的从索引里去掉。
    /// 单个文件不合规（太大、带私密内容）就跳过它，不挡别的文件。
    async fn replace_followed(
        &self,
        project: &str,
        repo: &str,
        documents: Vec<(String, String)>,
        policy: &str,
        key: &str,
    ) -> Result<()> {
        if documents.len() > MAX_FILES {
            return Err(Error::Invalid);
        }
        let prefix = format!("{repo}/docs/knowledge/");
        let ceiling = format!("{}0", prefix.trim_end_matches('/'));
        let previous = {
            let db = self.0.database.lock()?;
            import_stamps(&db, project, &prefix, &ceiling)?
        };
        let mut seen = BTreeSet::new();
        let mut pending = vec![];
        let mut total = 0;
        for (relative, markdown) in documents {
            if !relative_path(&relative)
                || !relative.ends_with(".md")
                || markdown.len() > MAX_DOCUMENT
                || self.safe(Some(project), &relative).is_err()
            {
                continue;
            }
            let name = format!("{prefix}{relative}");
            let stamp = format!("git:{policy}:{}", digest(&markdown));
            if let Some((prior, count)) = previous.get(&name)
                && *prior == stamp
            {
                total += usize::try_from(*count).map_err(|_| Error::Storage)?;
                seen.insert(name);
                continue;
            }
            let Ok(pages) = self.checked_pages(project, &name, &markdown) else {
                continue;
            };
            total += pages.len();
            if total > MAX_IMPORT_SECTIONS {
                return Err(Error::Invalid);
            }
            seen.insert(name.clone());
            pending.push((name, pages, stamp));
        }
        let mut indexed = vec![];
        for (name, pages, stamp) in pending {
            let vectors = self.page_vectors(&pages).await;
            indexed.push((name, pages, vectors, stamp));
        }
        let mut db = self.0.database.lock()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if import_stamps(&tx, project, &prefix, &ceiling)? != previous {
            return Err(Error::Conflict);
        }
        let stale = tx
            .prepare_cached(
                "SELECT path FROM kb_sections WHERE project_id=?1 AND path>=?2 AND path<?3
                UNION SELECT path FROM kb_import_stamps WHERE project_id=?1 AND path>=?2 AND path<?3",
            )?
            .query_map(params![project, prefix, ceiling], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for path in stale.into_iter().filter(|path| !seen.contains(path)) {
            delete_path(&tx, project, &path)?;
        }
        for (name, pages, vectors, stamp) in &indexed {
            delete_path(&tx, project, name)?;
            insert_sections(&tx, project, name, pages, vectors)?;
            store_import_stamp(&tx, project, name, Some(stamp), pages.len())?;
        }
        tx.execute(
            "INSERT INTO kb_git_sources(project_id,repo,tree) VALUES (?1,?2,?3)
            ON CONFLICT(project_id,repo) DO UPDATE SET tree=excluded.tree",
            params![project, repo, key],
        )?;
        tx.commit()?;
        Ok(())
    }
}
