/**
 * 从文件路径或远程 URL 中提取末尾文件名，避免列表位置列被长路径或 URL 撑宽。
 * 原始完整路径/URL 仅通过 Tooltip 悬停展示。
 */
export function extractResourceFilename(location: string, kind: "file" | "remote"): string {
  const trimmed = location.trim();
  if (!trimmed) return "—";
  if (kind === "remote") {
    try {
      const url = new URL(trimmed);
      const segments = url.pathname.split("/").filter(Boolean);
      if (segments.length > 0) {
        const last = segments[segments.length - 1];
        try {
          return decodeURIComponent(last);
        } catch {
          return last;
        }
      }
      return url.hostname || trimmed;
    } catch {
      // 回退至路径分段提取
    }
  }
  const withoutQuery = trimmed.split(/[?#]/)[0] ?? trimmed;
  const segments = withoutQuery.replace(/[\\/]+$/, "").split(/[\\/]/).filter(Boolean);
  return segments.length > 0 ? segments[segments.length - 1] : trimmed;
}
