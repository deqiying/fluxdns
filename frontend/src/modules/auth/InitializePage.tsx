import { useState } from "react";
import { Alert, Button, Form, Input, Space, Spin, Typography } from "antd";
import { Navigate, useNavigate } from "react-router-dom";
import brandIcon from "@/assets/fluxdns-icon.svg?no-inline";
import type { SetupRequest } from "@/shared/api/types";
import { ApiError, getSafeErrorMessage } from "@/shared/api/errors";
import { useAuth } from "./AuthProvider";

type InitializeFormValues = SetupRequest & { confirmPassword: string };

export function InitializePage() {
  const [form] = Form.useForm<InitializeFormValues>();
  const [submitError, setSubmitError] = useState<unknown>();
  const auth = useAuth();
  const navigate = useNavigate();

  if (auth.isLoading) {
    return (
      <div className="fullscreen-state" aria-label="正在读取 WebUI 状态">
        <Spin size="large" />
      </div>
    );
  }

  if (auth.error) {
    return (
      <div className="fullscreen-state">
        <Alert type="error" showIcon message={getSafeErrorMessage(auth.error)} />
      </div>
    );
  }

  if (!auth.setupRequired) {
    return <Navigate to={auth.session ? "/dashboard" : "/login"} replace />;
  }

  const handleSubmit = async (values: InitializeFormValues) => {
    setSubmitError(undefined);
    try {
      await auth.initialize({ username: values.username, password: values.password });
      form.setFieldsValue({ password: "", confirmPassword: "" });
      navigate("/dashboard", { replace: true });
    } catch (error) {
      form.setFieldsValue({ password: "", confirmPassword: "" });
      setSubmitError(error);
      if (error instanceof ApiError && error.status === 409) {
        try {
          const status = await auth.refreshSetup();
          if (status?.state === "ready") {
            navigate("/login", { replace: true });
          }
        } catch {
          // 保留原始 409 文案；刷新失败不会把竞争结果伪装成成功。
        }
      }
    }
  };

  return (
    <main className="login-page auth-page">
      <section className="login-panel" style={{ gridColumn: "1 / -1" }}>
        <div className="login-card auth-card">
          <Space align="center" size={10} style={{ marginBottom: 24 }}>
            <img className="login-brand-mark" src={brandIcon} alt="" width={34} height={34} />
            <Typography.Title level={2} style={{ margin: 0, fontSize: 22 }}>
              初始化 FluxDNS
            </Typography.Title>
          </Space>

          {submitError ? (
            <Alert type="error" showIcon message={getSafeErrorMessage(submitError)} style={{ marginBottom: 16 }} />
          ) : null}

          <Form form={form} layout="vertical" requiredMark={false} onFinish={handleSubmit}>
            <Form.Item
              label="用户名"
              name="username"
              rules={[{ required: true, message: "请输入用户名" }, { max: 128, message: "用户名过长" }]}
            >
              <Input autoComplete="username" size="large" placeholder="管理账号" />
            </Form.Item>
            <Form.Item
              label="密码"
              name="password"
              rules={[
                { required: true, message: "请输入密码" },
                { min: 12, message: "密码至少需要 12 个字符" },
                { max: 1024, message: "密码过长" },
              ]}
            >
              <Input.Password autoComplete="new-password" size="large" placeholder="至少 12 个字符" />
            </Form.Item>
            <Form.Item
              label="确认密码"
              name="confirmPassword"
              dependencies={["password"]}
              rules={[
                { required: true, message: "请再次输入密码" },
                ({ getFieldValue }) => ({
                  validator(_, value: string) {
                    return !value || getFieldValue("password") === value
                      ? Promise.resolve()
                      : Promise.reject(new Error("两次输入的密码不一致"));
                  },
                }),
              ]}
            >
              <Input.Password autoComplete="new-password" size="large" placeholder="再次输入密码" />
            </Form.Item>
            <Button className="login-submit" type="primary" htmlType="submit" block loading={auth.isInitializing}>
              创建管理账号
            </Button>
          </Form>
        </div>
      </section>
    </main>
  );
}
