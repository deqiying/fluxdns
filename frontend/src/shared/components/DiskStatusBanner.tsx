import { useEffect } from "react";
import { Button, Space } from "antd";
import { AlertTriangle } from "lucide-react";
import { useConfigDiskAction, useConfigState } from "@/shared/config/hooks";

const titles = {
  modified: "配置文件已在磁盘上被修改，与当前运行配置不一致",
  missing: "配置文件不存在",
  unreadable: "配置文件无法读取",
};

/** 全局紧凑磁盘冲突条；in_sync 不占位，编辑器不以此限制保存。 */
export function DiskStatusBanner() {
  const { data, refetch } = useConfigState();
  const action = useConfigDiskAction();
  const status = data?.disk.status;

  useEffect(() => {
    const refresh = () => { void refetch({ cancelRefetch: false }); };
    window.addEventListener("focus", refresh);
    return () => window.removeEventListener("focus", refresh);
  }, [refetch]);

  if (!status || status === "in_sync") return null;
  return (
    <div role="alert" className="fx-disk-strip">
      <Space size={8}>
        <AlertTriangle size={15} aria-hidden="true" />
        <span>{titles[status]}</span>
      </Space>
      <Space size={8} wrap>
        {status === "modified" ? (
          <Button
            size="small"
            disabled={action.isPending}
            loading={action.isPending && action.variables === "reload"}
            onClick={() => action.mutate("reload")}
          >
            重新加载
          </Button>
        ) : null}
        <Button
          size="small"
          type="primary"
          disabled={action.isPending}
          loading={action.isPending && action.variables === "persist"}
          onClick={() => action.mutate("persist")}
        >
          写入磁盘
        </Button>
      </Space>
    </div>
  );
}
