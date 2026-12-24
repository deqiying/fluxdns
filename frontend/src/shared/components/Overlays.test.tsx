import { QueryClient } from "@tanstack/react-query";
import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import { http, HttpResponse } from "msw";
import { AppProviders } from "@/app/providers";
import { setMockAuthenticated } from "@/mocks/handlers";
import { configStateFixture, sessionFixture } from "@/mocks/fixtures";
import { server } from "@/mocks/server";
import { SafeDeleteModal } from "./SafeDeleteModal";
import { RouteSimulateModal, UpstreamTestModal } from "./DiagnosticModals";
import { CommandPaletteModal } from "./CommandPaletteModal";
import { ChangePasswordModal } from "./ChangePasswordModal";

function wrap(ui: React.ReactElement) {
  setMockAuthenticated(true);
  const client = new QueryClient({ defaultOptions: { queries: { retry: false }, mutations: { retry: false } } });
  return render(<AppProviders queryClient={client}>{ui}</AppProviders>);
}

describe("新增二级弹窗交互", () => {
  it("SafeDeleteModal 在存在入站引用时阻止删除，无引用时提交 delete 变更", async () => {
    const user = userEvent.setup();
    const writes: unknown[] = [];
    server.use(
      http.post("/api/v2/config/save", async ({ request }) => {
        writes.push(await request.json());
        return HttpResponse.json({ state: configStateFixture, persisted: true });
      }),
    );

    const blockedView = wrap(
      <SafeDeleteModal
        open
        module="upstreams"
        itemName="default-group"
        inboundReferences={[{ from_module: "strategy", from_name: "default", path: "default_upstream", to_name: "default-group" }]}
        onClose={vi.fn()}
      />,
    );
    expect(await screen.findByText(/无法删除 default-group · 仍有 1 处引用/)).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "确认删除" })).not.toBeInTheDocument();
    blockedView.unmount();

    const onDeleted = vi.fn();
    wrap(
      <SafeDeleteModal
        open
        module="outbound"
        itemName="unused-proxy"
        inboundReferences={[]}
        onClose={vi.fn()}
        onDeleted={onDeleted}
      />,
    );
    await user.click(await screen.findByRole("button", { name: "确认删除" }));
    await waitFor(() => expect(writes).toHaveLength(1));
    expect(writes[0]).toEqual({
      changes: [{ module: "outbound", change: { action: "delete", name: "unused-proxy" } }],
    });
    expect(onDeleted).toHaveBeenCalledTimes(1);
  });

  it("RouteSimulateModal 调用路由模拟接口并展示命中链路", async () => {
    const user = userEvent.setup();
    wrap(<RouteSimulateModal open onClose={vi.fn()} />);
    const dialog = await screen.findByRole("dialog", { name: "路由模拟" });
    await user.click(within(dialog).getByRole("button", { name: "运行" }));
    expect(await within(dialog).findByText(/default-group/)).toBeInTheDocument();
    expect(within(dialog).getByText(/默认上游/)).toBeInTheDocument();
  });

  it("UpstreamTestModal 调用测速接口并展示探测结果", async () => {
    const user = userEvent.setup();
    wrap(<UpstreamTestModal open defaultUpstream="secure-dns" onClose={vi.fn()} />);
    const dialog = await screen.findByRole("dialog", { name: "上游测速" });
    await user.click(within(dialog).getByRole("button", { name: "开始测速" }));
    expect(await within(dialog).findByText(/NOERROR/)).toBeInTheDocument();
    expect(within(dialog).getByText(/93\.184\.216\.34/)).toBeInTheDocument();
  });

  it("CommandPaletteModal 支持关键字过滤并触发快捷诊断", async () => {
    const user = userEvent.setup();
    const onSimulate = vi.fn();
    wrap(<CommandPaletteModal open onClose={vi.fn()} onOpenSimulate={onSimulate} onOpenProbe={vi.fn()} />);
    const input = await screen.findByPlaceholderText("搜索页面、配置项或操作...");
    await user.type(input, "路由模拟");
    await user.click(await screen.findByRole("button", { name: /路由模拟/ }));
    expect(onSimulate).toHaveBeenCalledTimes(1);
  });

  it("ChangePasswordModal 校验一致性后提交改密接口", async () => {
    const user = userEvent.setup();
    const payloads: unknown[] = [];
    server.use(
      http.post("/api/v2/auth/change-password", async ({ request }) => {
        payloads.push(await request.json());
        return HttpResponse.json({
          session: sessionFixture,
          access_token: "N".repeat(43),
          token_type: "Bearer",
          access_expires_at_ms: Date.now() + 300_000,
        });
      }),
    );
    const onClose = vi.fn();
    wrap(<ChangePasswordModal open onClose={onClose} />);
    const dialog = await screen.findByRole("dialog", { name: "修改管理员密码" });
    await user.type(within(dialog).getByLabelText("当前密码"), "old-pass-123456");
    await user.type(within(dialog).getByLabelText("新密码"), "new-strong-password-123");
    await user.type(within(dialog).getByLabelText("确认新密码"), "new-strong-password-123");
    await user.click(within(dialog).getByRole("button", { name: "更新密码" }));
    await waitFor(() => expect(payloads).toHaveLength(1));
    expect(payloads[0]).toEqual({
      current_password: "old-pass-123456",
      new_password: "new-strong-password-123",
    });
    await waitFor(() => expect(onClose).toHaveBeenCalledTimes(1));
  });
});
