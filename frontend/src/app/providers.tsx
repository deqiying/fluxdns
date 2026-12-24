import type { ReactNode } from "react";
import { ConfigProvider, App as AntApp, theme as antdTheme } from "antd";
import { QueryClientProvider, type QueryClient } from "@tanstack/react-query";
import { BrowserRouter } from "react-router-dom";
import { AuthProvider } from "@/modules/auth/AuthProvider";
import { createAppQueryClient } from "./query-client";
import { ThemeProvider, useTheme } from "./theme";

const defaultQueryClient = createAppQueryClient();

function ThemedProviders({ children, queryClient }: { children: ReactNode; queryClient: QueryClient }) {
  const { isDark } = useTheme();
  return (
    <ConfigProvider
      theme={{
        algorithm: isDark ? antdTheme.darkAlgorithm : antdTheme.defaultAlgorithm,
        token: isDark
          ? {
              colorPrimary: "#4f9dff",
              colorInfo: "#4f9dff",
              colorSuccess: "#34d399",
              colorWarning: "#fbbf24",
              colorError: "#fb7185",
              colorText: "#f1f5f9",
              colorTextSecondary: "#94a3b8",
              colorBorder: "#242e40",
              colorBorderSecondary: "#202838",
              colorBgBase: "#0b0e14",
              colorBgContainer: "#141923",
              colorBgElevated: "#181f2c",
              colorBgLayout: "#0b0e14",
              borderRadius: 8,
              fontFamily: 'Inter, -apple-system, BlinkMacSystemFont, "Segoe UI", "PingFang SC", "Microsoft YaHei", sans-serif',
            }
          : {
              colorPrimary: "#0b66ff",
              colorInfo: "#0b66ff",
              colorSuccess: "#059669",
              colorWarning: "#d97706",
              colorError: "#e11d48",
              colorText: "#0f172a",
              colorTextSecondary: "#475569",
              colorBorder: "#e2e6ee",
              colorBorderSecondary: "#e6e8ee",
              colorBgBase: "#ffffff",
              colorBgContainer: "#ffffff",
              colorBgElevated: "#ffffff",
              colorBgLayout: "#f5f6f8",
              borderRadius: 8,
              fontFamily: 'Inter, -apple-system, BlinkMacSystemFont, "Segoe UI", "PingFang SC", "Microsoft YaHei", sans-serif',
            },
        components: {
          Card: { borderRadiusLG: 12 },
          Button: { borderRadius: 8 },
          Input: { borderRadius: 8 },
          Select: { borderRadius: 8 },
          Modal: { borderRadiusLG: 14 },
          Table: {
            headerBg: isDark ? "#10151e" : "#f8fafc",
            headerColor: isDark ? "#8b9bb4" : "#64748b",
            rowHoverBg: isDark ? "#1d2534" : "#f1f5f9",
          },
        },
      }}
    >
      <AntApp>
        <QueryClientProvider client={queryClient}>
          <BrowserRouter>
            <AuthProvider>{children}</AuthProvider>
          </BrowserRouter>
        </QueryClientProvider>
      </AntApp>
    </ConfigProvider>
  );
}

export function AppProviders({ children, queryClient = defaultQueryClient }: { children: ReactNode; queryClient?: QueryClient }) {
  return (
    <ThemeProvider>
      <ThemedProviders queryClient={queryClient}>{children}</ThemedProviders>
    </ThemeProvider>
  );
}
