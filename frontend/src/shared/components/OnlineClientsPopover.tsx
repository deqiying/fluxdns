import { useEffect, useState, type ReactNode } from "react";
import { Alert, Button, Empty, Input, Modal, Pagination, Popover, Spin } from "antd";
import { ArrowUpRight, RotateCw, Search, Users } from "lucide-react";
import type { OnlineClientItem } from "@/modules/dashboard/api";
import { useOnlineClients } from "@/modules/dashboard/hooks";
import { formatCount } from "@/shared/formatters";

interface OnlineClientsPopoverProps {
  available: boolean;
  count?: number;
  unavailableText?: string;
  onSelectPath: (path: string) => void;
  children: ReactNode;
  className?: string;
  ariaLabel?: string;
}

const PREVIEW_PAGE_SIZE = 8;

function buildQueriesPath(item: OnlineClientItem): string {
  const params = new URLSearchParams();
  if (item.configured && item.display_name) {
    params.set("client_name", item.display_name);
  } else if (item.client_ip) {
    params.set("client_ip", item.client_ip);
  } else if (item.client_id) {
    params.set("client_id", item.client_id);
  }
  const query = params.toString();
  return query ? `/queries?${query}` : "/queries";
}

function formatRecentAge(lastSeenAtMs: number, sampledAtMs: number): string {
  const diffSec = Math.max(0, Math.round((sampledAtMs - lastSeenAtMs) / 1000));
  if (diffSec <= 1) return "刚刚";
  return `${diffSec}s 前`;
}

function ClientRow({
  item,
  sampledAtMs,
  onSelect,
}: {
  item: OnlineClientItem;
  sampledAtMs: number;
  onSelect: (item: OnlineClientItem) => void;
}) {
  const subParts = [
    item.client_ip && item.client_ip !== item.display_name ? item.client_ip : null,
    item.client_id && item.client_id !== item.display_name && item.client_id !== item.client_ip
      ? item.client_id
      : null,
  ].filter(Boolean);

  return (
    <button
      type="button"
      className="fx-online-client-row"
      onClick={() => onSelect(item)}
    >
      <div className="fx-online-client-main">
        <div className="fx-online-client-title">
          <span className="fx-online-client-name" title={item.display_name}>
            {item.display_name}
          </span>
          {item.configured ? <span className="fx-rank-tag">已配置</span> : null}
        </div>
        {subParts.length > 0 ? (
          <span className="fx-online-client-sub fx-mono" title={subParts.join(" · ")}>
            {subParts.join(" · ")}
          </span>
        ) : null}
      </div>
      <div className="fx-online-client-meta">
        {item.transports.length > 0 ? (
          <span className="fx-online-client-transports fx-mono">
            {item.transports.map((t) => t.toUpperCase()).join(" / ")}
          </span>
        ) : null}
        <span className="fx-online-client-age fx-mono">
          {formatRecentAge(item.last_seen_at_ms, sampledAtMs)}
        </span>
        <ArrowUpRight size={13} className="fx-online-client-arrow" aria-hidden="true" />
      </div>
    </button>
  );
}

/**
 * 在线客户端悬浮预览 + 点击分页搜索弹窗。
 * 数据来源与服务状态卡片同为后端 60 秒滑动窗口，点击条目可直接跳转解析记录并预填筛选。
 */
