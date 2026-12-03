import { createDiffIndex, indexDiffLine } from './diff-index.ts';
import type { DiffExplain, DiffLine } from './workbench.ts';

// shortcut: report at most 4096 lines in one IPC; use paged analysis if an audit needs the entire larger diff.
export const OFFLINE_DIFF_LIMIT = 4096;

export function explainOfflineDiff(lines: readonly DiffLine[], total: number): DiffExplain {
  const index = createDiffIndex();
  const counts: { insertions: number; deletions: number }[] = [];
  let insertions = 0;
  let deletions = 0;
  let unsafeCode = false;
  for (const [offset, { kind, text }] of lines.entries()) {
    if (kind === 'meta') {
      indexDiffLine(index, offset, text);
      if (index.files.length > counts.length) counts.push({ insertions: 0, deletions: 0 });
    }
    const file = counts.at(-1);
    if (kind === 'add') {
      insertions += 1;
      if (file) file.insertions += 1;
      if (/\b(?:unsafe\s*\{|(?:DROP|ALTER)\s+TABLE\b)/i.test(text.slice(0, 512))) unsafeCode = true;
    }
    if (kind === 'del') {
      deletions += 1;
      if (file) file.deletions += 1;
    }
  }
  const file_list = index.files.map(({ name }, i) => ({ path: name, ...counts[i] }));
  const paths = file_list.map(({ path }) => path);
  const files = file_list.length;
  const boundary = paths.some((path) => /(?:^|[./_-])(?:auth|acl|permissions?|gate|guard|securit\w*|egress|tokens?)(?:[./_-]|$)/i.test(path));
  const migration = paths.some((path) => /\.sql$|(?:^|\/)migrations?(?:\/|$)/i.test(path));
  const config = paths.some((path) => /\.(?:lock|toml|ya?ml|json)$|(?:^|\/)(?:\.github|Dockerfile)(?:\/|$)/i.test(path));
  const risks: string[] = [];
  if (boundary || unsafeCode) risks.push('涉及认证、权限或高风险操作，请复核输入校验与隔离边界。');
  if (migration) risks.push('涉及数据库变更，请检查旧数据兼容、迁移顺序与回滚。');
  if (config) risks.push('涉及配置、依赖或发布流程，请核对默认值和发布检查。');
  if (deletions >= 300) risks.push('删除达到 300 行，请确认调用方、数据与回滚路径。');
  if (files >= 5 || insertions + deletions >= 120) risks.push('改动范围较大，建议分块复核并跑回归测试。');
  const complete = lines.length >= total;
  const risk_level = boundary || unsafeCode || migration || deletions >= 300 ? 'high'
    : risks.length ? 'medium' : complete ? 'low' : 'unknown';
  const summary = !complete ? `已分析 ${lines.length} / ${total} 行，统计与风险仅覆盖这段差异。`
    : files || insertions || deletions ? '已按改动文件和新增、删除的行数检查风险。'
      : '当前工作树无可解释的代码改动。';
  return {
    source: 'local_fallback', risk_level, summary, files, insertions, deletions, file_list, risks,
    change_kind: boundary || unsafeCode ? 'security' : config ? 'config' : '代码变更',
    review_focus: boundary || unsafeCode ? 'boundaries' : migration ? 'state' : config ? 'deps' : 'tests',
  };
}
