export function fuzzyScore(name: string, query: string): number {
  const label = name.toLowerCase();
  const terms = query.trim().toLowerCase().split(/\s+/);
  let score = 0;
  for (const term of terms) {
    if (!term) continue;
    const at = label.indexOf(term);
    if (at >= 0) { score += at; continue; }
    let next = 0;
    for (const char of term) {
      const pos = label.indexOf(char, next);
      if (pos < 0) return Infinity;
      score += 12 + pos - next;
      next = pos + char.length;
    }
  }
  return score;
}

export function rankCommands<T extends { label: string; keywords?: string }>(options: readonly T[], query: string): T[] {
  return options.map((item) => ({ item, score:fuzzyScore(item.label + ' ' + (item.keywords ?? ''), query) }))
    .filter(({ score }) => Number.isFinite(score))
    .sort((a,b) => a.score - b.score).slice(0,24).map(({ item }) => item);
}
