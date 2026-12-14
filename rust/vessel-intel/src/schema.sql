CREATE TABLE IF NOT EXISTS kb_sections (
    id INTEGER PRIMARY KEY, project_id TEXT NOT NULL, path TEXT NOT NULL,
    ordinal INTEGER NOT NULL, trail TEXT NOT NULL, body TEXT NOT NULL, vector TEXT,
    UNIQUE(project_id, path, ordinal)
);
CREATE VIRTUAL TABLE IF NOT EXISTS kb_fts USING fts5(headings, body, scope, tokenize='unicode61');
CREATE TABLE IF NOT EXISTS kb_tree_terms (
    section_id INTEGER NOT NULL, project_id TEXT NOT NULL, term TEXT NOT NULL, weight INTEGER NOT NULL,
    PRIMARY KEY(section_id,term)
) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS kb_tree_lookup ON kb_tree_terms(project_id,term,section_id,weight);
CREATE INDEX IF NOT EXISTS kb_tree_present ON kb_tree_terms(section_id) WHERE term='';
CREATE TABLE IF NOT EXISTS kb_vector_values (
    section_id INTEGER PRIMARY KEY REFERENCES kb_sections(id) ON DELETE CASCADE,
    vector BLOB NOT NULL
);
CREATE TRIGGER IF NOT EXISTS kb_vector_stale AFTER UPDATE OF vector ON kb_sections
WHEN OLD.vector IS NOT NEW.vector BEGIN
    DELETE FROM kb_vector_values WHERE section_id=NEW.id;
