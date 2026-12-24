import { Tooltip } from "antd";
import { HelpCircle } from "lucide-react";

interface InfoTipProps {
  title?: string;
  text?: string;
  label?: string;
}

/** 用紧凑的 (?) 悬浮图标替代正文内联长段说明；SVG 不污染外层 label 文本内容。 */
export function InfoTip({ title, text, label }: InfoTipProps) {
  const content = text ?? title ?? "";
  return (
    <Tooltip title={content}>
      <span className="fx-info-tip" tabIndex={0} role="button" aria-label={label ?? content}>
        <HelpCircle size={13} aria-hidden="true" />
      </span>
    </Tooltip>
  );
}
