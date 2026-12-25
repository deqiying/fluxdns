import { useEffect, useMemo, useState } from "react";
import type { MenuProps } from "antd";
import { Avatar, Breadcrumb, Button, Drawer, Dropdown, Layout, Menu, Tooltip, message } from "antd";
import {
  Activity,
  ChevronDown,
  FileCode2,
  Gauge,
  KeyRound,
  Laptop,
  Layers3,
  ListFilter,
  LogOut,
  Menu as MenuIcon,
  Moon,
  Network,
  PanelLeftClose,
  PanelLeftOpen,
  Radio,
  Search,
  Settings2,
  SlidersHorizontal,
  Sun,
  Waypoints,
  Workflow,
  type LucideIcon,
} from "lucide-react";
import { Outlet, useLocation, useNavigate } from "react-router-dom";
import { managementRoutes, type ManagementPath } from "@/app/route-contract";
import { useTheme } from "@/app/theme";
import { getSafeErrorMessage } from "@/shared/api/errors";
import { useAuth } from "@/modules/auth/AuthProvider";
import { useConfigState, useConfigSummary } from "@/shared/config/hooks";
import { useServerTimeZone } from "@/shared/time/TimeZoneContext";
import { timeZoneLabel } from "@/shared/time/time-zone";
import { ConfigSyncBadge } from "./ConfigStateSummary";
import { DiskStatusBanner } from "./DiskStatusBanner";
import { CommandPaletteModal } from "./CommandPaletteModal";
import { RouteSimulateModal, UpstreamTestModal } from "./DiagnosticModals";
import { ChangePasswordModal } from "./ChangePasswordModal";
import brandIcon from "@/assets/fluxdns-icon.svg?no-inline";

const { Header, Content, Sider } = Layout;

const navigationGroups = [
  { key: "monitor", label: "监控" },
  { key: "dns", label: "DNS 管理" },
  { key: "system", label: "系统" },
] as const;

const routeIcons: Record<ManagementPath, LucideIcon> = {
  "/dashboard": Activity,
  "/queries": ListFilter,
  "/listeners": Radio,
  "/upstreams": Network,
  "/dns-settings": SlidersHorizontal,
  "/strategies": Workflow,
  "/hosts": FileCode2,
  "/rule-sets": Layers3,
  "/clients": Laptop,
  "/proxies": Waypoints,
  "/system-settings": Settings2,
  "/system-runtime": Gauge,
};