export function OnlineClientsPopover({
  available,
  count,
  unavailableText,
  onSelectPath,
  children,
  className,
  ariaLabel = "查看最近 60 秒在线客户端",
}: OnlineClientsPopoverProps) {
  const [hoverOpen, setHoverOpen] = useState(false);
  const [modalOpen, setModalOpen] = useState(false);
  const [searchInput, setSearchInput] = useState("");
  const [debouncedQuery, setDebouncedQuery] = useState("");
  const [page, setPage] = useState(1);
  const [pageSize, setPageSize] = useState(10);

  useEffect(() => {
    const timer = window.setTimeout(() => {
      setDebouncedQuery(searchInput.trim());
      setPage(1);
    }, 200);
    return () => window.clearTimeout(timer);
  }, [searchInput]);

  const previewQuery = useOnlineClients(
    { page: 1, page_size: PREVIEW_PAGE_SIZE },
    { enabled: available && hoverOpen && !modalOpen },
  );

  const modalQuery = useOnlineClients(
    { q: debouncedQuery || undefined, page, page_size: pageSize },
    { enabled: available && modalOpen },
  );

  const handleSelectItem = (item: OnlineClientItem) => {
    setHoverOpen(false);
    setModalOpen(false);
    onSelectPath(buildQueriesPath(item));
  };

  const openModal = () => {
    if (!available) return;
    setHoverOpen(false);
    setModalOpen(true);
  };

  const previewData = previewQuery.data;
  const previewTotal = previewData?.state === "available" ? previewData.total : (count ?? 0);

  const popoverContent = !available ? (
    <div className="fx-online-popover">
      <div className="fx-online-popover-empty">
        {unavailableText ?? "在线客户端数据暂不可用"}
      </div>
    </div>
  ) : (
    <div className="fx-online-popover" role="region" aria-label="在线客户端预览">
      <div className="fx-online-popover-head">
        <span className="fx-online-popover-title">
          <Users size={13} aria-hidden="true" />
          最近 60s 活跃
        </span>
        <span className="fx-online-popover-count fx-mono">{formatCount(previewTotal)} 个</span>
      </div>
      {previewQuery.isLoading ? (
        <div className="fx-online-popover-loading">
          <Spin size="small" />
        </div>
      ) : previewQuery.error ? (
        <div className="fx-online-popover-empty">
          加载失败
          <Button type="link" size="small" onClick={() => void previewQuery.refetch()}>
            重试
          </Button>
        </div>
      ) : previewData?.state === "unavailable" ? (
        <div className="fx-online-popover-empty">
          {previewData.unavailable_reason === "warmup"
            ? `暖机中${previewData.observed_seconds !== null ? ` · ${previewData.observed_seconds}s` : ""}`
            : "观测存在缺口，暂无法列举完整客户端"}
        </div>
      ) : previewData && previewData.items.length > 0 ? (
        <div className="fx-online-popover-list">
          {previewData.items.map((item) => (
            <ClientRow
              key={item.key}
              item={item}
              sampledAtMs={previewData.sampled_at_ms}
              onSelect={handleSelectItem}
            />
          ))}
        </div>
      ) : (
        <div className="fx-online-popover-empty">最近 60 秒暂无活跃客户端</div>
      )}
      <div className="fx-online-popover-foot">
        <button type="button" className="fx-online-popover-more" onClick={openModal}>
          {previewTotal > PREVIEW_PAGE_SIZE
            ? `查看全部 ${formatCount(previewTotal)} 个在线客户端 / 搜索`
            : "打开列表与搜索"}
        </button>
      </div>
    </div>
  );

  const modalData = modalQuery.data;

  return (
    <>
      <Popover
        content={popoverContent}
        trigger="hover"
        placement="bottomLeft"
        mouseEnterDelay={0.15}
        mouseLeaveDelay={0.18}
        open={hoverOpen && !modalOpen}
        onOpenChange={(open) => setHoverOpen(open)}
        classNames={{ root: "fx-online-popover-root" }}
      >
        <button
          type="button"
          className={className}
          aria-label={ariaLabel}
          onClick={openModal}
        >
          {children}
        </button>
      </Popover>

      <Modal
        title={(
          <div className="fx-online-modal-title">
            <span>在线客户端</span>
            <span className="fx-pill fx-pill-green fx-mono">
              60s 活跃 · {formatCount(modalData?.state === "available" ? modalData.total : (count ?? 0))} 个
            </span>
          </div>
        )}
        open={modalOpen}
        onCancel={() => setModalOpen(false)}
        footer={null}
        width={600}
        destroyOnHidden
      >
        <div className="fx-online-modal-body">
          <div className="fx-online-modal-toolbar">
            <Input
              allowClear
              prefix={<Search size={14} aria-hidden="true" />}
              placeholder="搜索客户端名称、IP 或 ID..."
              aria-label="搜索在线客户端"
              value={searchInput}
              onChange={(event) => setSearchInput(event.target.value)}
            />
            <Button
              icon={<RotateCw size={14} aria-hidden="true" />}
              loading={modalQuery.isFetching && !modalQuery.isLoading}
              onClick={() => void modalQuery.refetch()}
            >
              刷新
            </Button>
          </div>

          {modalQuery.error ? (
            <Alert
              type="error"
              showIcon
              title="在线客户端加载失败"
              action={
                <Button size="small" onClick={() => void modalQuery.refetch()}>
                  重试
                </Button>
              }
            />
          ) : modalData?.state === "unavailable" ? (
            <Alert
              type="warning"
              showIcon
              title={
                modalData.unavailable_reason === "warmup"
                  ? `实时指标暖机中${modalData.observed_seconds !== null ? `（已观测 ${modalData.observed_seconds}s）` : ""}`
                  : "在线客户端数量超过内存跟踪上限，存在观测缺口"
              }
            />
          ) : (
            <>
              <div className="fx-online-modal-summary">
                <span>
                  {debouncedQuery
                    ? `匹配 ${formatCount(modalData?.filtered_total ?? 0)} / ${formatCount(modalData?.total ?? 0)} 个`
                    : `共 ${formatCount(modalData?.total ?? 0)} 个活跃客户端`}
                </span>
                <span className="fx-online-modal-hint">点击客户端跳转到解析记录</span>
              </div>

              <div className="fx-online-modal-list">
                {modalQuery.isLoading ? (
                  <div className="fx-online-popover-loading">
                    <Spin />
                  </div>
                ) : modalData && modalData.items.length > 0 ? (
                  modalData.items.map((item) => (
                    <ClientRow
                      key={item.key}
                      item={item}
                      sampledAtMs={modalData.sampled_at_ms}
                      onSelect={handleSelectItem}
                    />
                  ))
                ) : (
                  <Empty
                    image={Empty.PRESENTED_IMAGE_SIMPLE}
                    description={debouncedQuery ? "未找到匹配的在线客户端" : "最近 60 秒暂无活跃客户端"}
                  />
                )}
              </div>

              {modalData && modalData.filtered_total > 0 ? (
                <div className="fx-online-modal-pagination">
                  <Pagination
                    size="small"
                    current={page}
                    pageSize={pageSize}
                    total={modalData.filtered_total}
                    showSizeChanger
                    pageSizeOptions={["10", "20", "50"]}
                    onChange={(nextPage, nextSize) => {
                      if (nextSize !== pageSize) {
                        setPageSize(nextSize);
                        setPage(1);
                      } else {
                        setPage(nextPage);
                      }
                    }}
                  />
                </div>
              ) : null}
            </>
          )}
        </div>
      </Modal>
    </>
  );
}
