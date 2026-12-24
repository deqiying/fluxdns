import type { ReactNode } from "react";
import { Flex, Space, Typography } from "antd";

interface PageFrameProps {
  title: string;
  /** 可选简短补充；常规工作区页面不传，避免冗余文字污染。 */
  description?: string;
  meta?: ReactNode;
  actions?: ReactNode;
  children: ReactNode;
}

export function PageFrame({ title, description, meta, actions, children }: PageFrameProps) {
  return (
    <section className="page-frame">
      <Flex className="page-heading" justify="space-between" align="center" gap={16} wrap>
        <Space orientation="vertical" size={2}>
          <Typography.Title level={2}>{title}</Typography.Title>
          {description ? <Typography.Paragraph type="secondary">{description}</Typography.Paragraph> : null}
          {meta}
        </Space>
        {actions}
      </Flex>
      {children}
    </section>
  );
}