export function AppLayout() {
  const [collapsed, setCollapsed] = useState(false);
  const [mobileNavigationOpen, setMobileNavigationOpen] = useState(false);
  const [cmdkOpen, setCmdkOpen] = useState(false);
  const [simulateOpen, setSimulateOpen] = useState(false);
  const [probeOpen, setProbeOpen] = useState(false);
  const [passwordOpen, setPasswordOpen] = useState(false);
  const [messageApi, messageContext] = message.useMessage();
  const location = useLocation();
  const navigate = useNavigate();
  const auth = useAuth();
  const { isDark, toggle: toggleTheme } = useTheme();
  const configState = useConfigState();
  const summary = useConfigSummary();
  const { timeZone } = useServerTimeZone();

  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === "k") {
        event.preventDefault();
        setCmdkOpen((value) => !value);
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, []);

  const current = managementRoutes.find(
    (route) => location.pathname === route.path || location.pathname === `${route.path}/`,
  );
  const currentGroup = navigationGroups.find((group) => group.key === current?.group);
  const userName = auth.session?.user.name ?? "Administrator";
  const userInitial = userName.trim().charAt(0).toUpperCase() || "A";

  const moduleCounts = useMemo(() => {
    const map = new Map<string, number>();
    for (const item of summary.data?.modules ?? []) map.set(item.module, item.count);
    return map;
  }, [summary.data]);

  const menuItems: MenuProps["items"] = useMemo(
    () =>
      navigationGroups.map((group) => ({
        key: group.key,
        type: "group",
        label: group.label,
        children: managementRoutes
          .filter((route) => route.group === group.key)
          .map((route) => {
            const Icon = routeIcons[route.path];
            const count = route.modules.length === 1 ? moduleCounts.get(route.modules[0]) : undefined;
            return {
              key: route.path,
              title: route.title,
              icon: <Icon size={16} strokeWidth={1.85} aria-hidden="true" />,
              label: (
                <span className="fx-nav-label">
                  <span>{route.title}</span>
                  {!collapsed && count !== undefined ? <span className="fx-nav-count">{count}</span> : null}
                </span>
              ),
            };
          }),
      })),
    [collapsed, moduleCounts],
  );

  const handleLogout = async () => {
    try {
      await auth.logout();
    } catch (error) {
      messageApi.error(getSafeErrorMessage(error));
    }
  };

  const handleNavigate: MenuProps["onClick"] = ({ key }) => {
    navigate(key);
    setMobileNavigationOpen(false);
  };

  const navigationMenu = (className: string) => (
    <Menu
      aria-label="主导航"
      className={className}
      mode="inline"
      selectedKeys={current ? [current.path] : []}
      items={menuItems}
      onClick={handleNavigate}
    />
  );

  const accountMenuItems: MenuProps["items"] = [
    {
      key: "account-info",
      disabled: true,
      label: (
        <div className="fx-account-menu-head">
          <strong>{userName}</strong>
          <span>当前登录</span>
        </div>
      ),
    },
    { type: "divider" },
    {
      key: "change-password",
      icon: <KeyRound size={14} aria-hidden="true" />,
      label: "修改密码",
      onClick: () => setPasswordOpen(true),
    },
    {
      key: "logout",
      danger: true,
      disabled: auth.isLoggingOut,
      icon: <LogOut size={14} aria-hidden="true" />,
      label: auth.isLoggingOut ? "正在退出..." : "退出登录",
      onClick: () => void handleLogout(),
    },
  ];

  const tzBrief = timeZoneLabel(timeZone, Date.now(), "offset");

  return (
    <Layout className="app-shell">
      {messageContext}
      <Sider
        className="app-sider"
        theme={isDark ? "dark" : "light"}
        width={224}
        collapsedWidth={64}
        collapsed={collapsed}
        trigger={null}
      >
        <div className="app-sidebar-content">
          {/* 品牌区只放图标与名称，折叠态居中零遮挡；折叠按钮统一放在顶栏左侧。 */}
          <div className="brand">
            <img className="brand-mark" src={brandIcon} alt={collapsed ? "FluxDNS" : ""} width={30} height={30} />
            {!collapsed ? <strong>FluxDNS</strong> : null}
          </div>
          <div className="sidebar-navigation">{navigationMenu("app-menu")}</div>
        </div>
      </Sider>
      <Drawer
        className="mobile-navigation-drawer"
        title={
          <div className="brand brand-mobile">
            <img className="brand-mark" src={brandIcon} alt="" width={28} height={28} />
            <strong>FluxDNS</strong>
          </div>
        }
        placement="left"
        size={260}
        open={mobileNavigationOpen}
        onClose={() => setMobileNavigationOpen(false)}
      >
        {navigationMenu("app-menu mobile-app-menu")}
      </Drawer>
      <Layout className="app-workspace">
        <Header className="app-header">
          <div className="fx-header-bar">
            <div className="fx-header-left">
              <Button
                className="mobile-nav-trigger"
                aria-label="打开导航"
                type="text"
                size="small"
                icon={<MenuIcon size={18} aria-hidden="true" />}
                onClick={() => setMobileNavigationOpen(true)}
              />
              <Tooltip title={collapsed ? "展开导航" : "收起导航"}>
                <Button
                  className="sidebar-collapse"
                  aria-label={collapsed ? "展开导航" : "收起导航"}
                  type="text"
                  size="small"
                  icon={collapsed ? <PanelLeftOpen size={17} aria-hidden="true" /> : <PanelLeftClose size={17} aria-hidden="true" />}
                  onClick={() => setCollapsed((value) => !value)}
                />
              </Tooltip>
              <span className="fx-header-divider" aria-hidden="true" />
              <Breadcrumb
                items={[
                  { title: currentGroup?.label ?? "Management" },
                  { title: current?.title ?? "页面不存在" },
                ]}
              />
            </div>

            <div className="fx-header-right">
              <button
                type="button"
                className="fx-cmdk-trigger"
                aria-label="打开命令面板"
                onClick={() => setCmdkOpen(true)}
              >
                <span><Search size={13} aria-hidden="true" />搜索...</span>
                <kbd className="fx-kbd">⌘K</kbd>
              </button>
              {configState.data ? <ConfigSyncBadge state={configState.data} /> : null}
              <Tooltip title={`服务端展示时区：${timeZone}`}>
                <span className="fx-tz-pill fx-mono">{tzBrief}</span>
              </Tooltip>
              <Tooltip title={isDark ? "切换浅色主题" : "切换深色主题"}>
                <Button
                  className="fx-header-icon-btn"
                  aria-label={isDark ? "切换浅色主题" : "切换深色主题"}
                  type="text"
                  size="small"
                  icon={isDark ? <Sun size={15} aria-hidden="true" /> : <Moon size={15} aria-hidden="true" />}
                  onClick={toggleTheme}
                />
              </Tooltip>
              <span className="fx-header-divider" aria-hidden="true" />
              <Dropdown
                menu={{ items: accountMenuItems }}
                trigger={["click"]}
                placement="bottomRight"
              >
                <button
                  type="button"
                  className="fx-header-account-btn"
                  aria-label={`账号菜单：${userName}`}
                >
                  <Avatar size={22} className="fx-header-avatar">{userInitial}</Avatar>
                  <span className="fx-header-account-name" title={userName}>{userName}</span>
                  <ChevronDown size={13} aria-hidden="true" className="fx-header-account-caret" />
                </button>
              </Dropdown>
            </div>
          </div>
        </Header>
        <Content>
          <DiskStatusBanner />
          <div className="content-wrap">
            <Outlet />
          </div>
        </Content>
      </Layout>

      <CommandPaletteModal
        open={cmdkOpen}
        onClose={() => setCmdkOpen(false)}
        onOpenSimulate={() => setSimulateOpen(true)}
        onOpenProbe={() => setProbeOpen(true)}
      />
      <RouteSimulateModal open={simulateOpen} onClose={() => setSimulateOpen(false)} />
      <UpstreamTestModal open={probeOpen} onClose={() => setProbeOpen(false)} />
      <ChangePasswordModal open={passwordOpen} onClose={() => setPasswordOpen(false)} />
    </Layout>
  );
}