END;
CREATE TABLE IF NOT EXISTS kb_git_sources (
    project_id TEXT NOT NULL, repo TEXT NOT NULL, tree TEXT NOT NULL,
    PRIMARY KEY(project_id,repo)
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS kb_model_dims (
    model_tag TEXT PRIMARY KEY,
    dim INTEGER NOT NULL CHECK(dim > 0)
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS kb_import_stamps (
    project_id TEXT NOT NULL, path TEXT NOT NULL, stamp TEXT NOT NULL,
    sections INTEGER NOT NULL CHECK(sections BETWEEN 0 AND 256),
    PRIMARY KEY(project_id,path)
) WITHOUT ROWID;
CREATE TRIGGER IF NOT EXISTS kb_import_insert AFTER INSERT ON kb_sections BEGIN
    DELETE FROM kb_import_stamps WHERE project_id=NEW.project_id AND path=NEW.path;
END;
CREATE TRIGGER IF NOT EXISTS kb_import_update AFTER UPDATE ON kb_sections BEGIN
    DELETE FROM kb_import_stamps WHERE (project_id,path) IN ((OLD.project_id,OLD.path),(NEW.project_id,NEW.path));
END;
CREATE TRIGGER IF NOT EXISTS kb_tree_delete AFTER DELETE ON kb_sections BEGIN
    DELETE FROM kb_tree_terms WHERE section_id=OLD.id;
END;
CREATE TRIGGER IF NOT EXISTS kb_import_delete AFTER DELETE ON kb_sections BEGIN
    DELETE FROM kb_import_stamps WHERE project_id=OLD.project_id AND path=OLD.path;
END;
CREATE TRIGGER IF NOT EXISTS kb_tree_trail AFTER UPDATE OF trail ON kb_sections WHEN OLD.trail IS NOT NEW.trail BEGIN
    DELETE FROM kb_tree_terms WHERE section_id=NEW.id;
END;
CREATE TRIGGER IF NOT EXISTS kb_tree_scope AFTER UPDATE OF project_id ON kb_sections WHEN OLD.project_id IS NOT NEW.project_id BEGIN
    UPDATE kb_tree_terms SET project_id=NEW.project_id WHERE section_id=NEW.id;
END;
CREATE TABLE IF NOT EXISTS vessel_skills (
    id TEXT NOT NULL, version TEXT NOT NULL, license TEXT NOT NULL, sha256 TEXT NOT NULL, markdown TEXT NOT NULL,
    PRIMARY KEY(id, version)
);
CREATE TABLE IF NOT EXISTS radar_legacy (project_id TEXT PRIMARY KEY, payload TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS radar_public (
    source TEXT NOT NULL, id TEXT NOT NULL, published_at TEXT NOT NULL, payload TEXT NOT NULL,
    PRIMARY KEY(source, id)
);
CREATE TABLE IF NOT EXISTS link_events (
    project_id TEXT NOT NULL, member_id TEXT NOT NULL, seq INTEGER NOT NULL,
    kind TEXT NOT NULL, reference TEXT NOT NULL,
    PRIMARY KEY(project_id, member_id, seq)
);
CREATE TABLE IF NOT EXISTS chat_threads (
    project_id TEXT NOT NULL, id INTEGER NOT NULL, title TEXT NOT NULL,
    created_by TEXT NOT NULL, request_id TEXT NOT NULL, created_at INTEGER NOT NULL,
    PRIMARY KEY(project_id,id), UNIQUE(project_id,created_by,request_id)
);
CREATE TABLE IF NOT EXISTS chat_messages (
    project_id TEXT NOT NULL, thread_id INTEGER NOT NULL, id INTEGER NOT NULL, author TEXT NOT NULL,
    kind TEXT NOT NULL CHECK(kind IN ('member','bot','receipt')),
    text TEXT NOT NULL, request_id TEXT, created_at INTEGER NOT NULL,
    PRIMARY KEY(project_id,thread_id,id), UNIQUE(project_id,thread_id,author,request_id),
    FOREIGN KEY(project_id,thread_id) REFERENCES chat_threads(project_id,id)
);
CREATE TABLE IF NOT EXISTS bot_runs (
    project_id TEXT NOT NULL, thread_id INTEGER NOT NULL, message_id INTEGER NOT NULL,
    provider TEXT NOT NULL, state TEXT NOT NULL CHECK(state IN ('pending','failed','complete')),
    updated INTEGER NOT NULL, attempt INTEGER NOT NULL DEFAULT 1, response_id INTEGER,
    delivery TEXT CHECK(delivery IN ('in_flight','uncertain')),
    PRIMARY KEY(project_id,thread_id,message_id),
    FOREIGN KEY(project_id,thread_id,message_id) REFERENCES chat_messages(project_id,thread_id,id),
    FOREIGN KEY(project_id,thread_id,response_id) REFERENCES chat_messages(project_id,thread_id,id)
);
CREATE INDEX IF NOT EXISTS bot_runs_recent ON bot_runs(project_id, updated);
CREATE TABLE IF NOT EXISTS project_context (project_id TEXT PRIMARY KEY, data TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS chat_artifacts (
    project_id TEXT NOT NULL, thread_id INTEGER NOT NULL, id INTEGER NOT NULL, message_id INTEGER NOT NULL,
    kind TEXT NOT NULL CHECK(kind IN ('adr','task')), created_by TEXT NOT NULL, title TEXT NOT NULL, body TEXT NOT NULL,
    PRIMARY KEY(project_id,thread_id,id), UNIQUE(project_id,thread_id,message_id,kind),
    FOREIGN KEY(project_id,thread_id,message_id) REFERENCES chat_messages(project_id,thread_id,id)
);
CREATE TABLE IF NOT EXISTS help_cards (
    project_id TEXT NOT NULL, work_id TEXT NOT NULL, thread_id INTEGER NOT NULL, from_member TEXT NOT NULL, to_member TEXT NOT NULL,
    details TEXT NOT NULL, status TEXT NOT NULL CHECK(status IN ('offered','accepted','returned')),
    proof TEXT, created_at INTEGER NOT NULL, CHECK((status = 'returned') == (proof IS NOT NULL)),
    PRIMARY KEY(project_id,work_id), FOREIGN KEY(project_id,thread_id) REFERENCES chat_threads(project_id,id)
);
CREATE INDEX IF NOT EXISTS help_from ON help_cards(project_id,from_member,created_at);
CREATE INDEX IF NOT EXISTS help_to ON help_cards(project_id,to_member,created_at);
-- 一条话题能承载多张卡。只有同时落库的关联才能证明文字属于哪一张卡。
CREATE TABLE IF NOT EXISTS card_posts (
    project_id TEXT NOT NULL, work_id TEXT NOT NULL, thread_id INTEGER NOT NULL, message_id INTEGER NOT NULL,
    author TEXT NOT NULL, request_id TEXT NOT NULL, round INTEGER,
    kind TEXT NOT NULL CHECK(kind IN ('progress','summary','followup')), text_sha256 TEXT NOT NULL,
    source_id TEXT NOT NULL UNIQUE, target_id TEXT, target_sha256 TEXT,
    CHECK((kind='followup')=(target_id IS NOT NULL) AND (kind='followup')=(target_sha256 IS NOT NULL)),
    PRIMARY KEY(project_id,work_id,author,request_id), UNIQUE(project_id,thread_id,message_id),
    FOREIGN KEY(project_id,work_id) REFERENCES help_cards(project_id,work_id),
    FOREIGN KEY(project_id,thread_id,message_id) REFERENCES chat_messages(project_id,thread_id,id)
);
CREATE INDEX IF NOT EXISTS card_posts_history ON card_posts(project_id,work_id,message_id);
-- 同一话题的公开回执只记一次。交回更新后必须按实际验收证据取时间。
CREATE TABLE IF NOT EXISTS card_receipt_times (
    project_id TEXT NOT NULL, work_id TEXT NOT NULL, proof_sha256 TEXT NOT NULL, at INTEGER NOT NULL,
    PRIMARY KEY(project_id,work_id),
    FOREIGN KEY(project_id,work_id) REFERENCES help_cards(project_id,work_id)
);
CREATE TABLE IF NOT EXISTS help_launches (
    project_id TEXT NOT NULL, work_id TEXT NOT NULL, launch_key TEXT, PRIMARY KEY(project_id,work_id),
    FOREIGN KEY(project_id,work_id) REFERENCES help_cards(project_id,work_id)
);
-- 没有设备归属的历史启动记录一律保留。只有首次成功启动才建执行行。
CREATE TABLE IF NOT EXISTS help_executions (
    project_id TEXT NOT NULL, work_id TEXT NOT NULL, member TEXT NOT NULL, owner_device TEXT NOT NULL,
    round INTEGER NOT NULL CHECK(round > 0), updated_at INTEGER NOT NULL,
    transfer_id TEXT, target_device TEXT, target_key_sha256 TEXT, target_sha TEXT, released INTEGER NOT NULL CHECK(released IN (0,1)),
    CHECK((transfer_id IS NULL AND target_device IS NULL AND target_key_sha256 IS NULL AND target_sha IS NULL AND released=0)
       OR (transfer_id IS NOT NULL AND target_device IS NOT NULL AND target_device<>owner_device AND target_key_sha256 IS NOT NULL AND target_sha IS NOT NULL)),
    PRIMARY KEY(project_id,work_id),
    FOREIGN KEY(project_id,work_id) REFERENCES help_launches(project_id,work_id)
);
-- 子卡只能引用同一项目已有的主卡。关联和原卡、请求号、话题、验收任务同时写入。
CREATE TABLE IF NOT EXISTS card_children (
    project_id TEXT NOT NULL, work_id TEXT NOT NULL, parent_work_id TEXT NOT NULL,
    link TEXT NOT NULL, failed INTEGER NOT NULL DEFAULT 0 CHECK(failed IN (0,1)),
    PRIMARY KEY(project_id,work_id), CHECK(work_id<>parent_work_id),
    FOREIGN KEY(project_id,work_id) REFERENCES help_cards(project_id,work_id),
    FOREIGN KEY(project_id,parent_work_id) REFERENCES help_cards(project_id,work_id)
);
CREATE INDEX IF NOT EXISTS child_parent ON card_children(project_id,parent_work_id);
-- 卡的审查：每位审查人对每个交回的提交留一条，再审同一个提交就覆盖。
CREATE TABLE IF NOT EXISTS card_reviews (
    project_id TEXT NOT NULL, work_id TEXT NOT NULL, reviewer TEXT NOT NULL, head_sha TEXT NOT NULL,
    verdict TEXT NOT NULL CHECK(verdict IN ('pass','fail')), report TEXT NOT NULL, created_at INTEGER NOT NULL,
    PRIMARY KEY(project_id,work_id,reviewer,head_sha),
    FOREIGN KEY(project_id,work_id) REFERENCES help_cards(project_id,work_id)
);
-- 一句话出卡的请求号：同一出卡人同一个号只出一张卡。work_id 为空表示正在出，lease_token 隔离租约归属。
CREATE TABLE IF NOT EXISTS card_requests (
    project_id TEXT NOT NULL, member TEXT NOT NULL, request_id TEXT NOT NULL, work_id TEXT,
    created_at INTEGER NOT NULL, lease_token TEXT, input_sha256 TEXT, PRIMARY KEY(project_id,member,request_id)
);
CREATE TABLE IF NOT EXISTS recall_blobs (
    id TEXT PRIMARY KEY,
    project_id TEXT NOT NULL,
    kind TEXT NOT NULL CHECK(kind IN ('kb','handover','diff','tool_log')),
    work_id TEXT,
    summary TEXT NOT NULL,
    body TEXT NOT NULL,
    byte_len INTEGER NOT NULL,
    sha256 TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    last_seen INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS recall_project_work ON recall_blobs(project_id, work_id, created_at);
CREATE TABLE IF NOT EXISTS recall_work (
    id TEXT NOT NULL REFERENCES recall_blobs(id) ON DELETE CASCADE,
    work_id TEXT NOT NULL,
    seen_at INTEGER NOT NULL,
    PRIMARY KEY(id,work_id)
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS handover_docs (
    project_id TEXT NOT NULL,
    work_id TEXT NOT NULL,
    title TEXT NOT NULL,
    author TEXT NOT NULL,
    source_markdown TEXT NOT NULL,
    recall_ids TEXT NOT NULL DEFAULT '[]',
    status TEXT NOT NULL CHECK(status IN ('draft','in_review','finalized')),
    final_markdown TEXT,
    final_sha256 TEXT,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    PRIMARY KEY(project_id, work_id)
);
CREATE TABLE IF NOT EXISTS handover_annotations (
    project_id TEXT NOT NULL,
    work_id TEXT NOT NULL,
    ann_id TEXT NOT NULL,
    op TEXT NOT NULL CHECK(op IN ('strike','comment','insert')),
    line_start INTEGER NOT NULL,
    line_end INTEGER NOT NULL,
    text TEXT,
    author TEXT NOT NULL,
    decision TEXT NOT NULL CHECK(decision IN ('pending','accepted','rejected')),
    created_at INTEGER NOT NULL,
    PRIMARY KEY(project_id, work_id, ann_id),
    FOREIGN KEY(project_id, work_id) REFERENCES handover_docs(project_id, work_id)
);
CREATE INDEX IF NOT EXISTS handover_ann_order ON handover_annotations(project_id, work_id, created_at, ann_id);
CREATE TABLE IF NOT EXISTS vessel_components (
    id TEXT PRIMARY KEY,
    enabled INTEGER NOT NULL CHECK(enabled IN (0,1)),
    updated_at INTEGER NOT NULL,
    updated_by TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS vessel_weekly_reports (
    project_id TEXT NOT NULL,
    id TEXT NOT NULL,
    kind TEXT NOT NULL CHECK(kind IN ('manual','auto')),
    period TEXT NOT NULL,
    title TEXT NOT NULL,
    body TEXT NOT NULL,
    author TEXT NOT NULL,
    attachments TEXT NOT NULL DEFAULT '[]',
    request_id TEXT,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    updated_by TEXT NOT NULL,
    PRIMARY KEY(project_id, id),
    UNIQUE(project_id, author, request_id)
);
CREATE INDEX IF NOT EXISTS vessel_weekly_order ON vessel_weekly_reports(project_id, period DESC, updated_at DESC, id DESC);
CREATE TABLE IF NOT EXISTS vessel_plugins (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    version TEXT NOT NULL,
    description TEXT NOT NULL,
    author TEXT NOT NULL,
    entrypoint TEXT NOT NULL,
    sha256 TEXT NOT NULL,
    capabilities TEXT NOT NULL,
    projects TEXT NOT NULL,
    resident INTEGER NOT NULL CHECK(resident IN (0,1)),
    status TEXT NOT NULL CHECK(status IN ('pending','approved','running','stopped','crashed','rejected','revoked')),
    approved_by TEXT,
    approved_at INTEGER,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS vessel_plugin_dispatches (
    id TEXT PRIMARY KEY,
    plugin_id TEXT NOT NULL,
    project_id TEXT NOT NULL,
    work_id TEXT NOT NULL,
    goal TEXT NOT NULL,
    to_member TEXT NOT NULL,
    dispatched_by TEXT NOT NULL,
    created_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS vessel_plugin_dispatches_recent ON vessel_plugin_dispatches(created_at DESC, id DESC);
